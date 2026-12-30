//! Append-only JSONL session files.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::message::{Message, Role};
use crate::provider::Usage;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    Meta {
        id: String,
        created: String,
        cwd: String,
        model: String,
        version: String,
    },
    Message {
        message: Message,
    },
    ToolEvent {
        id: String,
        name: String,
        is_error: bool,
        duration_ms: u128,
        decision: Option<String>,
    },
    Usage {
        usage: Usage,
    },
    ModelChange {
        model: String,
    },
    ModeChange {
        mode: String,
    },
    /// The agent's task list after a `todo_write` call.
    Todos {
        todos: Vec<crate::services::Todo>,
    },
    /// A plan was handed over for approval.
    Plan {
        draft: crate::plan::PlanDraft,
    },
    /// The user approved the plan with this id (its tickets exist).
    PlanApproved {
        draft_id: String,
    },
    Clear,
    /// The conversation was compacted: this is the whole history from here on.
    Compact {
        messages: Vec<Message>,
    },
}

pub struct SessionWriter {
    pub id: String,
    pub path: PathBuf,
    file: File,
}

impl SessionWriter {
    /// Create a new session file in `dir`.
    pub fn create(dir: &Path, cwd: &Path, model: &str) -> Result<Self> {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let id = uuid::Uuid::now_v7().to_string();
        let path = dir.join(format!("{id}.jsonl"));
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let mut w = Self {
            id: id.clone(),
            path,
            file,
        };
        w.append(&Record::Meta {
            id,
            created: chrono::Local::now().to_rfc3339(),
            cwd: cwd.display().to_string(),
            model: model.into(),
            version: env!("CARGO_PKG_VERSION").into(),
        })?;
        Ok(w)
    }

    /// Continue appending to an existing session file.
    pub fn open(path: &Path) -> Result<Self> {
        let file = OpenOptions::new().append(true).open(path)?;
        let id = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(Self {
            id,
            path: path.to_path_buf(),
            file,
        })
    }

    pub fn append(&mut self, r: &Record) -> Result<()> {
        let mut line = serde_json::to_string(r)?;
        line.push('\n');
        self.file.write_all(line.as_bytes())?;
        self.file.flush()?;
        Ok(())
    }
}

/// Read every record; a partially written last line is ignored.
pub fn read_records(path: &Path) -> Result<Vec<Record>> {
    let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut out = Vec::new();
    for line in BufReader::new(f).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Record>(&line) {
            Ok(r) => out.push(r),
            Err(e) => tracing::warn!("skipping unreadable session line: {e}"),
        }
    }
    Ok(out)
}

/// The latest task list (after the last `/clear`).
pub fn load_todos(path: &Path) -> Vec<crate::services::Todo> {
    let mut todos = Vec::new();
    for r in read_records(path).unwrap_or_default() {
        match r {
            Record::Todos { todos: t } => todos = t,
            Record::Clear => todos.clear(),
            _ => {}
        }
    }
    todos
}

/// The plan waiting for approval, if any (after the last `/clear`).
pub fn load_plan(path: &Path) -> Option<crate::plan::PlanDraft> {
    let mut plan: Option<crate::plan::PlanDraft> = None;
    for r in read_records(path).unwrap_or_default() {
        match r {
            Record::Plan { draft } => plan = Some(draft),
            Record::PlanApproved { draft_id } => {
                plan = plan.filter(|p| p.id != draft_id);
            }
            Record::Clear => plan = None,
            _ => {}
        }
    }
    plan
}

/// Rebuild the conversation (messages after the last `/clear`).
pub fn load_messages(path: &Path) -> Result<(Vec<Message>, Option<String>)> {
    let mut msgs = Vec::new();
    let mut model = None;
    for r in read_records(path)? {
        match r {
            Record::Message { message } => msgs.push(message),
            Record::Clear => msgs.clear(),
            Record::Compact { messages } => msgs = messages,
            Record::Meta { model: m, .. } | Record::ModelChange { model: m } => model = Some(m),
            _ => {}
        }
    }
    repair_history(&mut msgs);
    Ok((msgs, model))
}

/// Make history valid after a crash: every tool call needs a result.
pub fn repair_history(msgs: &mut Vec<Message>) {
    use crate::message::Block;
    if let Some(last) = msgs.last()
        && last.role == Role::Assistant
    {
        let ids: Vec<String> = last
            .tool_calls()
            .iter()
            .map(|(id, _, _)| id.to_string())
            .collect();
        if !ids.is_empty() {
            msgs.push(Message {
                role: Role::User,
                content: ids
                    .into_iter()
                    .map(|id| Block::ToolResult {
                        id,
                        output: "Interrupted before this tool ran.".into(),
                        is_error: true,
                        images: vec![],
                    })
                    .collect(),
            });
        }
    }
}

#[derive(Clone, Debug)]
pub struct SessionInfo {
    pub id: String,
    pub path: PathBuf,
    pub modified: std::time::SystemTime,
    pub title: String,
    pub turns: usize,
    pub model: String,
    /// Project folder the session ran in.
    pub cwd: String,
}

