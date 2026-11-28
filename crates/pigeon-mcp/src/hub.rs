//! `McpHub`: one agent's MCP servers. Connects them, keeps their tools,
//! prompts and resources, and offers the tools to the agent as a `ToolSource`.

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use pigeon_core::{Tool, ToolCtx, ToolKind, ToolOutput, ToolSource, ToolSpec};
use rmcp::model::{
    CallToolRequestParams, ClientCapabilities, ClientConfig, ContentBlock, Implementation, Prompt,
    Resource, ResourceContents,
};
use rmcp::service::{MaybeSendFuture, NotificationContext, RunningService};
use rmcp::transport::TokioChildProcess;
use rmcp::{ClientHandler, RoleClient, ServiceExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncBufReadExt;
use tokio::sync::{Notify, watch};

use crate::config::{ServerConfig, Transport, expand, tool_name};

/// How to send MCP tool definitions (`[mcp] tool_search`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolSearch {
    /// Defer when definitions would take more than 10% of the context window.
    Auto,
    Always,
    Never,
}

impl ToolSearch {
    pub fn parse(s: Option<&str>) -> Self {
        match s {
            Some("always") => ToolSearch::Always,
            Some("never") => ToolSearch::Never,
            _ => ToolSearch::Auto,
        }
    }
}

#[derive(Clone, Debug)]
pub struct HubOptions {
    pub project_root: PathBuf,
    /// Server stderr goes to `<log_dir>/<server>.log`.
    pub log_dir: PathBuf,
    /// Images from tool results are saved here.
    pub artifact_dir: PathBuf,
    pub startup_timeout: Duration,
    pub tool_search: ToolSearch,
    /// The model's context window in tokens, for the deferral threshold.
    pub context_window: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Disabled,
    Connecting,
    Ready {
        tools: usize,
        prompts: usize,
        resources: usize,
    },
    NeedsAuth,
    Failed {
        error: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerStatus {
    pub name: String,
    pub status: Status,
    pub source: crate::config::ServerSource,
}

type Client = RunningService<RoleClient, Handler>;
type StatusListener = Box<dyn Fn(ServerStatus) + Send + Sync>;

#[derive(Clone)]
pub(crate) struct Handler {
    changed: Arc<Notify>,
}

impl ClientHandler for Handler {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("pigeon", env!("CARGO_PKG_VERSION")),
        )
    }
    fn on_tool_list_changed(
        &self,
        _context: NotificationContext<RoleClient>,
    ) -> impl Future<Output = ()> + MaybeSendFuture + '_ {
        self.changed.notify_one();
        std::future::ready(())
    }
}

struct Server {
    config: ServerConfig,
    status: Status,
    client: Option<Arc<Client>>,
    tools: Vec<rmcp::model::Tool>,
    prompts: Vec<Prompt>,
    resources: Vec<Resource>,
    instructions: Option<String>,
}

pub(crate) struct Inner {
    servers: Mutex<BTreeMap<String, Server>>,
    opts: HubOptions,
    started: Instant,
    /// Number of servers still connecting.
    pending: watch::Sender<usize>,
    /// Deferred tools the model has loaded with `tool_search`.
    loaded: Mutex<HashSet<String>>,
    /// Called when a server's status changes.
    on_status: Mutex<Option<StatusListener>>,
}

/// One agent's MCP servers. Cheap to clone.
#[derive(Clone)]
pub struct McpHub(pub(crate) Arc<Inner>);

fn first_line(s: &str) -> String {
    s.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .chars()
        .take(300)
        .collect()
}

