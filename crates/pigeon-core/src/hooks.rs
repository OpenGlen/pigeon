//! User hooks (commands run on agent events), as the agent loop sees them.
//! The runner lives in `pigeon-hooks`; this is the interface.

use async_trait::async_trait;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookPermission {
    /// Run without asking.
    Allow,
    /// Refuse the tool call.
    Deny,
    /// Ask the user even if a rule or the mode would allow it.
    Ask,
}

/// One command that ran.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HookRun {
    pub command: String,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub ms: u64,
}

/// What the hooks of one event decided, combined.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HookOutcome {
    /// Blocked, with the reason (for the model, or the user for prompts).
    pub block: Option<String>,
    /// Text to add for the model (UserPromptSubmit, SessionStart, PostToolUse).
    pub context: Vec<String>,
    /// PreToolUse: a decision about the permission prompt.
    pub permission: Option<(HookPermission, String)>,
    /// `continue: false`: stop the agent, with this reason.
    pub stop: Option<String>,
    pub ran: Vec<HookRun>,
}

impl HookOutcome {
    pub fn context_text(&self) -> Option<String> {
        let t = self
            .context
            .iter()
            .map(|c| c.trim())
            .filter(|c| !c.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        (!t.is_empty()).then_some(t)
    }
}

/// Runs the user's hooks. `payload` has the event's own fields; the runner adds
/// the common ones (session, cwd, event name).
#[async_trait]
pub trait Hooks: Send + Sync {
    /// Any hooks for this event (and tool, for tool events)?
    fn has(&self, event: &str, tool: Option<&str>) -> bool;
    async fn run(&self, event: &str, tool: Option<&str>, payload: Value) -> HookOutcome;
}
