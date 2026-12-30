//! The protocol between `pigeond` and its clients (desktop app, TUI, CLI).
//!
//! Transport: a local socket (Unix domain socket, or a named pipe on Windows)
//! carrying JSON-RPC 2.0, one JSON object per line. The server also sends
//! `event` notifications to clients that called `events.subscribe`.

use std::path::PathBuf;

use pigeon_core::events::ApprovalRequest;
use pigeon_core::{Message, Usage};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Bumped when a change breaks older clients.
pub const PROTOCOL_VERSION: u32 = 1;

pub mod tickets;

pub mod methods {
    pub const DAEMON_STATUS: &str = "daemon.status";
    pub const DAEMON_SHUTDOWN: &str = "daemon.shutdown";
    pub const AGENTS_LIST: &str = "agents.list";
    pub const AGENTS_CREATE: &str = "agents.create";
    pub const AGENTS_SEND: &str = "agents.send";
    pub const AGENTS_STOP: &str = "agents.stop";
    pub const AGENTS_ARCHIVE: &str = "agents.archive";
    pub const AGENTS_SET_MODEL: &str = "agents.set_model";
    pub const AGENTS_SET_MODE: &str = "agents.set_mode";
    pub const AGENTS_HISTORY: &str = "agents.history";
    pub const APPROVALS_LIST: &str = "approvals.list";
    pub const APPROVALS_ANSWER: &str = "approvals.answer";
    pub const EVENTS_SUBSCRIBE: &str = "events.subscribe";
    pub const SESSIONS_LIST: &str = "sessions.list";
    pub const PROVIDERS_LIST: &str = "providers.list";
    pub const RULES_LIST: &str = "rules.list";
    pub const RULES_ADD: &str = "rules.add";
    pub const RULES_REMOVE: &str = "rules.remove";
    pub const LEDGER_SUMMARY: &str = "ledger.summary";
    pub const PROJECTS_LIST: &str = "projects.list";
    pub const AGENTS_RESUME: &str = "agents.resume";
    pub const PROVIDERS_SET_KEY: &str = "providers.set_key";
    pub const PROVIDERS_REMOVE_KEY: &str = "providers.remove_key";
    pub const CONFIG_GET: &str = "config.get";
    pub const CONFIG_SET: &str = "config.set";
    pub const QUESTIONS_LIST: &str = "questions.list";
    pub const QUESTIONS_ANSWER: &str = "questions.answer";
    pub const SKILLS_LIST: &str = "skills.list";
    pub const SKILLS_SET_ENABLED: &str = "skills.set_enabled";
    pub const SUBAGENTS_LIST: &str = "subagents.list";
    pub const MCP_LIST: &str = "mcp.list";
    pub const MCP_TEST: &str = "mcp.test";
    pub const MCP_SET: &str = "mcp.set";
    pub const MCP_REMOVE: &str = "mcp.remove";
    pub const MCP_SET_ENABLED: &str = "mcp.set_enabled";
    pub const MCP_LOGIN: &str = "mcp.login";
    pub const MCP_LOGOUT: &str = "mcp.logout";
    pub const MCP_LOG: &str = "mcp.log";
    pub const MCP_PRESETS: &str = "mcp.presets";
    pub const PROCESSES_OUTPUT: &str = "processes.output";
    pub const PROCESSES_STOP: &str = "processes.stop";
    /// Move the commands an agent waits for to the background.
    pub const PROCESSES_BACKGROUND: &str = "processes.background";
    pub const DEBUG_STOP: &str = "debug.stop";
    /// Summarize older messages now (`instructions` optional).
    pub const AGENTS_COMPACT: &str = "agents.compact";
    /// `{days, by}` (by: day, project, model, session) → usage rows.
    pub const USAGE_REPORT: &str = "usage.report";
    /// Memories of a project and global: `{project}` → `[{scope, name, kind, description, body}]`.
    pub const MEMORY_LIST: &str = "memory.list";
    /// `{project, text, global}`: save a note (like `#`).
    pub const MEMORY_ADD: &str = "memory.add";
    /// `{project, name, global}`.
    pub const MEMORY_DELETE: &str = "memory.delete";
    /// `{project, fingerprint}`: trust a project's own settings as the user saw them.
    pub const PROJECTS_TRUST: &str = "projects.trust";
    /// `ListTickets` → `[Ticket]`
    pub const TICKETS_LIST: &str = "tickets.list";
    /// `TicketRef` → the ticket's whole tree, main ticket first
    pub const TICKETS_GET: &str = "tickets.get";
    /// `ApprovePlan` → the main `Ticket`
    pub const TICKETS_APPROVE: &str = "tickets.approve";
    /// `UpdateTicket`
    pub const TICKETS_UPDATE: &str = "tickets.update";
    /// `StartTicket`
    pub const TICKETS_START: &str = "tickets.start";
    /// `PauseTicket`
    pub const TICKETS_PAUSE: &str = "tickets.pause";
    /// `TicketRef`: go on in its latest session → `AgentInfo`
    pub const TICKETS_CONTINUE: &str = "tickets.continue";
    /// `ResolveBlocker`
    pub const TICKETS_RESOLVE: &str = "tickets.resolve_blocker";
    /// Stop computer use now (stops the agent's turn).
    pub const COMPUTER_STOP: &str = "computer.stop";
}