impl McpHub {
    /// Start connecting every enabled server in the background.
    pub fn start(servers: Vec<ServerConfig>, opts: HubOptions) -> Self {
        let enabled = servers.iter().filter(|s| s.enabled).count();
        let (pending, _) = watch::channel(enabled);
        let map = servers
            .into_iter()
            .map(|c| {
                let status = if c.enabled {
                    Status::Connecting
                } else {
                    Status::Disabled
                };
                (
                    c.name.clone(),
                    Server {
                        config: c,
                        status,
                        client: None,
                        tools: vec![],
                        prompts: vec![],
                        resources: vec![],
                        instructions: None,
                    },
                )
            })
            .collect();
        let hub = McpHub(Arc::new(Inner {
            servers: Mutex::new(map),
            opts,
            started: Instant::now(),
            pending,
            loaded: Mutex::new(HashSet::new()),
            on_status: Mutex::new(None),
        }));
        let names: Vec<String> = hub
            .0
            .servers
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.config.enabled)
            .map(|s| s.config.name.clone())
            .collect();
        for n in names {
            let h = hub.clone();
            tokio::spawn(async move {
                h.connect(&n).await;
                h.0.pending.send_modify(|p| *p = p.saturating_sub(1));
            });
        }
        hub
    }

    /// No servers configured.
    pub fn is_empty(&self) -> bool {
        self.0.servers.lock().unwrap().is_empty()
    }

    pub fn set_status_listener(&self, f: impl Fn(ServerStatus) + Send + Sync + 'static) {
        *self.0.on_status.lock().unwrap() = Some(Box::new(f));
    }

    pub fn statuses(&self) -> Vec<ServerStatus> {
        self.0
            .servers
            .lock()
            .unwrap()
            .values()
            .map(|s| ServerStatus {
                name: s.config.name.clone(),
                status: s.status.clone(),
                source: s.config.source,
            })
            .collect()
    }

    fn set_status(&self, name: &str, status: Status) {
        let st = {
            let mut servers = self.0.servers.lock().unwrap();
            let Some(s) = servers.get_mut(name) else {
                return;
            };
            s.status = status;
            ServerStatus {
                name: name.to_string(),
                status: s.status.clone(),
                source: s.config.source,
            }
        };
        if let Some(f) = &*self.0.on_status.lock().unwrap() {
            f(st);
        }
    }

    fn log_file(&self, name: &str) -> PathBuf {
        self.0.opts.log_dir.join(format!("{name}.log"))
    }

    /// Connect (or reconnect) one server and load its lists.
    pub async fn connect(&self, name: &str) {
        let Some(cfg) = self
            .0
            .servers
            .lock()
            .unwrap()
            .get(name)
            .map(|s| s.config.clone())
        else {
            return;
        };
        self.set_status(name, Status::Connecting);
        let timeout = self.0.opts.startup_timeout.max(Duration::from_secs(5));
        let result = tokio::time::timeout(timeout * 3, self.open(&cfg)).await;
        match result {
            Ok(Ok(client)) => self.loaded_client(name, client).await,
            Ok(Err(e)) => {
                let msg = format!("{e:#}");
                tracing::warn!("MCP server {name}: {msg}");
                let status = if e.downcast_ref::<crate::http::NeedsAuth>().is_some() {
                    Status::NeedsAuth
                } else {
                    Status::Failed { error: msg }
                };
                self.set_status(name, status);
            }
            Err(_) => self.set_status(
                name,
                Status::Failed {
                    error: format!("did not start within {} s", (timeout * 3).as_secs()),
                },
            ),
        }
    }

    async fn open(&self, cfg: &ServerConfig) -> anyhow::Result<Client> {
        let changed = Arc::new(Notify::new());
        let handler = Handler {
            changed: changed.clone(),
        };
        let client = match &cfg.transport {
            Transport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                let command = expand(command);
                let mut cmd = rmcp::transport::which_command(&command)
                    .unwrap_or_else(|_| tokio::process::Command::new(&command));
                cmd.args(args.iter().map(|a| expand(a)));
                for (k, v) in env {
                    cmd.env(k, expand(v));
                }
                let dir = cwd
                    .as_ref()
                    .map(|c| PathBuf::from(expand(c)))
                    .unwrap_or_else(|| self.0.opts.project_root.clone());
                cmd.current_dir(dir);
                let (transport, stderr) = TokioChildProcess::builder(cmd)
                    .stderr(Stdio::piped())
                    .spawn()?;
                if let Some(err) = stderr {
                    let path = self.log_file(&cfg.name);
                    tokio::spawn(async move {
                        let _ = tokio::fs::create_dir_all(path.parent().unwrap()).await;
                        let mut lines = tokio::io::BufReader::new(err).lines();
                        let mut out = tokio::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&path)
                            .await
                            .ok();
                        while let Ok(Some(l)) = lines.next_line().await {
                            if let Some(f) = out.as_mut() {
                                use tokio::io::AsyncWriteExt;
                                let _ = f.write_all(format!("{l}\n").as_bytes()).await;
                            }
                        }
                    });
                }
                handler.serve(transport).await?
            }
            Transport::Http { .. } => crate::http::connect(cfg, handler).await?,
            Transport::Sse { .. } => anyhow::bail!(
                "SSE servers aren't supported; use the server's streamable HTTP endpoint"
            ),
        };
        // Refresh the lists when the server says they changed.
        let hub = self.clone();
        let name = cfg.name.clone();
        tokio::spawn(async move {
            loop {
                changed.notified().await;
                let client = hub
                    .0
                    .servers
                    .lock()
                    .unwrap()
                    .get(&name)
                    .and_then(|s| s.client.clone());
                let Some(c) = client else { return };
                if let Ok(tools) = c.list_all_tools().await
                    && let Some(s) = hub.0.servers.lock().unwrap().get_mut(&name)
                {
                    s.tools = tools;
                }
            }
        });
        Ok(client)
    }

    async fn loaded_client(&self, name: &str, client: Client) {
        let info = client.peer_info();
        let caps = info
            .as_ref()
            .map(|i| i.capabilities.clone())
            .unwrap_or_default();
        let instructions = info
            .as_ref()
            .and_then(|i| i.instructions.clone())
            .filter(|s| !s.trim().is_empty());
        let tools = if caps.tools.is_some() {
            client.list_all_tools().await.unwrap_or_default()
        } else {
            vec![]
        };
        let prompts = if caps.prompts.is_some() {
            client.list_all_prompts().await.unwrap_or_default()
        } else {
            vec![]
        };
        let resources = if caps.resources.is_some() {
            client.list_all_resources().await.unwrap_or_default()
        } else {
            vec![]
        };
        let status = Status::Ready {
            tools: tools.len(),
            prompts: prompts.len(),
            resources: resources.len(),
        };
        {
            let mut servers = self.0.servers.lock().unwrap();
            if let Some(s) = servers.get_mut(name) {
                s.client = Some(Arc::new(client));
                s.tools = tools;
                s.prompts = prompts;
                s.resources = resources;
                s.instructions = instructions;
            }
        }
        self.set_status(name, status);
    }

    /// Disconnect every server (child processes are stopped).
    pub async fn shutdown(&self) {
        let clients: Vec<Arc<Client>> = self
            .0
            .servers
            .lock()
            .unwrap()
            .values_mut()
            .filter_map(|s| s.client.take())
            .collect();
        for c in clients {
            if let Ok(mut c) = Arc::try_unwrap(c) {
                let _ = c.close_with_timeout(Duration::from_secs(3)).await;
            }
        }
    }

    pub(crate) fn client(&self, server: &str) -> Option<Arc<Client>> {
        self.0
            .servers
            .lock()
            .unwrap()
            .get(server)
            .and_then(|s| s.client.clone())
    }

    pub fn prompts(&self) -> Vec<(String, Prompt)> {
        self.0
            .servers
            .lock()
            .unwrap()
            .values()
            .flat_map(|s| {
                s.prompts
                    .iter()
                    .map(move |p| (s.config.name.clone(), p.clone()))
            })
            .collect()
    }

    pub fn resources(&self) -> Vec<(String, Resource)> {
        self.0
            .servers
            .lock()
            .unwrap()
            .values()
            .flat_map(|s| {
                s.resources
                    .iter()
                    .map(move |r| (s.config.name.clone(), r.clone()))
            })
            .collect()
    }

    /// Every tool of every ready server: (server, definition).
    fn all_tools(&self) -> Vec<(String, rmcp::model::Tool, u64)> {
        let servers = self.0.servers.lock().unwrap();
        let mut v = Vec::new();
        for s in servers.values() {
            for t in &s.tools {
                v.push((s.config.name.clone(), t.clone(), s.config.timeout));
            }
        }
        v
    }

    fn wrap(&self, server: &str, t: &rmcp::model::Tool, timeout: u64) -> McpTool {
        let read_only = t
            .annotations
            .as_ref()
            .and_then(|a| a.read_only_hint)
            .unwrap_or(false);
        McpTool {
            hub: self.clone(),
            server: server.to_string(),
            tool: t.name.to_string(),
            name: tool_name(server, &t.name),
            description: t.description.as_deref().unwrap_or("").to_string(),
            schema: Value::Object((*t.input_schema).clone()),
            kind: if read_only {
                ToolKind::Read
            } else {
                ToolKind::Execute
            },
            timeout: Duration::from_secs(timeout),
        }
    }

    /// True when tool definitions should be loaded on demand.
    pub fn deferring(&self) -> bool {
        match self.0.opts.tool_search {
            ToolSearch::Never => false,
            ToolSearch::Always => true,
            ToolSearch::Auto => {
                let chars: usize = self
                    .all_tools()
                    .iter()
                    .map(|(s, t, _)| {
                        tool_name(s, &t.name).len()
                            + t.description.as_deref().map_or(0, str::len)
                            + Value::Object((*t.input_schema).clone()).to_string().len()
                    })
                    .sum();
                pigeon_core::estimate_tokens(chars) * 10 > self.0.opts.context_window.max(1)
            }
        }
    }

    /// Mark deferred tools as loaded; returns the names that exist.
    pub fn load(&self, names: &[String]) -> Vec<String> {
        let known: HashSet<String> = self
            .all_tools()
            .iter()
            .map(|(s, t, _)| tool_name(s, &t.name))
            .collect();
        let mut loaded = self.0.loaded.lock().unwrap();
        names
            .iter()
            .filter(|n| known.contains(*n))
            .inspect(|n| {
                loaded.insert((*n).clone());
            })
            .cloned()
            .collect()
    }

    /// Deferred tools matching a `tool_search` query: `select:a,b` or keywords (best 5).
    pub fn search(&self, query: &str) -> Vec<(String, String)> {
        let all: Vec<(String, String)> = self
            .all_tools()
            .iter()
            .map(|(s, t, _)| {
                (
                    tool_name(s, &t.name),
                    first_line(t.description.as_deref().unwrap_or("")),
                )
            })
            .collect();
        if let Some(list) = query.trim().strip_prefix("select:") {
            let want: Vec<&str> = list.split(',').map(str::trim).collect();
            return all
                .into_iter()
                .filter(|(n, _)| want.contains(&n.as_str()))
                .collect();
        }
        let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
        let mut scored: Vec<(usize, (String, String))> = all
            .into_iter()
            .map(|(n, d)| {
                let (nl, dl) = (n.to_lowercase(), d.to_lowercase());
                let score = words
                    .iter()
                    .map(|w| {
                        if nl.contains(w.as_str()) {
                            3
                        } else if dl.contains(w.as_str()) {
                            1
                        } else {
                            0
                        }
                    })
                    .sum::<usize>();
                (score, (n, d))
            })
            .filter(|(s, _)| *s > 0)
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.0.cmp(&b.1.0)));
        scored.into_iter().take(5).map(|(_, x)| x).collect()
    }
}

