//! One agent's conversation as the workspace shows it, built from saved
//! history and then kept up to date from live events. Plain data: no GPUI.

use pigeon_core::{Block, Message, Preview, Role};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolState {
    Running,
    Done,
    Error,
    Denied,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolEntry {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub state: ToolState,
    /// Result summary, e.g. "+18 −6" or "exit 0".
    pub result: Option<String>,
    pub output: String,
    pub preview: Option<Preview>,
    pub ms: Option<u64>,
    /// Steps of the sub-agent a `task` call started.
    pub children: Vec<ToolEntry>,
}

// Tool entries dominate the timeline anyway; boxing them buys nothing here.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    User(String),
    /// Images the user attached (shown as thumbnails).
    Images(Vec<std::path::PathBuf>),
    Assistant(String),
    Tool(ToolEntry),
    Notice {
        error: bool,
        text: String,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Timeline {
    pub items: Vec<Item>,
    /// True while assistant text is streaming into the last item.
    streaming: bool,
    /// True once history has been loaded (or the agent is new).
    pub loaded: bool,
}

impl Timeline {
    pub fn new_loaded() -> Self {
        Self {
            loaded: true,
            ..Default::default()
        }
    }

    /// Replace everything with a saved conversation.
    pub fn load_history(&mut self, messages: &[Message]) {
        self.items.clear();
        self.streaming = false;
        for m in messages {
            for b in &m.content {
                match (m.role, b) {
                    (Role::User, Block::Text { text }) => {
                        let shown =
                            pigeon_core::skills::collapse_command(text).unwrap_or_else(|| {
                                text.split("\n\n<file path=")
                                    .next()
                                    .unwrap_or(text)
                                    .to_string()
                            });
                        self.items.push(Item::User(shown));
                    }
                    (_, Block::Notice { text }) => self.items.push(Item::Notice {
                        error: false,
                        text: text.lines().next().unwrap_or("").to_string(),
                    }),
                    (Role::Assistant, Block::Text { text }) => {
                        self.items.push(Item::Assistant(text.clone()))
                    }
                    (
                        Role::Assistant,
                        Block::ToolCall {
                            id, name, input, ..
                        },
                    ) => self.items.push(Item::Tool(ToolEntry {
                        id: id.clone(),
                        name: name.clone(),
                        summary: summarize_input(name, input),
                        state: ToolState::Done,
                        result: None,
                        output: String::new(),
                        preview: None,
                        ms: None,
                        children: Vec::new(),
                    })),
                    (
                        Role::User,
                        Block::ToolResult {
                            id,
                            output,
                            is_error,
                            ..
                        },
                    ) => {
                        if let Some(t) = self.tool_mut(id) {
                            t.output = output.clone();
                            if *is_error {
                                t.state = if output.starts_with("Permission denied")
                                    || output.starts_with("The user denied")
                                {
                                    ToolState::Denied
                                } else {
                                    ToolState::Error
                                };
                            }
                        }
                    }
                    (Role::User, Block::Image(im)) => self.push_images(vec![im.path.clone()]),
                    _ => {}
                }
            }
        }
        self.loaded = true;
    }

    fn tool_mut(&mut self, id: &str) -> Option<&mut ToolEntry> {
        self.items.iter_mut().rev().find_map(|i| match i {
            Item::Tool(t) => {
                if t.id == id {
                    Some(t)
                } else {
                    t.children.iter_mut().find(|c| c.id == id)
                }
            }
            _ => None,
        })
    }

    /// The user's own message, shown right away when sent.
    pub fn push_user(&mut self, text: &str) {
        self.streaming = false;
        self.items.push(Item::User(text.to_string()));
    }

    /// Thumbnails after the user's message (merged with a row just before).
    pub fn push_images(&mut self, paths: Vec<std::path::PathBuf>) {
        if paths.is_empty() {
            return;
        }
        match self.items.last_mut() {
            Some(Item::Images(v)) => v.extend(paths),
            _ => self.items.push(Item::Images(paths)),
        }
    }

    /// Apply one `AgentEvent` in its JSON form (event kind `agent`).
    pub fn apply(&mut self, ev: &Value) {
        match ev["type"].as_str().unwrap_or("") {
            "text_delta" => {
                let t = ev["text"].as_str().unwrap_or("");
                if self.streaming
                    && let Some(Item::Assistant(s)) = self.items.last_mut()
                {
                    s.push_str(t);
                    return;
                }
                self.streaming = true;
                self.items.push(Item::Assistant(t.to_string()));
            }
            "assistant_message" => self.streaming = false,
            "tool_call_started" => {
                self.streaming = false;
                let id = ev["id"].as_str().unwrap_or("").to_string();
                if self.tool_mut(&id).is_none() {
                    self.items.push(Item::Tool(ToolEntry {
                        id,
                        name: ev["name"].as_str().unwrap_or("").to_string(),
                        summary: ev["summary"].as_str().unwrap_or("").to_string(),
                        state: ToolState::Running,
                        result: None,
                        output: String::new(),
                        preview: None,
                        ms: None,
                        children: Vec::new(),
                    }));
                }
            }
            "tool_output" => {
                let id = ev["id"].as_str().unwrap_or("");
                let chunk = ev["chunk"].as_str().unwrap_or("");
                if let Some(t) = self.tool_mut(id) {
                    t.output.push_str(chunk);
                }
            }
            "permission_decided" => {
                let id = ev["id"].as_str().unwrap_or("");
                let d = ev["decision"].as_str().unwrap_or("");
                if d.starts_with("denied")
                    && let Some(t) = self.tool_mut(id)
                {
                    t.state = ToolState::Denied;
                    t.result = Some(d.to_string());
                }
            }
            "tool_call_finished" => {
                let id = ev["id"].as_str().unwrap_or("");
                if let Some(t) = self.tool_mut(id) {
                    let is_error = ev["is_error"].as_bool().unwrap_or(false);
                    if t.state != ToolState::Denied {
                        t.state = if is_error {
                            ToolState::Error
                        } else {
                            ToolState::Done
                        };
                        t.result = ev["summary"].as_str().map(String::from);
                    }
                    if let Some(o) = ev["output"].as_str()
                        && (t.name != "shell" || t.output.is_empty())
                    {
                        t.output = o.to_string();
                    }
                    t.preview = serde_json::from_value(ev["preview"].clone()).ok().flatten();
                    t.ms = ev["ms"].as_u64();
                }
            }
            "sub_agent" => {
                let call = ev["call_id"].as_str().unwrap_or("");
                if let Some(parent) = self.tool_mut(call) {
                    // Run the same reducer over the sub-agent's steps.
                    let mut sub = Timeline {
                        items: std::mem::take(&mut parent.children)
                            .into_iter()
                            .map(Item::Tool)
                            .collect(),
                        streaming: false,
                        loaded: true,
                    };
                    sub.apply(&ev["event"]);
                    parent.children = sub
                        .items
                        .into_iter()
                        .filter_map(|i| if let Item::Tool(t) = i { Some(t) } else { None })
                        .collect();
                }
            }
            "hook" if ev["exit_code"].as_i64() != Some(0) => self.items.push(Item::Notice {
                error: ev["exit_code"].as_i64() != Some(2),
                text: format!(
                    "{} hook `{}` {}: {}",
                    ev["event"].as_str().unwrap_or(""),
                    ev["command"].as_str().unwrap_or("").chars().take(60).collect::<String>(),
                    if ev["exit_code"].as_i64() == Some(2) { "blocked it" } else { "failed" },
                    ev["output"].as_str().unwrap_or("").trim()
                ),
            }),
            "compacted" => self.items.push(Item::Notice {
                error: false,
                text: format!(
                    "Compacted the conversation: {}k → {}k tokens. Older messages were replaced by a summary.",
                    ev["before"].as_u64().unwrap_or(0) / 1000,
                    ev["after"].as_u64().unwrap_or(0) / 1000
                ),
            }),
            "process" => {
                let p = serde_json::from_value::<pigeon_core::process::ProcessInfo>(
                    ev["process"].clone(),
                );
                if let Ok(p) = p
                    && let Some(text) = p.finished_line()
                {
                    self.items.push(Item::Notice {
                        error: p.exit_code != Some(0),
                        text,
                    });
                }
            }
            "warning" => self.items.push(Item::Notice {
                error: false,
                text: ev["message"].as_str().unwrap_or("").to_string(),
            }),
            "error" => {
                self.streaming = false;
                self.items.push(Item::Notice {
                    error: true,
                    text: ev["message"].as_str().unwrap_or("").to_string(),
                })
            }
            "turn_finished" => {
                self.streaming = false;
                match ev["stop"].as_str().unwrap_or("") {
                    "cancelled" => self.items.push(Item::Notice {
                        error: false,
                        text: "Stopped.".into(),
                    }),
                    "refusal" => self.items.push(Item::Notice {
                        error: true,
                        text: "The model declined this request.".into(),
                    }),
                    "max_tokens" => self.items.push(Item::Notice {
                        error: false,
                        text: "The response hit the output token limit.".into(),
                    }),
                    "max_turns" => self.items.push(Item::Notice {
                        error: false,
                        text: "Stopped at the step limit.".into(),
                    }),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// The most recent tool call that has something to show in the viewer.
    pub fn latest_with_preview(&self) -> Option<&ToolEntry> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Tool(t) if t.preview.is_some() || t.name == "shell" => Some(t),
            _ => None,
        })
    }

    pub fn tool(&self, id: &str) -> Option<&ToolEntry> {
        self.items.iter().find_map(|i| match i {
            Item::Tool(t) if t.id == id => Some(t),
            Item::Tool(t) => t.children.iter().find(|c| c.id == id),
            _ => None,
        })
    }
}

fn summarize_input(name: &str, input: &Value) -> String {
    let s = |k: &str| input[k].as_str().unwrap_or("").to_string();
    match name {
        "shell" => s("command").lines().next().unwrap_or("").to_string(),
        "web_fetch" => s("url"),
        "web_search" => s("query"),
        "glob" | "grep" => s("pattern"),
        "computer" => {
            let extra = match (&input["text"], input["coordinate"].as_array()) {
                (Value::String(t), _) => format!(" {}", t.chars().take(40).collect::<String>()),
                (_, Some(c)) if c.len() == 2 => format!(
                    " {},{}",
                    c[0].as_f64().unwrap_or(0.0) as i64,
                    c[1].as_f64().unwrap_or(0.0) as i64
                ),
                _ => String::new(),
            };
            format!("{}{extra}", s("action"))
        }
        "debug" => format!(
            "{} {}",
            s("action"),
            if s("program").is_empty() {
                s("file")
            } else {
                s("program")
            }
        )
        .trim()
        .to_string(),
        "lsp" => format!("{} {}", s("operation"), s("file")),
        "process_output" | "process_stop" => s("id"),
        _ => {
            // Anything else: the first likely field, else the first string.
            ["path", "file", "url", "query", "action", "name"]
                .iter()
                .map(|k| s(k))
                .find(|v| !v.is_empty())
                .or_else(|| {
                    input
                        .as_object()?
                        .values()
                        .find_map(|v| v.as_str().map(|x| x.chars().take(60).collect()))
                })
                .unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn history_summaries() {
        assert_eq!(
            summarize_input("computer", &json!({"action": "hold_key", "text": "shift"})),
            "hold_key shift"
        );
        assert_eq!(
            summarize_input(
                "computer",
                &json!({"action": "left_click", "coordinate": [10, 20]})
            ),
            "left_click 10,20"
        );
        assert_eq!(
            summarize_input("debug", &json!({"action": "launch", "program": "app.py"})),
            "launch app.py"
        );
        assert_eq!(
            summarize_input("mcp__x__y", &json!({"selector": "#go"})),
            "#go"
        );
        assert_eq!(
            summarize_input("read_file", &json!({"path": "a.rs"})),
            "a.rs"
        );
    }

    #[test]
    fn streams_text_and_tools() {
        let mut t = Timeline::new_loaded();
        t.push_user("hi");
        t.apply(&json!({"type":"text_delta","text":"Let me "}));
        t.apply(&json!({"type":"text_delta","text":"look."}));
        t.apply(&json!({"type":"assistant_message"}));
        t.apply(&json!({"type":"tool_call_started","id":"c1","name":"shell","summary":"ls"}));
        t.apply(&json!({"type":"tool_output","id":"c1","chunk":"a.rs\n"}));
        t.apply(&json!({"type":"tool_call_finished","id":"c1","name":"shell","is_error":false,"summary":"exit 0","output":"a.rs\n[exit code 0]","ms":12,"preview":null}));
        t.apply(&json!({"type":"tool_call_started","id":"c2","name":"edit_file","summary":"a.rs"}));
        t.apply(&json!({"type":"tool_call_finished","id":"c2","name":"edit_file","is_error":false,"summary":"+1 −1","output":"ok",
            "preview":{"type":"diff","path":"a.rs","unified":"@@","added":1,"removed":1}}));
        assert_eq!(t.items[1], Item::Assistant("Let me look.".into()));
        let Item::Tool(sh) = &t.items[2] else {
            panic!()
        };
        assert_eq!(
            (sh.state, sh.output.as_str(), sh.result.as_deref()),
            (ToolState::Done, "a.rs\n", Some("exit 0"))
        );
        assert_eq!(t.latest_with_preview().unwrap().id, "c2");
        assert!(matches!(
            t.tool("c2").unwrap().preview,
            Some(Preview::Diff { added: 1, .. })
        ));
    }

    #[test]
    fn denied_and_history() {
        let mut t = Timeline::new_loaded();
        t.apply(&json!({"type":"tool_call_started","id":"x","name":"shell","summary":"rm -rf /"}));
        t.apply(&json!({"type":"permission_decided","id":"x","decision":"denied by user"}));
        t.apply(&json!({"type":"tool_call_finished","id":"x","name":"shell","is_error":true,"summary":null,"output":"The user denied this tool call."}));
        let Item::Tool(e) = &t.items[0] else { panic!() };
        assert_eq!(e.state, ToolState::Denied);

        let msgs = vec![
            Message::user_text("do it\n\n<file path=\"a\">x</file>"),
            Message::assistant(vec![Block::ToolCall {
                id: "1".into(),
                name: "read_file".into(),
                input: json!({"path":"a"}),
                extra: None,
            }]),
            Message {
                role: Role::User,
                content: vec![Block::ToolResult {
                    id: "1".into(),
                    output: "x".into(),
                    is_error: false,
                    images: vec![],
                }],
            },
            Message::assistant(vec![Block::Text {
                text: "done".into(),
            }]),
        ];
        let mut h = Timeline::default();
        h.load_history(&msgs);
        assert_eq!(h.items.len(), 3);
        assert_eq!(h.items[0], Item::User("do it".into()));
        assert!(matches!(&h.items[1], Item::Tool(t) if t.summary == "a" && t.output == "x"));
    }

    #[test]
    fn sub_agent_steps_nest_under_the_task() {
        let mut t = Timeline::default();
        t.apply(&json!({"type":"tool_call_started","id":"t1","name":"task","summary":"explore · find x","input":{}}));
        t.apply(&json!({"type":"sub_agent","call_id":"t1","agent":"explore","model":"m","event":{"type":"tool_call_started","id":"c1","name":"grep","summary":"x","input":{}}}));
        t.apply(&json!({"type":"sub_agent","call_id":"t1","agent":"explore","model":"m","event":{"type":"text_delta","text":"thinking"}}));
        t.apply(&json!({"type":"sub_agent","call_id":"t1","agent":"explore","model":"m","event":{"type":"tool_call_finished","id":"c1","name":"grep","is_error":false,"ms":3,"summary":"2 matches","output":"a\nb"}}));
        assert_eq!(t.items.len(), 1);
        let task = t.tool("t1").unwrap();
        assert_eq!(task.children.len(), 1);
        assert_eq!(t.tool("c1").unwrap().result.as_deref(), Some("2 matches"));
    }
}
