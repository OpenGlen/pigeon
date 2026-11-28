//! What a running tool can reach beyond its inputs: the event stream, the
//! session file and (later) the user and sub-agent machinery.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::events::AgentEvent;
use crate::session::Record;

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
        }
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