#[async_trait]
impl ToolSource for McpHub {
    fn specs(&self) -> Vec<ToolSpec> {
        let defer = self.deferring();
        let loaded = self.0.loaded.lock().unwrap().clone();
        self.all_tools()
            .iter()
            .map(|(s, t, timeout)| self.wrap(s, t, *timeout))
            .filter(|t| !defer || loaded.contains(&t.name))
            .map(|t| t.spec())
            .collect()
    }

    fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.all_tools()
            .iter()
            .find(|(s, t, _)| tool_name(s, &t.name) == name)
            .map(|(s, t, timeout)| Arc::new(self.wrap(s, t, *timeout)) as Arc<dyn Tool>)
    }

    fn prompt_section(&self) -> Option<String> {
        let mut out = String::new();
        let servers = self.0.servers.lock().unwrap();
        let with_instr: Vec<_> = servers
            .values()
            .filter_map(|s| {
                s.instructions
                    .as_ref()
                    .map(|i| (s.config.name.clone(), i.clone()))
            })
            .collect();
        drop(servers);
        if !with_instr.is_empty() {
            out.push_str("# MCP servers\nTools named mcp__<server>__<tool> come from these servers. Their instructions:\n");
            for (n, i) in with_instr {
                let i: String = i.chars().take(2000).collect();
                out.push_str(&format!("\n## {n}\n{}\n", i.trim()));
            }
        }
        if self.deferring() {
            let loaded = self.0.loaded.lock().unwrap().clone();
            let mut names: Vec<String> = self
                .all_tools()
                .iter()
                .map(|(s, t, _)| tool_name(s, &t.name))
                .filter(|n| !loaded.contains(n))
                .collect();
            names.sort();
            if !names.is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str("# Deferred tools\nThese MCP tools are available but their definitions aren't loaded. Load the ones you need with tool_search (`select:name1,name2`, or keywords) before calling them:\n");
                out.push_str(&names.join("\n"));
                out.push('\n');
            }
        }
        (!out.is_empty()).then_some(out)
    }

    async fn ready(&self) {
        let deadline = self.0.started + self.0.opts.startup_timeout;
        let mut rx = self.0.pending.subscribe();
        let _ = tokio::time::timeout_at(deadline.into(), rx.wait_for(|p| *p == 0)).await;
    }
}

