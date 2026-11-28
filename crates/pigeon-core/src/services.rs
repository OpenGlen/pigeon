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
