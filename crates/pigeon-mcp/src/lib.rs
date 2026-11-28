//! Pigeon's MCP client: find servers, connect, and expose their tools,
//! resources and prompts to agents.

pub mod auth;
pub mod config;
pub mod edit;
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

/// What a connection test found.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct TestReport {
    pub name: String,
    pub status: Status,
    /// (tool name, description, read-only)
    pub tools: Vec<(String, String, bool)>,
    pub prompts: Vec<String>,
    pub resources: Vec<String>,
    /// The end of the server's log.
    pub log: String,
}

/// The end of a server's log file.
pub fn log_tail(dirs: &pigeon_config::Dirs, name: &str, lines: usize) -> String {
    let text = std::fs::read_to_string(dirs.logs().join("mcp").join(format!("{name}.log")))
        .unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// Connect to one server, list what it offers, disconnect.
pub async fn test_server(
    dirs: &pigeon_config::Dirs,
    cwd: &std::path::Path,
    name: &str,
) -> anyhow::Result<TestReport> {
    use pigeon_core::ToolSource;
    let mut cfg = config::discover(dirs, cwd)
        .into_iter()
        .find(|s| s.name == name)
        .ok_or_else(|| anyhow::anyhow!("no MCP server named {name} (`pigeon mcp list`)"))?;
    cfg.enabled = true;
    let opts = HubOptions {
        project_root: cwd.to_path_buf(),
        log_dir: dirs.logs().join("mcp"),
        artifact_dir: dirs.data.join("artifacts"),
        startup_timeout: std::time::Duration::from_secs(60),
        tool_search: ToolSearch::Never,
        context_window: 1_000_000,
    };
    let hub = McpHub::start(vec![cfg], opts);
    hub.ready().await;
    let status = hub
        .statuses()
        .into_iter()
        .next()
        .map(|s| s.status)
        .unwrap_or(Status::Connecting);
    let tools = hub
        .specs()
        .into_iter()
        .map(|s| {
            let ro = hub
                .get(&s.name)
                .is_some_and(|t| t.kind() == pigeon_core::ToolKind::Read);
            (
                s.name,
                s.description.lines().next().unwrap_or("").to_string(),
                ro,
            )
        })
        .collect();
    let prompts = hub.prompt_commands().into_iter().map(|(c, _)| c).collect();
    let resources = hub
        .resources()
        .into_iter()
        .map(|(s, r)| format!("@{s}:{}", r.uri))
        .collect();
    hub.shutdown().await;
    Ok(TestReport {
        name: name.to_string(),
        status,
        tools,
        prompts,
        resources,
        log: log_tail(dirs, name, 20),
    })
}