/// An MCP server's tool, as one of the agent's tools.
pub struct McpTool {
    hub: McpHub,
    server: String,
    tool: String,
    name: String,
    description: String,
    schema: Value,
    kind: ToolKind,
    timeout: Duration,
}

/// Turn a tool result into text; images are saved to files.
pub fn content_text(
    content: &[ContentBlock],
    structured: Option<&Value>,
    artifact_dir: &std::path::Path,
) -> String {
    use base64::Engine;
    let mut parts: Vec<String> = Vec::new();
    for c in content {
        if let Some(t) = c.as_text() {
            parts.push(t.text.clone());
        } else if let Some(img) = c.as_image() {
            let ext = img.mime_type.split('/').nth(1).unwrap_or("bin").to_string();
            let path = artifact_dir.join(format!("{}.{ext}", uuid_like()));
            let saved = base64::engine::general_purpose::STANDARD
                .decode(img.data.as_bytes())
                .ok()
                .and_then(|bytes| {
                    std::fs::create_dir_all(artifact_dir)
                        .ok()
                        .and_then(|_| std::fs::write(&path, bytes).ok())
                });
            parts.push(match saved {
                Some(_) => format!("[image {} saved to {}]", img.mime_type, path.display()),
                None => format!("[image {} could not be saved]", img.mime_type),
            });
        } else if let Some(r) = c.as_resource() {
            match &r.resource {
                ResourceContents::TextResourceContents { uri, text, .. } => {
                    parts.push(format!("[resource {uri}]\n{text}"))
                }
                ResourceContents::BlobResourceContents { uri, mime_type, .. } => {
                    parts.push(format!(
                        "[resource {uri} ({})]",
                        mime_type.as_deref().unwrap_or("binary")
                    ))
                }
                other => parts.push(serde_json::to_string(other).unwrap_or_default()),
            }
        } else {
            parts.push(serde_json::to_string(c).unwrap_or_default());
        }
    }
    if parts.iter().all(|p| p.trim().is_empty())
        && let Some(s) = structured
    {
        return serde_json::to_string_pretty(s).unwrap_or_default();
    }
    parts.join("\n")
}