/// Event kinds carried in [`EventEnvelope::kind`].
pub mod kinds {
    /// An `AgentEvent` from the agent loop; `data` is its JSON form.
    pub const AGENT: &str = "agent";
    pub const AGENT_CREATED: &str = "agent.created";
    pub const AGENT_UPDATED: &str = "agent.updated";
    pub const AGENT_REMOVED: &str = "agent.removed";
    pub const APPROVAL_ADDED: &str = "approval.added";
    /// `data`: [`QuestionInfo`]
    pub const QUESTION_ADDED: &str = "question.added";
    /// `data`: `{name, ok, error}` when a sign-in started with `mcp.login` finishes.
    pub const MCP_LOGIN_DONE: &str = "mcp.login_done";
    /// `data`: `{id, answer}`
    pub const QUESTION_RESOLVED: &str = "question.resolved";
    pub const APPROVAL_RESOLVED: &str = "approval.resolved";
    /// `data`: [`crate::tickets::TicketsChanged`]
    pub const TICKET_UPDATED: &str = "ticket.updated";
    pub const FILE_CONFLICT: &str = "file.conflict";
    /// The client fell behind and missed events; it should re-fetch lists.
    pub const LAGGED: &str = "lagged";
}

// ------------------------------------------------------------------ JSON-RPC

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl Request {
    pub fn new(id: u64, method: &str, params: Value) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            method: method.into(),
            params,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

pub mod codes {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL: i64 = -32603;
    /// Application errors (unknown agent, bad model…).
    pub const FAILED: i64 = -32000;
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            result: Some(result),
            error: None,
        }
    }
    pub fn err(id: u64, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            result: None,
            error: Some(RpcError {
                code,
                message: message.into(),
            }),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Notification {
    pub jsonrpc: String,
    pub method: String,
    pub params: EventEnvelope,
}

impl Notification {
    pub fn event(e: EventEnvelope) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            method: "event".into(),
            params: e,
        }
    }
}

/// Anything the server sends.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerMessage {
    Response(Response),
    Notification(Notification),
}

/// One event, numbered so a reconnecting client can ask for what it missed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub seq: u64,
    pub ts: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub kind: String,
    pub data: Value,
}

// ------------------------------------------------------------------ data

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    /// Working on a request.
    Running,
    /// Waiting for an approval.
    Waiting,
    /// Finished its last request; can take another.
    Done,
    /// Stopped by the user or a limit.
    Stopped,
    /// The last request ended with an error.
    Failed,
}

