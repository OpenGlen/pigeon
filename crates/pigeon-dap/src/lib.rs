//! Pigeon's debugger client (Debug Adapter Protocol) and the `debug` tool.

pub mod presets;
pub mod session;
pub mod tool;

pub use session::{Adapter, Breakpoint, Outcome, Session};
pub use tool::{DebugSlot, DebugTool};

/// Give an agent the `debug` tool, with its session kept in `slot`; the
/// session ends when the agent's background work is stopped.
pub fn attach(
    tools: &mut pigeon_core::ToolRegistry,
    ctx: &mut pigeon_core::ToolCtx,
    slot: std::sync::Arc<DebugSlot>,
) {
    let s = slot.clone();
    let stop: pigeon_core::StopHook = std::sync::Arc::new(move || s.stop_blocking());
    ctx.on_stop.lock().unwrap().push(stop.clone());
    ctx.debug_stop = Some(stop);
    tools.register(std::sync::Arc::new(DebugTool::new(slot)));
}

/// Where Pigeon keeps the debuggers it installs.
pub fn adapters_dir(data: &std::path::Path) -> std::path::PathBuf {
    data.join("adapters")
}