/// The images in a tool result, normalized and stored for the model.
pub fn content_images(
    content: &[ContentBlock],
    store: &pigeon_core::ImageStore,
) -> Vec<pigeon_core::ImageRef> {
    use base64::Engine;
    content
        .iter()
        .filter_map(|c| c.as_image())
        .filter_map(|img| {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(img.data.as_bytes())
                .ok()?;
            store.store_bytes(&bytes).ok()
        })
        .collect()
}

fn uuid_like() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("mcp-{n:x}")
}

#[async_trait]
impl Tool for McpTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.clone(),
            description: self.description.clone(),
            schema: self.schema.clone(),
        }
    }
    fn kind(&self) -> ToolKind {
        self.kind
    }
    fn describe(&self, input: &Value) -> String {
        let args = input.to_string();
        let short: String = args.chars().take(100).collect();
        format!(
            "{} › {} {}",
            self.server,
            self.tool,
            if args == "{}" { String::new() } else { short }
        )
    }
    fn rule_subject(&self, _input: &Value) -> String {
        self.name.clone()
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let Some(client) = self.hub.client(&self.server) else {
            return ToolOutput::error(format!("The MCP server {} isn't connected.", self.server));
        };
        let args = match input {
            Value::Object(m) => m,
            Value::Null => Default::default(),
            other => return ToolOutput::error(format!("arguments must be an object, got {other}")),
        };
        let call =
            client.call_tool(CallToolRequestParams::new(self.tool.clone()).with_arguments(args));
        let result = tokio::select! {
            r = tokio::time::timeout(self.timeout, call) => r,
            _ = ctx.cancel.cancelled() => return ToolOutput::error("Cancelled by the user."),
        };
        match result {
            Err(_) => ToolOutput::error(format!(
                "{} › {} took longer than {} s and was cancelled.",
                self.server,
                self.tool,
                self.timeout.as_secs()
            )),
            Ok(Err(e)) => ToolOutput::error(format!("MCP error from {}: {e}", self.server)),
            Ok(Ok(r)) => {
                let text = content_text(
                    &r.content,
                    r.structured_content.as_ref(),
                    &self.hub.0.opts.artifact_dir,
                );
                let mut out = if r.is_error == Some(true) {
                    ToolOutput::error(text)
                } else {
                    ToolOutput::ok(text)
                };
                out.images = content_images(&r.content, &ctx.images);
                out.with_summary(self.server.clone())
            }
        }
    }
}

