use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::message::Message;
use crate::provider::{StopReason, Usage};
use crate::tool::{Preview, ToolKind};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PermissionReply {
    AllowOnce,
    AllowSession,
    Deny { note: Option<String> },
}

/// What a permission handler is asked to decide (serializable, so a service
/// can store it and any client can answer it).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub call_id: String,
    pub tool: String,
    pub kind: ToolKind,
    /// One-line description, e.g. the command or path.
    pub summary: String,
    /// What permission rules match against (command, path or domain).
    pub subject: String,
    pub preview: Option<Preview>,
    pub outside_project: bool,
    /// Why the automatic check (auto mode) left this to the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Answers permission questions. Without one, the agent emits
/// `AgentEvent::PermissionRequest` and waits on its reply channel (TUI).
#[async_trait]
pub trait PermissionHandler: Send + Sync {
    /// The future is dropped if the agent is cancelled while waiting.
    async fn ask(&self, req: ApprovalRequest) -> PermissionReply;
}

/// A question to the user. Reply exactly once through `reply`.
#[derive(Clone, Debug)]
pub struct PermissionAsk {
    pub call_id: String,
    pub tool: String,
    pub kind: ToolKind,
    pub summary: String,
    pub preview: Option<Preview>,
    pub outside_project: bool,
    /// Why the automatic check (auto mode) left this to the user.
    pub reason: Option<String>,
    reply: Arc<Mutex<Option<oneshot::Sender<PermissionReply>>>>,
}

impl PermissionAsk {
    pub fn new(
        call_id: String,
        tool: String,
        kind: ToolKind,
        summary: String,
        preview: Option<Preview>,
        outside_project: bool,
    ) -> (Self, oneshot::Receiver<PermissionReply>) {
        let (tx, rx) = oneshot::channel();
        (
            Self {
                call_id,
                tool,
                kind,
                summary,
                preview,
                outside_project,
                reason: None,
                reply: Arc::new(Mutex::new(Some(tx))),
            },
            rx,
        )
    }
    pub fn reply(&self, r: PermissionReply) {
        if let Some(tx) = self.reply.lock().unwrap().take() {
            let _ = tx.send(r);
        }
    }
}

// ------------------------------------------------------------------ questions

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

/// A question from the model to the user (`ask_user`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// The tool call id.
    pub id: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multi_select: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum QuestionReply {
    /// Labels of the chosen options.
    Chosen {
        labels: Vec<String>,
    },
    /// The user typed their own answer.
    Other {
        text: String,
    },
    Dismissed,
}

impl QuestionReply {
    /// Short form for logs and UIs.
    pub fn display(&self) -> String {
        match self {
            QuestionReply::Chosen { labels } => labels.join(", "),
            QuestionReply::Other { text } => text.clone(),
            QuestionReply::Dismissed => "(dismissed)".into(),
        }
    }
}

/// Answers questions. Without one, the tool emits `AgentEvent::Question` and
/// waits on its reply channel (TUI).
#[async_trait]
pub trait UserPrompter: Send + Sync {
    /// The future is dropped if the agent is cancelled while waiting.
    async fn ask(&self, q: Question) -> QuestionReply;
}

/// A question waiting in the UI. Reply exactly once through `reply`.
#[derive(Clone, Debug)]
pub struct QuestionAsk {
    pub question: Question,
    reply: Arc<Mutex<Option<oneshot::Sender<QuestionReply>>>>,
}

