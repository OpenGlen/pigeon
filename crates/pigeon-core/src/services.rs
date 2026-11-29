//! What a running tool can reach beyond its inputs: the event stream, the
//! session file and (later) the user and sub-agent machinery.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::events::{AgentEvent, Question, QuestionAsk, QuestionReply, UserPrompter};
use crate::session::Record;

/// Turns a model name (`provider:model`) into a provider, its model id and label.
pub type ModelResolver = Arc<
    dyn Fn(&str) -> anyhow::Result<(Arc<dyn crate::provider::Provider>, String, String)>
        + Send
        + Sync,
>;

/// What the `task` tool needs to start a child agent like its parent.
#[derive(Clone)]
pub struct ParentHandle {
    pub provider: Arc<dyn crate::provider::Provider>,
    pub tools: crate::tool::ToolRegistry,
    pub permissions: Arc<Mutex<crate::permission::PermissionState>>,
    pub permission_handler: Option<Arc<dyn crate::events::PermissionHandler>>,
    pub prompter: Option<Arc<dyn UserPrompter>>,
    pub config: crate::agent::AgentConfig,
    pub ctx: crate::tool::ToolCtx,
    pub resolver: Option<ModelResolver>,
    /// The parent's runtime tools (MCP servers).
    pub tool_sources: Vec<Arc<dyn crate::tool::ToolSource>>,
    /// The parent's session file; child transcripts go next to it.
    pub session_path: Option<std::path::PathBuf>,
    pub events: mpsc::UnboundedSender<AgentEvent>,
    /// The user's hooks (sub-agents run them too).
    pub hooks: Option<Arc<dyn crate::hooks::Hooks>>,
    /// Where usage is logged (sub-agents' calls count too).
    pub usage_sink: Option<Arc<dyn crate::budget::UsageSink>>,
}

/// Set on the `ToolCtx` of each call by the agent loop.
#[derive(Clone)]
pub struct AgentServices {
    events: mpsc::UnboundedSender<AgentEvent>,
    /// False in headless runs: nobody can answer questions.
    pub interactive: bool,
    /// Id of the tool call being run.
    pub call_id: String,
    /// Records the agent writes to the session after the call.
    records: Arc<Mutex<Vec<Record>>>,
    /// A plan this call handed over.
    plan: Arc<Mutex<Option<crate::plan::PlanDraft>>>,
    /// Who answers questions; `None` means emit `AgentEvent::Question` (TUI).
    pub prompter: Option<Arc<dyn UserPrompter>>,
    /// Only for `task` calls.
    pub parent: Option<Arc<ParentHandle>>,
}

impl AgentServices {
    pub fn new(
        events: mpsc::UnboundedSender<AgentEvent>,
        interactive: bool,
        call_id: String,
    ) -> Self {
        Self {
            events,
            interactive,
            call_id,
            records: Arc::new(Mutex::new(Vec::new())),
            plan: Arc::default(),
            prompter: None,
            parent: None,
        }
    }

