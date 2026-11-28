//! Pigeon's language-server client: problems reported after edits and a
//! read-only `lsp` tool for code navigation.

pub mod client;
pub mod framing;
pub mod hub;
pub mod install;
pub mod tool;

pub use hub::{LspHub, ServerSpec, ServerState, ServerStatus};
pub use tool::LspTool;

/// Give an agent language servers: problems after edits and the `lsp` tool.
pub fn attach(
    tools: &mut pigeon_core::ToolRegistry,
    ctx: &mut pigeon_core::ToolCtx,
    hub: std::sync::Arc<LspHub>,
) {
    ctx.code_intel = Some(hub.clone());
    tools.register(std::sync::Arc::new(LspTool::new(hub)));
}
