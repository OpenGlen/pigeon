//! Pigeon core: the provider-neutral message model, the `Provider`, `Tool` and
//! `Executor` traits, permission checks, the agent loop and session files.
//!
//! Nothing in this crate knows about a specific model API or about the screen.

pub mod agent;
pub mod auto;
pub mod events;
pub mod message;
pub mod permission;
pub mod plan;
pub mod process;
pub mod prompt;
pub mod provider;
pub mod services;
pub mod session;
pub mod skills;
pub mod testing;
pub mod tool;

pub mod budget;
pub mod compact;
pub mod hooks;
pub mod image;
pub mod memory;
pub mod names;
pub use agent::{Agent, AgentConfig};
pub use events::{
    AgentEvent, PermissionAsk, PermissionReply, Question, QuestionAsk, QuestionOption,
    QuestionReply, StepAsk, StepReply, UserPrompter,
};
pub use image::{ImageRef, ImageStore};
pub use message::{Block, Message, Role};
pub use names::{model_name, model_title};
pub use permission::{DesktopPolicy, DesktopRule, Mode, PermissionState, Rule, Verdict};
pub use provider::{
    Effort, Event, EventStream, Provider, ProviderRequest, StopReason, ToolSpec, Usage,
};
pub use services::{
    AgentServices, ModelResolver, ParentHandle, Todo, TodoStatus, checklist_from_markdown,
    todo_progress, todo_rows,
};
pub use tool::{
    CodeIntel, ComputerInfo, DebugInfo, DiagItem, ExecOutput, ExecSpec, Executor, Preview,
    StopHook, Tool, ToolCtx, ToolKind, ToolOutput, ToolRegistry, ToolSource, tool_label,
};

/// Rough token estimate used for `/context` and logging (about 4 characters per token).
pub fn estimate_tokens(chars: usize) -> u64 {
    (chars as u64).div_ceil(4)
}