    /// Ask the user. `None` when nobody can answer (headless) or the call was cancelled.
    pub async fn ask(
        &self,
        q: Question,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<QuestionReply> {
        if !self.interactive {
            return None;
        }
        let id = q.id.clone();
        let reply = match &self.prompter {
            Some(p) => tokio::select! {
                r = p.ask(q) => r,
                _ = cancel.cancelled() => return None,
            },
            None => {
                let (ask, rx) = QuestionAsk::new(q);
                self.emit(AgentEvent::Question(ask));
                tokio::select! {
                    r = rx => r.unwrap_or(QuestionReply::Dismissed),
                    _ = cancel.cancelled() => return None,
                }
            }
        };
        self.emit(AgentEvent::QuestionAnswered {
            id,
            answer: reply.display(),
        });
        Some(reply)
    }

    pub fn emit(&self, e: AgentEvent) {
        let _ = self.events.send(e);
    }

    pub fn record(&self, r: Record) {
        self.records.lock().unwrap().push(r);
    }

    /// Hand over a plan; it's offered to the user when the turn ends normally.
    pub fn propose_plan(&self, draft: crate::plan::PlanDraft) {
        *self.plan.lock().unwrap() = Some(draft);
    }

    pub fn take_plan(&self) -> Option<crate::plan::PlanDraft> {
        self.plan.lock().unwrap().take()
    }

    pub fn take_records(&self) -> Vec<Record> {
        std::mem::take(&mut *self.records.lock().unwrap())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub content: String,
    pub status: TodoStatus,
    /// A sub-checklist: the concrete steps of this item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtasks: Vec<Todo>,
}

impl Todo {
    pub fn new(content: impl Into<String>, status: TodoStatus) -> Self {
        Todo {
            content: content.into(),
            status,
            subtasks: Vec::new(),
        }
    }
}

/// Every item with its depth (0 = top level), in display order.
pub fn todo_rows(todos: &[Todo]) -> Vec<(usize, &Todo)> {
    fn walk<'a>(items: &'a [Todo], depth: usize, out: &mut Vec<(usize, &'a Todo)>) {
        for t in items {
            out.push((depth, t));
            walk(&t.subtasks, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    walk(todos, 0, &mut out);
    out
}

/// A Markdown checklist (`- [ ] step`, indented `- [ ] sub-step`, `[x]` for
/// done) as a task list. Lines that aren't checklist items are skipped; an
/// indented item belongs to the item above it.
pub fn checklist_from_markdown(text: &str) -> Vec<Todo> {
    let mut out: Vec<Todo> = Vec::new();
    for line in text.lines() {
        let indent = line.len() - line.trim_start().len();
        let rest = line.trim_start();
        let Some(rest) = rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* ")) else {
            continue;
        };
        let (status, content) = if let Some(c) = rest.strip_prefix("[ ] ") {
            (TodoStatus::Pending, c)
        } else if let Some(c) = rest
            .strip_prefix("[x] ")
            .or_else(|| rest.strip_prefix("[X] "))
        {
            (TodoStatus::Done, c)
        } else {
            continue;
        };
        let content = content.trim();
        if content.is_empty() {
            continue;
        }
        let item = Todo::new(content, status);
        match out.last_mut() {
            Some(parent) if indent > 0 => parent.subtasks.push(item),
            _ => out.push(item),
        }
    }
    out
}

/// (done, total, the item in progress)
pub fn todo_progress(todos: &[Todo]) -> (usize, usize, Option<String>) {
    let done = todos
        .iter()
        .filter(|t| t.status == TodoStatus::Done)
        .count();
    let current = todos
        .iter()
        .find(|t| t.status == TodoStatus::InProgress)
        .map(|t| t.content.clone());
    (done, todos.len(), current)
}

#[cfg(test)]
mod checklist_tests {
    use super::*;

    #[test]
    fn markdown_checklist_with_sub_items() {
        let md = "Plan:\n\n- [ ] Add the flag\n  - [ ] args.rs: `--verbose`\n  - [x] main.rs: pass it on\n- [ ] Verify\n    - [ ] cargo test\nNotes\n* [X] done one\n- not a task\n";
        let t = checklist_from_markdown(md);
        assert_eq!(t.len(), 3);
        assert_eq!(t[0].content, "Add the flag");
        assert_eq!(t[0].subtasks.len(), 2);
        assert_eq!(t[0].subtasks[1].status, TodoStatus::Done);
        assert_eq!(t[1].subtasks[0].content, "cargo test");
        assert_eq!(t[2].status, TodoStatus::Done);
        let rows = todo_rows(&t);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[1].0, 1);
        // Old lists without sub-items still load.
        let old: Todo = serde_json::from_str(r#"{"content":"a","status":"pending"}"#).unwrap();
        assert!(old.subtasks.is_empty());
        assert!(!serde_json::to_string(&old).unwrap().contains("subtasks"));
    }
}