/// `tool_search`: load deferred MCP tool definitions.
pub struct ToolSearchTool {
    hub: McpHub,
}

impl ToolSearchTool {
    pub fn new(hub: McpHub) -> Self {
        Self { hub }
    }
}

#[async_trait]
impl Tool for ToolSearchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "tool_search".into(),
            description: "Load MCP tools listed under # Deferred tools so you can call them. Use `select:name1,name2` for exact names, or keywords to find the best matches (up to 5). Loaded tools can be called from your next response on."
                .into(),
            schema: serde_json::json!({
                "type": "object",
                "properties": {"query": {"type": "string", "description": "`select:name1,name2` or keywords"}},
                "required": ["query"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        input
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }
    async fn call(&self, input: Value, _ctx: &ToolCtx) -> ToolOutput {
        let q = input.get("query").and_then(Value::as_str).unwrap_or("");
        let found = self.hub.search(q);
        if found.is_empty() {
            return ToolOutput::ok("No matching tools. Check the names under # Deferred tools.")
                .with_summary("0 tools");
        }
        let names: Vec<String> = found.iter().map(|(n, _)| n.clone()).collect();
        self.hub.load(&names);
        let list: Vec<String> = found.iter().map(|(n, d)| format!("- {n}: {d}")).collect();
        ToolOutput::ok(format!(
            "Loaded; you can call these now:\n{}",
            list.join("\n")
        ))
        .with_summary(format!("{} tools", names.len()))
    }
}
