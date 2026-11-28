//! Pigeon's MCP client: find servers, connect, and expose their tools,
//! resources and prompts to agents.

pub mod auth;
pub mod config;
pub mod extras;
pub mod http;
pub mod hub;

pub use config::{ServerConfig, ServerSource, Transport};
pub use hub::{HubOptions, McpHub, ServerStatus, Status, ToolSearch, ToolSearchTool};

/// Start an agent's MCP servers for `cwd` (none configured: `None`).
pub fn start_for(
    dirs: &pigeon_config::Dirs,
    cwd: &std::path::Path,
    cfg: &pigeon_config::Config,
    model_label: &str,
) -> Option<McpHub> {
    let servers = config::discover(dirs, cwd);
    if servers.is_empty() {
        return None;
    }
    let opts = HubOptions {
        project_root: cwd.to_path_buf(),
        log_dir: dirs.logs().join("mcp"),
        artifact_dir: dirs.data.join("artifacts"),
        startup_timeout: std::time::Duration::from_secs(cfg.mcp.startup_timeout.unwrap_or(20)),
        tool_search: ToolSearch::parse(cfg.mcp.tool_search.as_deref()),
        context_window: pigeon_config::pricing::context_window(model_label).unwrap_or(128_000),
    };
    Some(McpHub::start(servers, opts))
}

/// Give an agent its MCP tools (and `tool_search`).
pub fn attach(agent: &mut pigeon_core::Agent, hub: &McpHub) {
    agent.tool_sources.push(std::sync::Arc::new(hub.clone()));
    agent
        .tools
        .register(std::sync::Arc::new(ToolSearchTool::new(hub.clone())));
}
