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
        }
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
        }
    }
}