/// Sessions in `dir`, newest first.
pub fn list_sessions(dir: &Path) -> Vec<SessionInfo> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
            continue;
        }
        let Ok(records) = read_records(&p) else {
            continue;
        };
        let mut title = String::new();
        let mut turns = 0;
        let mut model = String::new();
        let mut cwd = String::new();
        for r in &records {
            match r {
                Record::Meta {
                    model: m, cwd: c, ..
                } => {
                    model = m.clone();
                    cwd = c.clone();
                }
                Record::ModelChange { model: m } => model = m.clone(),
                Record::Message { message } if message.role == Role::User => {
                    let t = message.text();
                    if !t.is_empty() {
                        turns += 1;
                        if title.is_empty() {
                            title = t.lines().next().unwrap_or("").to_string();
                        }
                    }
                }
                _ => {}
            }
        }
        if turns == 0 {
            continue;
        }
        let modified = e
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        out.push(SessionInfo {
            id: p.file_stem().unwrap().to_string_lossy().into_owned(),
            path: p,
            modified,
            title,
            turns,
            model,
            cwd,
        });
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.modified));
    out
}

/// Human-readable timeline for `pigeon inspect`.
pub fn timeline(path: &Path) -> Result<String> {
    use crate::message::Block;
    let mut s = String::new();
    let mut turn = 0;
    for r in read_records(path)? {
        match r {
            Record::Meta {
                id,
                created,
                cwd,
                model,
                version,
            } => {
                s.push_str(&format!("session {id}\ncreated {created}\ncwd     {cwd}\nmodel   {model}\npigeon  {version}\n"));
            }
            Record::Message { message } => {
                for b in &message.content {
                    match b {
                        Block::Text { text } if message.role == Role::User => {
                            turn += 1;
                            s.push_str(&format!("\n── turn {turn} ──\n› {}\n", text.trim()));
                        }
                        Block::Text { text } => {
                            s.push_str(&format!("  {}\n", text.trim().replace('\n', "\n  ")))
                        }
                        Block::Notice { text } => {
                            s.push_str(&format!("  ! {}\n", text.lines().next().unwrap_or("")))
                        }
                        Block::ToolCall { name, input, .. } => s.push_str(&format!(
                            "  → {name} {}\n",
                            truncate(&input.to_string(), 160)
                        )),
                        Block::ToolResult {
                            output, is_error, ..
                        } => s.push_str(&format!(
                            "    {} {}\n",
                            if *is_error { "✕" } else { "←" },
                            truncate(&output.replace('\n', " ⏎ "), 160)
                        )),
                        Block::Opaque { provider, .. } => {
                            s.push_str(&format!("  [{provider} opaque block]\n"))
                        }
                        Block::Image(i) => {
                            s.push_str(&format!("  [{} {}]\n", i.label(), i.path.display()))
                        }
                    }
                }
            }
            Record::ToolEvent {
                name,
                is_error,
                duration_ms,
                decision,
                ..
            } => s.push_str(&format!(
                "    {name}: {} in {duration_ms} ms{}\n",
                if is_error { "error" } else { "ok" },
                decision.map(|d| format!(" ({d})")).unwrap_or_default()
            )),
            Record::Usage { usage } => s.push_str(&format!(
                "    usage in={} out={} cache_read={}\n",
                usage.input, usage.output, usage.cache_read
            )),
            Record::ModelChange { model } => s.push_str(&format!("\n[model → {model}]\n")),
            Record::ModeChange { mode } => s.push_str(&format!("\n[mode → {mode}]\n")),
            Record::Clear => s.push_str("\n[cleared]\n"),
            Record::Compact { messages } => s.push_str(&format!(
                "\n[compacted: the conversation continues from a summary and {} kept message(s)]\n",
                messages.len()
            )),
            Record::Plan { draft } => s.push_str(&format!(
                "    plan: {} ({} steps, revision {})\n",
                draft.title,
                draft.steps.len(),
                draft.revision
            )),
            Record::PlanApproved { .. } => s.push_str("\n[plan approved]\n"),
            Record::Todos { todos } => {
                s.push_str("    todo:\n");
                for t in todos {
                    let mark = match t.status {
                        crate::services::TodoStatus::Done => "[x]",
                        crate::services::TodoStatus::InProgress => "[>]",
                        crate::services::TodoStatus::Pending => "[ ]",
                    };
                    s.push_str(&format!("      {mark} {}\n", t.content));
                }
            }
        }
    }
    Ok(s)
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// Stable directory name for a project path.
pub fn project_key(cwd: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    cwd.hash(&mut h);
    let name = cwd
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "root".into());
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{clean}-{:016x}", h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Block;

    #[test]
    fn write_and_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = SessionWriter::create(dir.path(), dir.path(), "mock:m").unwrap();
        w.append(&Record::Message {
            message: Message::user_text("hello"),
        })
        .unwrap();
        w.append(&Record::Message {
            message: Message::assistant(vec![Block::ToolCall {
                id: "t1".into(),
                name: "read_file".into(),
                input: serde_json::json!({"path":"a"}),
                extra: None,
            }]),
        })
        .unwrap();
        let (msgs, model) = load_messages(&w.path).unwrap();
        assert_eq!(model.as_deref(), Some("mock:m"));
        // repaired: a tool result was added for the dangling call
        assert_eq!(msgs.len(), 3);
        let list = list_sessions(dir.path());
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "hello");
        assert_eq!(list[0].cwd, dir.path().display().to_string());
        assert!(timeline(&w.path).unwrap().contains("turn 1"));
    }
}