impl AgentStatus {
    pub fn label(&self) -> &'static str {
        match self {
            AgentStatus::Running => "running",
            AgentStatus::Waiting => "waiting",
            AgentStatus::Done => "done",
            AgentStatus::Stopped => "stopped",
            AgentStatus::Failed => "failed",
        }
    }
    pub fn is_active(&self) -> bool {
        matches!(self, AgentStatus::Running | AgentStatus::Waiting)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentInfo {
    pub id: String,
    pub title: String,
    pub project: String,
    /// `provider:model`
    pub model: String,
    pub mode: String,
    pub status: AgentStatus,
    pub created: String,
    pub updated: String,
    /// Tool calls made so far.
    pub steps: u32,
    pub usage: Usage,
    /// Estimated cost in USD, when the model's price is known.
    pub cost: Option<f64>,
    /// Input tokens of the latest request (how full the context is).
    pub context_tokens: u64,
    pub session_id: String,
    /// Messages waiting to be sent after the current request.
    pub queued: usize,
    /// The latest tool calls, newest last: (tool, summary, result summary).
    pub recent: Vec<RecentStep>,
    pub last_error: Option<String>,
    /// The agent's task list (`todo_write`).
    #[serde(default)]
    pub todos: Vec<pigeon_core::Todo>,
    /// A finished plan waiting for the user's approval.
    #[serde(default)]
    pub plan: Option<pigeon_core::plan::PlanDraft>,
    /// The ticket it works on.
    #[serde(default)]
    pub ticket: Option<tickets::TicketTag>,
    /// What the project's own files ask for and don't get until they're trusted.
    #[serde(default)]
    pub untrusted: Vec<String>,
    /// What those files looked like (names what is being trusted).
    #[serde(default)]
    pub fingerprint: Option<String>,
    /// The agent's MCP servers.
    #[serde(default)]
    pub mcp: Vec<McpState>,
    /// Background commands it started.
    #[serde(default)]
    pub processes: Vec<pigeon_core::process::ProcessInfo>,
    /// Current errors and warnings from language servers.
    #[serde(default)]
    pub problems: Vec<pigeon_core::DiagItem>,
    /// The agent's debug session, when it debugs something.
    #[serde(default)]
    pub debug: Option<pigeon_core::DebugInfo>,
    /// Computer use: what the agent is doing with the screen.
    #[serde(default)]
    pub computer: Option<pigeon_core::ComputerInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessRef {
    pub agent_id: String,
    pub process_id: String,
}

/// One MCP server of one agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpState {
    pub name: String,
    /// `connecting`, `ready`, `needs_auth`, `failed` or `disabled`
    pub state: String,
    pub detail: Option<String>,
    pub tools: usize,
}

/// A configured MCP server, as written in its config file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpEntry {
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    pub cwd: Option<String>,
    pub url: Option<String>,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub oauth: bool,
    pub timeout: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpServerInfo {
    pub name: String,
    /// Where it is configured (e.g. `global`, `Claude (user)`).
    pub source: String,
    /// Pigeon's own config (can be edited and removed here).
    pub editable: bool,
    pub enabled: bool,
    /// `stdio`, `http` or `sse`
    pub kind: String,
    pub entry: McpEntry,
    /// A remote server with a stored sign-in.
    pub signed_in: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpTestReport {
    pub name: String,
    pub state: String,
    pub detail: Option<String>,
    /// (tool, description, read-only)
    pub tools: Vec<(String, String, bool)>,
    pub prompts: Vec<String>,
    pub resources: Vec<String>,
    pub log: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpPreset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub entry: McpEntry,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpSet {
    /// A project folder; `None` changes the global config.
    #[serde(default)]
    pub project: Option<String>,
    pub name: String,
    pub entry: McpEntry,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpName {
    #[serde(default)]
    pub project: Option<String>,
    pub name: String,
    /// For `mcp.set_enabled`.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// For `mcp.log`.
    #[serde(default)]
    pub lines: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecentStep {
    pub tool: String,
    pub summary: String,
    pub result: Option<String>,
    pub is_error: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateAgent {
    /// Project directory (absolute, or relative to the daemon's cwd).
    pub project: String,
    /// First message. Optional: an agent can start idle.
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentRef {
    pub agent_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SendMessage {
    pub agent_id: String,
    pub text: String,
    /// Images attached to the message.
    #[serde(default)]
    pub images: Vec<ImageInput>,
}

/// An image sent with a message: a file the daemon can read, or the bytes.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImageInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Base64 file bytes (PNG, JPEG, GIF, WebP).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetModel {
    pub agent_id: String,
    pub model: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetMode {
    pub agent_id: String,
    pub mode: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct History {
    pub messages: Vec<Message>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApprovalInfo {
    pub id: String,
    pub agent_id: String,
    pub agent_title: String,
    pub project: String,
    pub created: String,
    pub request: ApprovalRequest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    AllowOnce,
    /// Allow, and save a rule in the project's `.pigeon/config.toml`.
    AllowProject,
    /// Allow, and save a rule in the global `config.toml`.
    AllowGlobal,
    Deny,
}

/// A question an agent asked the user (`ask_user`), waiting for an answer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuestionInfo {
    pub id: String,
    pub agent_id: String,
    pub agent_title: String,
    pub project: String,
    pub created: String,
    pub question: pigeon_core::Question,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnswerQuestion {
    pub question_id: String,
    pub reply: pigeon_core::QuestionReply,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetSkillEnabled {
    pub name: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnswerApproval {
    pub approval_id: String,
    pub answer: Answer,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Subscribe {
    /// Send stored events after this sequence number first (reconnect).
    #[serde(default)]
    pub after_seq: Option<u64>,
    /// Only events for this agent (plus approval and daemon events).
    #[serde(default)]
    pub agent_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub version: String,
    pub protocol: u32,
    pub pid: u32,
    pub started: String,
    pub endpoint: String,
    pub agents: usize,
    pub running: usize,
    pub waiting: usize,
    pub clients: usize,
    pub spend_today: f64,
    pub last_seq: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProjectRef {
    #[serde(default)]
    pub project: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuleChange {
    /// `None` changes the global config.
    #[serde(default)]
    pub project: Option<String>,
    /// `allow` or `deny`
    pub effect: String,
    pub rule: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuleInfo {
    pub effect: String,
    pub rule: String,
    /// `global` or `project`
    pub scope: String,
    pub file: String,
    /// The project of a `project` rule.
    #[serde(default)]
    pub project: String,
    pub hits: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    /// Project folder the session ran in.
    #[serde(default)]
    pub project: String,
    pub path: String,
    pub title: String,
    pub turns: usize,
    pub model: String,
    pub modified: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub path: String,
    pub name: String,
    pub sessions: usize,
    /// Newest session time (RFC 3339), if any.
    pub last_active: Option<String>,
    pub agents: usize,
    pub running: usize,
    pub waiting: usize,
    pub branch: Option<String>,
    /// PIGEON.md / AGENTS.md / CLAUDE.md found in the folder.
    pub instruction_files: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResumeAgent {
    /// Path of the session file to continue.
    pub session_path: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetKey {
    pub provider: String,
    pub key: String,
}

/// Global settings the desktop app edits.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GlobalSettings {
    pub model: Option<String>,
    pub mode: Option<String>,
    pub theme: Option<String>,
    pub searxng_url: Option<String>,
    pub idle_minutes: Option<u64>,
    /// Paths, for display.
    pub config_file: String,
    pub data_dir: String,
    pub logs_dir: String,
}

/// Change one global setting: `model`, `mode`, `theme`, `searxng_url` or `idle_minutes`.
/// An empty value removes it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetSetting {
    pub key: String,
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderSummary {
    pub name: String,
    pub label: String,
    pub key: Option<String>,
    pub needs_key: bool,
    pub base_url: String,
    pub models: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LedgerSummary {
    pub spend_today: f64,
    pub spend_month: f64,
    pub model_calls_today: u64,
    pub tool_calls_today: u64,
    pub denied_today: u64,
    /// Budget-weighted tokens used today by every Pigeon process.
    #[serde(default)]
    pub tokens_today: u64,
    /// Commands and paths approved by hand most often in the last 7 days.
    pub asked_often: Vec<AskedOften>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AskedOften {
    pub tool: String,
    pub subject: String,
    pub count: u64,
    pub projects: u64,
}

// ------------------------------------------------------------------ endpoint

/// Where `pigeond` listens. `PIGEON_SOCKET` overrides the default.
pub fn default_endpoint() -> PathBuf {
    if let Some(p) = std::env::var_os("PIGEON_SOCKET") {
        return PathBuf::from(p);
    }
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
        let user: String = user
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        PathBuf::from(format!(r"\\.\pipe\pigeon-{user}"))
    }
    #[cfg(unix)]
    {
        let base = match std::env::var_os("XDG_RUNTIME_DIR") {
            Some(d) if !d.is_empty() => PathBuf::from(d).join("pigeon"),
            _ => {
                // SAFETY: getuid has no preconditions.
                let uid = unsafe { libc::getuid() };
                std::env::temp_dir().join(format!("pigeon-{uid}"))
            }
        };
        base.join("pigeond.sock")
    }
}

/// Encode one message as a line.
pub fn encode<T: Serialize>(msg: &T) -> String {
    let mut s = serde_json::to_string(msg).expect("protocol messages serialize");
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn server_messages_roundtrip() {
        let r = encode(&Response::ok(3, json!({"a":1})));
        assert!(
            matches!(serde_json::from_str::<ServerMessage>(r.trim()).unwrap(), ServerMessage::Response(x) if x.id == 3)
        );
        let n = encode(&Notification::event(EventEnvelope {
            seq: 9,
            ts: "t".into(),
            agent_id: None,
            kind: kinds::LAGGED.into(),
            data: json!({}),
        }));
        assert!(
            matches!(serde_json::from_str::<ServerMessage>(n.trim()).unwrap(), ServerMessage::Notification(x) if x.params.seq == 9)
        );
        let a: AnswerApproval =
            serde_json::from_value(json!({"approval_id":"x","answer":"allow_project"})).unwrap();
        assert_eq!(a.answer, Answer::AllowProject);
    }
}