impl QuestionAsk {
    pub fn new(question: Question) -> (Self, oneshot::Receiver<QuestionReply>) {
        let (tx, rx) = oneshot::channel();
        (
            Self {
                question,
                reply: Arc::new(Mutex::new(Some(tx))),
            },
            rx,
        )
    }
    pub fn reply(&self, r: QuestionReply) {
        if let Some(tx) = self.reply.lock().unwrap().take() {
            let _ = tx.send(r);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepReply {
    Continue,
    Skip,
    Abort,
}

/// Step mode pause before a model call or tool call.
#[derive(Clone, Debug)]
pub struct StepAsk {
    pub what: String,
    reply: Arc<Mutex<Option<oneshot::Sender<StepReply>>>>,
}

impl StepAsk {
    pub fn new(what: String) -> (Self, oneshot::Receiver<StepReply>) {
        let (tx, rx) = oneshot::channel();
        (
            Self {
                what,
                reply: Arc::new(Mutex::new(Some(tx))),
            },
            rx,
        )
    }
    pub fn reply(&self, r: StepReply) {
        if let Some(tx) = self.reply.lock().unwrap().take() {
            let _ = tx.send(r);
        }
    }
}

/// Everything the agent loop reports. The TUI, headless printer, logs and
/// tests all consume these.
#[derive(Clone, Debug)]
pub enum AgentEvent {
    TurnStarted {
        turn: u32,
    },
    RequestSent {
        turn: u32,
        provider: String,
        model: String,
        messages: usize,
        tools: usize,
        est_tokens: u64,
    },
    TextDelta(String),
    AssistantMessage(Message),
    ToolCallStarted {
        id: String,
        name: String,
        summary: String,
        input: Value,
    },
    ToolOutput {
        id: String,
        chunk: String,
    },
    PermissionRequest(PermissionAsk),
    PermissionDecided {
        id: String,
        decision: String,
    },
    ToolCallFinished {
        id: String,
        name: String,
        is_error: bool,
        duration_ms: u128,
        summary: Option<String>,
        output: String,
        preview: Option<Preview>,
    },
    Usage(Usage),
    Warning(String),
    Step(StepAsk),
    TurnFinished {
        stop: StopReason,
        duration_ms: u128,
    },
    Error(String),
    /// The agent's task list changed (`todo_write`).
    Todos(Vec<crate::services::Todo>),
    /// A finished plan for the user to approve (replaces an earlier revision).
    Plan(Box<crate::plan::PlanDraft>),
    /// The model asks the user something; reply through the ask (TUI).
    Question(QuestionAsk),
    /// A question was answered (here or in another window).
    QuestionAnswered {
        id: String,
        answer: String,
    },
    /// A background process started or ended.
    Process(crate::process::ProcessInfo),
    /// Language-server problems after an edit (all current errors and warnings).
    Diagnostics(Vec<crate::tool::DiagItem>),
    /// The debug session changed (launched, stopped somewhere, ended).
    Debug(crate::tool::DebugInfo),
    /// A user hook ran (shown when it blocked something, failed or printed).
    Hook {
        event: String,
        command: String,
        exit_code: Option<i32>,
        output: String,
    },
    /// Older messages were replaced by a summary (tokens before and after).
    Compacted {
        before: u64,
        after: u64,
        auto: bool,
    },
    /// The agent looked at or used the computer (computer use).
    Computer(crate::tool::ComputerInfo),
    /// Something a sub-agent did, for the `task` call `call_id`.
    /// (Its permission prompts and questions are sent unwrapped.)
    SubAgent {
        call_id: String,
        agent: String,
        model: String,
        event: Box<AgentEvent>,
    },
}

impl AgentEvent {
    /// JSON form for `--output stream-json` and the Events tab.
    pub fn to_json(&self) -> Value {
        match self {
            AgentEvent::TurnStarted { turn } => json!({"type":"turn_started","turn":turn}),
            AgentEvent::RequestSent {
                turn,
                provider,
                model,
                messages,
                tools,
                est_tokens,
            } => json!({
                "type":"request_sent","turn":turn,"provider":provider,"model":model,
                "messages":messages,"tools":tools,"est_tokens":est_tokens}),
            AgentEvent::TextDelta(t) => json!({"type":"text_delta","text":t}),
            AgentEvent::AssistantMessage(m) => json!({"type":"assistant_message","message":m}),
            AgentEvent::ToolCallStarted {
                id,
                name,
                summary,
                input,
            } => json!({
                "type":"tool_call_started","id":id,"name":name,"summary":summary,"input":input}),
            AgentEvent::ToolOutput { id, chunk } => {
                json!({"type":"tool_output","id":id,"chunk":chunk})
            }
            AgentEvent::PermissionRequest(a) => json!({
                "type":"permission_request","id":a.call_id,"tool":a.tool,"summary":a.summary,
                "outside_project":a.outside_project}),
            AgentEvent::PermissionDecided { id, decision } => json!({
                "type":"permission_decided","id":id,"decision":decision}),
            AgentEvent::ToolCallFinished {
                id,
                name,
                is_error,
                duration_ms,
                summary,
                output,
                preview,
            } => {
                // Viewers show the output; very large outputs are cut (the model got the full text).
                const MAX: usize = 20_000;
                let shown: String = if output.len() > MAX {
                    let mut end = MAX;
                    while !output.is_char_boundary(end) {
                        end -= 1;
                    }
                    format!(
                        "{}\n… [{} more characters]",
                        &output[..end],
                        output.len() - end
                    )
                } else {
                    output.clone()
                };
                json!({
                    "type":"tool_call_finished","id":id,"name":name,"is_error":is_error,
                    "ms":duration_ms,"summary":summary,"output_chars":output.len(),
                    "output":shown,"preview":preview})
            }
            AgentEvent::Usage(u) => json!({"type":"usage","usage":u}),
            AgentEvent::Warning(w) => json!({"type":"warning","message":w}),
            AgentEvent::Step(s) => json!({"type":"step","what":s.what}),
            AgentEvent::TurnFinished { stop, duration_ms } => json!({
                "type":"turn_finished","stop":stop.label(),"ms":duration_ms}),
            AgentEvent::Error(e) => json!({"type":"error","message":e}),
            AgentEvent::Todos(t) => json!({"type":"todos","todos":t}),
            AgentEvent::Plan(p) => json!({"type":"plan","plan":p}),
            AgentEvent::Process(p) => json!({"type":"process","process":p}),
            AgentEvent::Diagnostics(d) => json!({"type":"diagnostics","items":d}),
            AgentEvent::Debug(d) => json!({"type":"debug","debug":d}),
            AgentEvent::Computer(c) => json!({"type":"computer","computer":c}),
            AgentEvent::Hook {
                event,
                command,
                exit_code,
                output,
            } => {
                json!({"type":"hook","event":event,"command":command,"exit_code":exit_code,"output":output})
            }
            AgentEvent::Compacted {
                before,
                after,
                auto,
            } => {
                json!({"type":"compacted","before":before,"after":after,"auto":auto})
            }
            AgentEvent::Question(q) => json!({"type":"question","question":q.question}),
            AgentEvent::QuestionAnswered { id, answer } => {
                json!({"type":"question_answered","id":id,"answer":answer})
            }
            AgentEvent::SubAgent {
                call_id,
                agent,
                model,
                event,
            } => {
                json!({"type":"sub_agent","call_id":call_id,"agent":agent,"model":model,"event":event.to_json()})
            }
        }
    }

    /// Rebuild an event from [`AgentEvent::to_json`] (e.g. events relayed by
    /// `pigeond`). Permission requests and step pauses carry reply channels, so
    /// they can't be rebuilt and give `None`, as do unknown types.
    pub fn from_json(v: &Value) -> Option<AgentEvent> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        Some(match v.get("type")?.as_str()? {
            "turn_started" => AgentEvent::TurnStarted {
                turn: n("turn") as u32,
            },
            "request_sent" => AgentEvent::RequestSent {
                turn: n("turn") as u32,
                provider: s("provider"),
                model: s("model"),
                messages: n("messages") as usize,
                tools: n("tools") as usize,
                est_tokens: n("est_tokens"),
            },
            "text_delta" => AgentEvent::TextDelta(s("text")),
            "assistant_message" => AgentEvent::AssistantMessage(
                serde_json::from_value(v.get("message")?.clone()).ok()?,
            ),
            "tool_call_started" => AgentEvent::ToolCallStarted {
                id: s("id"),
                name: s("name"),
                summary: s("summary"),
                input: v.get("input").cloned().unwrap_or(Value::Null),
            },
            "tool_output" => AgentEvent::ToolOutput {
                id: s("id"),
                chunk: s("chunk"),
            },
            "permission_decided" => AgentEvent::PermissionDecided {
                id: s("id"),
                decision: s("decision"),
            },
            "tool_call_finished" => AgentEvent::ToolCallFinished {
                id: s("id"),
                name: s("name"),
                is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                duration_ms: n("ms") as u128,
                summary: v.get("summary").and_then(Value::as_str).map(String::from),
                output: s("output"),
                preview: v
                    .get("preview")
                    .cloned()
                    .and_then(|p| serde_json::from_value(p).ok()),
            },
            "usage" => AgentEvent::Usage(serde_json::from_value(v.get("usage")?.clone()).ok()?),
            "warning" => AgentEvent::Warning(s("message")),
            "error" => AgentEvent::Error(s("message")),
            "todos" => AgentEvent::Todos(serde_json::from_value(v.get("todos")?.clone()).ok()?),
            "plan" => AgentEvent::Plan(serde_json::from_value(v.get("plan")?.clone()).ok()?),
            "process" => {
                AgentEvent::Process(serde_json::from_value(v.get("process")?.clone()).ok()?)
            }
            "debug" => AgentEvent::Debug(serde_json::from_value(v.get("debug")?.clone()).ok()?),
            "hook" => AgentEvent::Hook {
                event: s("event"),
                command: s("command"),
                exit_code: v
                    .get("exit_code")
                    .and_then(|x| x.as_i64())
                    .map(|x| x as i32),
                output: s("output"),
            },
            "compacted" => AgentEvent::Compacted {
                before: v.get("before")?.as_u64()?,
                after: v.get("after")?.as_u64()?,
                auto: v.get("auto")?.as_bool()?,
            },
            "computer" => {
                AgentEvent::Computer(serde_json::from_value(v.get("computer")?.clone()).ok()?)
            }
            "diagnostics" => {
                AgentEvent::Diagnostics(serde_json::from_value(v.get("items")?.clone()).ok()?)
            }
            "question_answered" => AgentEvent::QuestionAnswered {
                id: s("id"),
                answer: s("answer"),
            },
            "sub_agent" => AgentEvent::SubAgent {
                call_id: s("call_id"),
                agent: s("agent"),
                model: s("model"),
                event: Box::new(AgentEvent::from_json(v.get("event")?)?),
            },
            "turn_finished" => AgentEvent::TurnFinished {
                stop: StopReason::from_label(&s("stop")),
                duration_ms: n("ms") as u128,
            },
            _ => return None,
        })
    }

    pub fn name(&self) -> &'static str {
        match self {
            AgentEvent::TurnStarted { .. } => "TurnStarted",
            AgentEvent::RequestSent { .. } => "Request",
            AgentEvent::TextDelta(_) => "TextDelta",
            AgentEvent::AssistantMessage(_) => "AssistantMessage",
            AgentEvent::ToolCallStarted { .. } => "ToolCallStarted",
            AgentEvent::ToolOutput { .. } => "ToolOutput",
            AgentEvent::PermissionRequest(_) => "PermissionRequest",
            AgentEvent::PermissionDecided { .. } => "PermissionDecided",
            AgentEvent::ToolCallFinished { .. } => "ToolCallFinished",
            AgentEvent::Usage(_) => "Usage",
            AgentEvent::Warning(_) => "Warning",
            AgentEvent::Step(_) => "Step",
            AgentEvent::TurnFinished { .. } => "TurnFinished",
            AgentEvent::Error(_) => "Error",
            AgentEvent::Todos(_) => "Todos",
            AgentEvent::Plan(_) => "Plan",
            AgentEvent::Process(_) => "Process",
            AgentEvent::Diagnostics(_) => "Diagnostics",
            AgentEvent::Debug(_) => "Debug",
            AgentEvent::Computer(_) => "Computer",
            AgentEvent::Compacted { .. } => "Compacted",
            AgentEvent::Hook { .. } => "Hook",
            AgentEvent::Question(_) => "Question",
            AgentEvent::QuestionAnswered { .. } => "QuestionAnswered",
            AgentEvent::SubAgent { .. } => "SubAgent",
        }
    }
}

#[cfg(test)]
mod json_tests {
    use super::*;

    #[test]
    fn events_survive_json() {
        let evs = vec![
            AgentEvent::TurnStarted { turn: 2 },
            AgentEvent::TextDelta("hi".into()),
            AgentEvent::AssistantMessage(Message::user_text("x")),
            AgentEvent::ToolCallStarted {
                id: "t".into(),
                name: "shell".into(),
                summary: "ls".into(),
                input: json!({"command":"ls"}),
            },
            AgentEvent::ToolOutput {
                id: "t".into(),
                chunk: "a\n".into(),
            },
            AgentEvent::PermissionDecided {
                id: "t".into(),
                decision: "allowed once".into(),
            },
            AgentEvent::ToolCallFinished {
                id: "t".into(),
                name: "shell".into(),
                is_error: true,
                duration_ms: 12,
                summary: Some("exit 1".into()),
                output: "boom".into(),
                preview: Some(Preview::Command {
                    command: "ls".into(),
                    cwd: "/".into(),
                }),
            },
            AgentEvent::Usage(Usage {
                input: 1,
                output: 2,
                cache_read: 3,
                cache_write: 4,
            }),
            AgentEvent::Warning("w".into()),
            AgentEvent::Error("e".into()),
            AgentEvent::TurnFinished {
                stop: StopReason::Cancelled,
                duration_ms: 5,
            },
            AgentEvent::QuestionAnswered {
                id: "q".into(),
                answer: "yes".into(),
            },
            AgentEvent::SubAgent {
                call_id: "t1".into(),
                agent: "explore".into(),
                model: "mock:m".into(),
                event: Box::new(AgentEvent::ToolCallStarted {
                    id: "c".into(),
                    name: "grep".into(),
                    summary: "foo".into(),
                    input: json!({"pattern":"foo"}),
                }),
            },
            AgentEvent::Process(crate::process::ProcessInfo {
                id: "bg_1".into(),
                command: "npm run dev".into(),
                running: true,
                exit_code: None,
                killed: false,
                background: true,
                log: "/tmp/bg_1.log".into(),
                seconds: 3,
            }),
            AgentEvent::Diagnostics(vec![crate::tool::DiagItem {
                file: "src/main.rs".into(),
                line: 3,
                column: 9,
                severity: "error".into(),
                message: "mismatched types".into(),
                source: Some("rustc".into()),
            }]),
            AgentEvent::Hook {
                event: "PreToolUse".into(),
                command: "~/bin/check.sh".into(),
                exit_code: Some(2),
                output: "no rm".into(),
            },
            AgentEvent::Compacted {
                before: 180_000,
                after: 12_000,
                auto: true,
            },
            AgentEvent::Computer(crate::tool::ComputerInfo {
                state: "controlling".into(),
                backend: "fake".into(),
                action: "left_click 10,20".into(),
            }),
            AgentEvent::Debug(crate::tool::DebugInfo {
                state: "stopped".into(),
                language: "python".into(),
                program: "app.py".into(),
                reason: Some("breakpoint".into()),
                file: Some("app.py".into()),
                line: Some(4),
                stack: vec!["main  app.py:4".into()],
                variables: vec![("x".into(), "1".into())],
                exit_code: None,
            }),
            AgentEvent::Plan(Box::new(crate::plan::PlanDraft {
                id: "p".into(),
                title: "t".into(),
                ..Default::default()
            })),
            AgentEvent::Todos(vec![crate::services::Todo::new(
                "a",
                crate::services::TodoStatus::InProgress,
            )]),
        ];
        for e in evs {
            let j = e.to_json();
            let back = AgentEvent::from_json(&j).unwrap_or_else(|| panic!("{j}"));
            assert_eq!(back.to_json(), j);
        }
        assert!(AgentEvent::from_json(&json!({"type":"permission_request"})).is_none());
        assert!(AgentEvent::from_json(&json!({"type":"question"})).is_none());
    }
}
