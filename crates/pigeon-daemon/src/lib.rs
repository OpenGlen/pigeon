//! `pigeond`: runs agents in the background. The desktop app, the TUI and the
//! CLI connect over a local socket (see `pigeon-protocol`).

pub mod bus;
pub mod ledger;
pub mod scheduler;
pub mod server;
mod tickets;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use pigeon_config::{Dirs, Runtime, rules};
use pigeon_core::events::{ApprovalRequest, PermissionHandler};
use pigeon_core::prompt::{EnvInfo, build_system_prompt};
use pigeon_core::session::{self, SessionWriter};
use pigeon_core::tool::FileGuard;
use pigeon_core::{
    Agent, AgentConfig, AgentEvent, Effort, Mode, PermissionReply, PermissionState, Provider,
    StopReason, ToolCtx,
};
use pigeon_protocol::{
    AgentInfo, AgentStatus, Answer, ApprovalInfo, DaemonStatus, LedgerSummary, McpState,
    ProviderSummary, RecentStep, RuleInfo, SessionSummary, kinds,
};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::bus::Bus;
use crate::ledger::Ledger;

/// Builds providers in tests instead of calling real model APIs.
pub type ProviderFactory = Arc<dyn Fn(&str) -> Arc<dyn Provider> + Send + Sync>;

pub struct Options {
    pub dirs: Dirs,
    pub endpoint: PathBuf,
    /// Exit after this long with no running agents, no pending approvals and no clients.
    pub idle: Option<std::time::Duration>,
    pub provider_factory: Option<ProviderFactory>,
    /// Use an in-memory ledger (tests).
    pub memory_ledger: bool,
}

struct Pending {
    info: ApprovalInfo,
    reply: oneshot::Sender<PermissionReply>,
}

struct PendingQuestion {
    info: pigeon_protocol::QuestionInfo,
    reply: oneshot::Sender<pigeon_core::QuestionReply>,
}

/// A message waiting for its turn.
struct Queued {
    text: String,
    images: Vec<pigeon_core::ImageRef>,
    /// Sent as it is: no `/skill`, MCP prompt or `@mention` is looked for in it.
    raw: bool,
    /// For this turn the model gets only this tool.
    only_tool: Option<String>,
}

/// A session's current attempt at its ticket.
#[derive(Clone, Debug)]
pub(crate) struct TicketRunState {
    pub run: String,
    /// How often it was reminded to report.
    pub reminded: u8,
}

impl TicketRunState {
    pub fn new(run: &str) -> Self {
        Self {
            run: run.into(),
            reminded: 0,
        }
    }
}

/// What only Pigeon itself decides about a new session.
#[derive(Default)]
pub(crate) struct SpawnOptions {
    /// The step ticket it works on.
    pub ticket: Option<i64>,
}

pub(crate) fn last_answer(messages: &[pigeon_core::Message]) -> String {
    messages
        .iter()
        .rev()
        .find(|m| m.role == pigeon_core::Role::Assistant && !m.text().trim().is_empty())
        .map(|m| m.text().trim().to_string())
        .unwrap_or_default()
}

pub(crate) struct AgentSlot {
    info: AgentInfo,
    agent: Arc<tokio::sync::Mutex<Agent>>,
    perms: Arc<Mutex<PermissionState>>,
    project: PathBuf,
    session_path: PathBuf,
    cancel: Option<CancellationToken>,
    queue: VecDeque<Queued>,
    /// The step ticket this session is for.
    ticket: Option<i64>,
    /// Where this agent's images are stored.
    images: Arc<pigeon_core::ImageStore>,
    busy: bool,
    runtime: Arc<Runtime>,
    /// tool call id -> (tool, summary), to describe decisions.
    calls: HashMap<String, (String, String)>,
    /// Cost of sub-agents (possibly on other models), in USD.
    sub_cost: f64,
    /// This agent's MCP servers.
    mcp: Option<pigeon_mcp::McpHub>,
    /// Commands it started (stopped with it).
    processes: Arc<pigeon_core::process::ProcessTable>,
    /// Its debug session.
    debug: Arc<pigeon_dap::DebugSlot>,
}

/// Protocol form of a hub status.
fn mcp_state(s: &pigeon_mcp::ServerStatus) -> McpState {
    use pigeon_mcp::Status;
    let (state, detail, tools) = match &s.status {
        Status::Disabled => ("disabled", None, 0),
        Status::Connecting => ("connecting", None, 0),
        Status::Ready { tools, .. } => ("ready", None, *tools),
        Status::NeedsAuth => (
            "needs_auth",
            Some(format!("pigeon mcp login {}", s.name)),
            0,
        ),
        Status::Failed { error } => ("failed", Some(error.clone()), 0),
    };
    McpState {
        name: s.name.clone(),
        state: state.into(),
        detail,
        tools,
    }
}

pub struct Inner {
    opts: Options,
    agents: Mutex<BTreeMap<String, AgentSlot>>,
    approvals: Mutex<BTreeMap<String, Pending>>,
    questions: Mutex<BTreeMap<String, PendingQuestion>>,
    pub bus: Arc<Bus>,
    ledger: Ledger,
    tickets: pigeon_tickets::Tickets,
    file_guard: Arc<FileGuard>,
    pub clients: AtomicUsize,
    started: chrono::DateTime<chrono::Local>,
    last_activity: Mutex<Instant>,
    pub shutdown: CancellationToken,
    settled: tokio::sync::broadcast::Sender<Settled>,
    /// Sessions working on a ticket, by session id.
    ticket_runs: Mutex<HashMap<String, TicketRunState>>,
    /// One per project: its ticket sessions run commands one at a time.
    command_locks: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
    /// Wakes the scheduler.
    work: tokio::sync::Notify,
    work_due: std::sync::atomic::AtomicBool,
    /// Ticket sessions being created.
    launching: AtomicUsize,
}

/// A session came to rest: nothing runs and nothing is queued.
#[derive(Clone, Debug)]
pub struct Settled {
    pub agent_id: String,
    /// How its last turn ended; `None` when no turn ran.
    pub stop: Option<StopReason>,
}

/// Makes sure a session is left idle and reported as settled, also when its
/// turn panics.
struct SettleGuard {
    daemon: Daemon,
    id: String,
    stop: Option<StopReason>,
    /// Cleared when the loop ended the normal way.
    broken: bool,
}

impl Drop for SettleGuard {
    fn drop(&mut self) {
        if self.broken {
            self.stop = Some(StopReason::Other("crashed".into()));
            let mut agents = match self.daemon.0.agents.lock() {
                Ok(a) => a,
                Err(e) => e.into_inner(),
            };
            if let Some(slot) = agents.get_mut(&self.id) {
                slot.busy = false;
                slot.cancel = None;
                slot.queue.clear();
                slot.info.queued = 0;
                // As events, so they come after what the turn already sent.
                if let Ok(a) = slot.agent.try_lock() {
                    let tx = a.events_sender();
                    let _ = tx.send(AgentEvent::Error(
                        "Pigeon crashed while working on this; send a message to try again".into(),
                    ));
                    let _ = tx.send(AgentEvent::TurnFinished {
                        stop: StopReason::Other("crashed".into()),
                        duration_ms: 0,
                    });
                }
            }
            drop(agents);
            tracing::error!(agent = %self.id, "the session's turn crashed");
        }
        self.daemon.session_settled(Settled {
            agent_id: std::mem::take(&mut self.id),
            stop: self.stop.take(),
        });
    }
}

#[derive(Clone)]
pub struct Daemon(pub Arc<Inner>);

impl Inner {
    pub fn idle_duration(&self) -> Option<std::time::Duration> {
        self.opts.idle
    }
}

/// Random 12-hex-digit id: distinct from the first characters, unlike time-ordered ids.
fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

fn now() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

fn status_for(stop: &StopReason) -> AgentStatus {
    match stop {
        StopReason::EndTurn | StopReason::MaxTokens | StopReason::ToolUse => AgentStatus::Done,
        StopReason::Cancelled | StopReason::MaxTurns => AgentStatus::Stopped,
        StopReason::Refusal | StopReason::Other(_) => AgentStatus::Failed,
    }
}

/// Title of a session started without a message (replaced by the first one).
const NEW_SESSION: &str = "New session";

fn title_from(prompt: &str) -> String {
    let first = prompt
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("New agent")
        .trim();
    if first.chars().count() > 70 {
        format!("{}…", first.chars().take(69).collect::<String>())
    } else {
        first.to_string()
    }
}

impl Daemon {
    pub fn new(opts: Options) -> Result<Self> {
        let ledger = if opts.memory_ledger {
            Ledger::in_memory()?
        } else {
            Ledger::open(&opts.dirs.data.join("ledger.sqlite"))?
        };
        let tickets = if opts.memory_ledger {
            pigeon_tickets::Tickets::in_memory()?
        } else {
            pigeon_tickets::Tickets::open(&opts.dirs.data.join("tickets.db"))?
        };
        let bus = Arc::new(Bus::default());
        let file_guard = Arc::new(FileGuard::default());
        let b2 = bus.clone();
        file_guard.set_conflict_handler(move |path, first, second| {
            b2.publish(
                kinds::FILE_CONFLICT,
                Some(second),
                json!({"path": path.display().to_string(), "agents": [first, second]}),
            );
        });
        Ok(Self(Arc::new(Inner {
            opts,
            agents: Mutex::new(BTreeMap::new()),
            approvals: Mutex::new(BTreeMap::new()),
            questions: Mutex::new(BTreeMap::new()),
            bus,
            ledger,
            tickets,
            file_guard,
            clients: AtomicUsize::new(0),
            started: chrono::Local::now(),
            last_activity: Mutex::new(Instant::now()),
            shutdown: CancellationToken::new(),
            settled: tokio::sync::broadcast::channel(256).0,
            ticket_runs: Mutex::default(),
            command_locks: Mutex::default(),
            work: tokio::sync::Notify::new(),
            work_due: Default::default(),
            launching: AtomicUsize::new(0),
        })))
    }

    pub fn inner(&self) -> &Arc<Inner> {
        &self.0
    }

    pub fn touch(&self) {
        *self.0.last_activity.lock().unwrap() = Instant::now();
    }

    // ------------------------------------------------------------ queries

    pub fn status(&self) -> DaemonStatus {
        let agents = self.0.agents.lock().unwrap();
        DaemonStatus {
            version: env!("CARGO_PKG_VERSION").into(),
            protocol: pigeon_protocol::PROTOCOL_VERSION,
            pid: std::process::id(),
            started: self
                .0
                .started
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            endpoint: self.0.opts.endpoint.display().to_string(),
            agents: agents.len(),
            running: agents
                .values()
                .filter(|a| a.info.status == AgentStatus::Running)
                .count(),
            waiting: agents
                .values()
                .filter(|a| a.info.status == AgentStatus::Waiting)
                .count(),
            clients: self.0.clients.load(Ordering::SeqCst),
            spend_today: self.0.ledger.spend_today(),
            last_seq: self.0.bus.last_seq(),
        }
    }

    /// Agents in the order they were created.
    pub fn list_agents(&self) -> Vec<AgentInfo> {
        let mut v: Vec<AgentInfo> = self
            .0
            .agents
            .lock()
            .unwrap()
            .values()
            .map(|a| a.info.clone())
            .collect();
        v.sort_by(|a, b| a.created.cmp(&b.created).then(a.id.cmp(&b.id)));
        v
    }

    pub fn agent_info(&self, id: &str) -> Result<AgentInfo> {
        self.0
            .agents
            .lock()
            .unwrap()
            .get(id)
            .map(|a| a.info.clone())
            .ok_or_else(|| anyhow!("no agent with id {id}"))
    }

    /// Waiting approvals, oldest first.
    pub fn list_approvals(&self) -> Vec<ApprovalInfo> {
        let mut v: Vec<ApprovalInfo> = self
            .0
            .approvals
            .lock()
            .unwrap()
            .values()
            .map(|p| p.info.clone())
            .collect();
        v.sort_by(|a, b| a.created.cmp(&b.created).then(a.id.cmp(&b.id)));
        v
    }

    pub fn list_questions(&self) -> Vec<pigeon_protocol::QuestionInfo> {
        let mut v: Vec<_> = self
            .0
            .questions
            .lock()
            .unwrap()
            .values()
            .map(|p| p.info.clone())
            .collect();
        v.sort_by(|a, b| a.created.cmp(&b.created).then(a.id.cmp(&b.id)));
        v
    }

    pub fn answer_question(
        &self,
        question_id: &str,
        reply: pigeon_core::QuestionReply,
    ) -> Result<()> {
        let pending = self
            .0
            .questions
            .lock()
            .unwrap()
            .remove(question_id)
            .ok_or_else(|| anyhow!("no pending question {question_id} (already answered?)"))?;
        if let pigeon_core::QuestionReply::Chosen { labels } = &reply {
            let known: Vec<&str> = pending
                .info
                .question
                .options
                .iter()
                .map(|o| o.label.as_str())
                .collect();
            if let Some(bad) = labels.iter().find(|l| !known.contains(&l.as_str())) {
                // Put it back so it can be answered properly.
                let id = question_id.to_string();
                let bad = bad.clone();
                self.0.questions.lock().unwrap().insert(id, pending);
                bail!("{bad} is not one of the options");
            }
        }
        let display = reply.display();
        let _ = pending.reply.send(reply);
        self.resume_status(&pending.info.agent_id);
        self.0.bus.publish(
            kinds::QUESTION_RESOLVED,
            Some(&pending.info.agent_id),
            json!({"id": question_id, "answer": display}),
        );
        self.touch();
        Ok(())
    }

    pub fn ledger_summary(&self) -> LedgerSummary {
        let mut s = self.0.ledger.summary();
        s.tokens_today = pigeon_config::usage::report(
            &pigeon_config::usage::usage_dir(&self.0.opts.dirs),
            1,
            "day",
        )
        .iter()
        .map(|r| r.tokens)
        .sum();
        s
    }

    pub fn usage_report(&self, days: u32, by: &str) -> Vec<pigeon_config::usage::Row> {
        pigeon_config::usage::report(
            &pigeon_config::usage::usage_dir(&self.0.opts.dirs),
            days,
            by,
        )
    }

    pub fn is_idle(&self) -> bool {
        let busy = self
            .0
            .agents
            .lock()
            .unwrap()
            .values()
            // A running command would be stopped, and its end missed.
            .any(|a| a.busy || a.info.status.is_active() || a.processes.running() > 0);
        let pending = !self.0.approvals.lock().unwrap().is_empty()
            || !self.0.questions.lock().unwrap().is_empty();
        !busy && !pending && !self.has_ticket_work() && self.0.clients.load(Ordering::SeqCst) == 0
    }

    pub fn idle_for(&self) -> std::time::Duration {
        self.0.last_activity.lock().unwrap().elapsed()
    }

    pub fn history(&self, id: &str) -> Result<Vec<pigeon_core::Message>> {
        let path = self
            .0
            .agents
            .lock()
            .unwrap()
            .get(id)
            .map(|a| a.session_path.clone())
            .ok_or_else(|| anyhow!("no agent with id {id}"))?;
        Ok(session::load_messages(&path)?.0)
    }

    // ------------------------------------------------------------ projects

    fn project_path(project: &str) -> Result<PathBuf> {
        let p = PathBuf::from(project);
        let p = if p.is_absolute() {
            p
        } else {
            std::env::current_dir()?.join(p)
        };
        let p = p
            .canonicalize()
            .with_context(|| format!("project folder {} not found", p.display()))?;
        if !p.is_dir() {
            bail!("{} is not a folder", p.display());
        }
        Ok(p)
    }

    fn runtime_for(&self, project: &Path) -> Result<Arc<Runtime>> {
        let loaded = pigeon_config::load(&self.0.opts.dirs, project)?;
        Ok(Arc::new(Runtime::new(
            loaded.config,
            self.0.opts.dirs.clone(),
        )))
    }

    fn summarize(s: session::SessionInfo) -> SessionSummary {
        SessionSummary {
            id: s.id,
            project: s.cwd,
            path: s.path.display().to_string(),
            title: s.title,
            turns: s.turns,
            model: s.model,
            modified: chrono::DateTime::<chrono::Local>::from(s.modified)
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        }
    }

    /// Sessions for one project, or the newest across all projects.
    pub fn sessions(&self, project: Option<&str>) -> Result<Vec<SessionSummary>> {
        if let Some(project) = project {
            let p = Self::project_path(project)?;
            return Ok(session::list_sessions(&self.0.opts.dirs.sessions_for(&p))
                .into_iter()
                .map(Self::summarize)
                .collect());
        }
        let mut all = Vec::new();
        if let Ok(rd) = std::fs::read_dir(self.0.opts.dirs.data.join("sessions")) {
            for d in rd.flatten() {
                all.extend(session::list_sessions(&d.path()));
            }
        }
        all.sort_by_key(|s| std::cmp::Reverse(s.modified));
        Ok(all.into_iter().take(300).map(Self::summarize).collect())
    }

    /// Projects known from saved sessions and live agents.
    pub fn projects(&self) -> Vec<pigeon_protocol::ProjectSummary> {
        use std::collections::BTreeMap as Map;
        let mut map: Map<String, pigeon_protocol::ProjectSummary> = Map::new();
        let entry = |path: &str| -> pigeon_protocol::ProjectSummary {
            let p = Path::new(path);
            let branch = std::fs::read_to_string(p.join(".git/HEAD"))
                .ok()
                .and_then(|h| h.trim().strip_prefix("ref: refs/heads/").map(String::from));
            let instruction_files = ["PIGEON.md", "AGENTS.md", "CLAUDE.md"]
                .iter()
                .filter(|f| p.join(f).is_file())
                .map(|f| f.to_string())
                .collect();
            pigeon_protocol::ProjectSummary {
                path: path.to_string(),
                name: p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string()),
                sessions: 0,
                last_active: None,
                agents: 0,
                running: 0,
                waiting: 0,
                branch,
                instruction_files,
            }
        };
        if let Ok(rd) = std::fs::read_dir(self.0.opts.dirs.data.join("sessions")) {
            for d in rd.flatten() {
                let list = session::list_sessions(&d.path());
                let Some(first) = list.first() else { continue };
                if first.cwd.is_empty() || !Path::new(&first.cwd).is_dir() {
                    continue;
                }
                let e = map
                    .entry(first.cwd.clone())
                    .or_insert_with(|| entry(&first.cwd));
                e.sessions += list.len();
                let newest = chrono::DateTime::<chrono::Local>::from(first.modified)
                    .to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
                if e.last_active.as_ref().is_none_or(|l| *l < newest) {
                    e.last_active = Some(newest);
                }
            }
        }
        for a in self.0.agents.lock().unwrap().values() {
            let e = map
                .entry(a.info.project.clone())
                .or_insert_with(|| entry(&a.info.project));
            e.agents += 1;
            match a.info.status {
                AgentStatus::Running => e.running += 1,
                AgentStatus::Waiting => e.waiting += 1,
                _ => {}
            }
        }
        let mut v: Vec<_> = map.into_values().collect();
        v.sort_by(|a, b| {
            (b.running + b.waiting, &b.last_active).cmp(&(a.running + a.waiting, &a.last_active))
        });
        v
    }

    pub async fn providers(&self, project: Option<&str>) -> Result<Vec<ProviderSummary>> {
        let p = match project {
            Some(p) => Self::project_path(p)?,
            None => std::env::current_dir()?,
        };
        let rt = self.runtime_for(&p)?;
        Ok(rt
            .catalog()
            .await
            .into_iter()
            .map(|e| ProviderSummary {
                name: e.name,
                label: e.label,
                key: e.key,
                needs_key: e.needs_key,
                base_url: e.base_url,
                models: e
                    .models
                    .as_ref()
                    .map(|m| m.iter().map(|x| x.id.clone()).collect())
                    .unwrap_or_default(),
                error: e.models.err(),
            })
            .collect())
    }

    // ------------------------------------------------------------ settings

    pub fn set_key(&self, provider: &str, key: &str) -> Result<()> {
        let key = key.trim();
        if key.is_empty() {
            bail!("the key is empty");
        }
        pigeon_config::keys::keychain_set(provider, key)
    }

    pub fn remove_key(&self, provider: &str) -> Result<bool> {
        pigeon_config::keys::keychain_delete(provider)
    }

    pub fn settings(&self) -> Result<pigeon_protocol::GlobalSettings> {
        let dirs = &self.0.opts.dirs;
        let file = dirs.config_file();
        let cfg = if file.exists() {
            pigeon_config::read_file(&file)?
        } else {
            Default::default()
        };
        Ok(pigeon_protocol::GlobalSettings {
            model: cfg.model,
            mode: cfg.mode,
            theme: cfg.theme,
            searxng_url: cfg.web_search.searxng_url,
            idle_minutes: cfg.daemon.idle_minutes,
            config_file: file.display().to_string(),
            data_dir: dirs.data.display().to_string(),
            logs_dir: dirs.logs().display().to_string(),
        })
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let v = value.trim();
        let (path, val): (&str, Option<toml_edit::Value>) = match key {
            "model" => {
                if !v.is_empty() {
                    let cfg =
                        pigeon_config::load(&self.0.opts.dirs, &std::env::current_dir()?)?.config;
                    pigeon_config::resolve_model(&cfg, v)?;
                }
                ("model", (!v.is_empty()).then(|| v.into()))
            }
            "mode" => {
                if !v.is_empty() {
                    v.parse::<Mode>().map_err(|e| anyhow!(e))?;
                }
                ("mode", (!v.is_empty()).then(|| v.into()))
            }
            "theme" => ("theme", (!v.is_empty()).then(|| v.into())),
            "searxng_url" => ("web_search.searxng_url", (!v.is_empty()).then(|| v.into())),
            "idle_minutes" => {
                let n: Option<i64> = if v.is_empty() {
                    None
                } else {
                    Some(
                        v.parse()
                            .map_err(|_| anyhow!("idle_minutes must be a whole number"))?,
                    )
                };
                ("daemon.idle_minutes", n.map(Into::into))
            }
            other => bail!("unknown setting {other}"),
        };
        rules::set_setting(&self.0.opts.dirs.config_file(), path, val)
    }

    // ------------------------------------------------------------ background commands

    fn process(&self, agent_id: &str, process_id: &str) -> Result<Arc<pigeon_core::process::Proc>> {
        let agents = self.0.agents.lock().unwrap();
        let slot = agents
            .get(agent_id)
            .ok_or_else(|| anyhow!("no agent with id {agent_id}"))?;
        slot.processes
            .get(process_id)
            .ok_or_else(|| anyhow!("no process {process_id}"))
    }

    /// The end of a background command's output (doesn't count as read for the agent).
    pub fn process_output(&self, agent_id: &str, process_id: &str) -> Result<String> {
        Ok(self.process(agent_id, process_id)?.tail(20_000))
    }

    pub fn process_stop(&self, agent_id: &str, process_id: &str) -> Result<()> {
        self.process(agent_id, process_id)?.stop();
        Ok(())
    }

    /// Move the commands an agent waits for to the background.
    pub fn processes_background(&self, agent_id: &str) -> Result<usize> {
        let agents = self.0.agents.lock().unwrap();
        let slot = agents
            .get(agent_id)
            .ok_or_else(|| anyhow!("no agent with id {agent_id}"))?;
        Ok(slot.processes.detach())
    }

    // ------------------------------------------------------------ MCP servers

    fn mcp_cwd(project: Option<&str>) -> Result<PathBuf> {
        match project {
            Some(p) => Self::project_path(p),
            None => Ok(std::env::current_dir()?),
        }
    }

    pub fn mcp_list(&self, project: Option<&str>) -> Result<Vec<pigeon_protocol::McpServerInfo>> {
        use pigeon_mcp::Transport;
        let cwd = Self::mcp_cwd(project)?;
        Ok(pigeon_mcp::config::discover(&self.0.opts.dirs, &cwd)
            .into_iter()
            .map(|s| {
                let (kind, entry) = match &s.transport {
                    Transport::Stdio {
                        command,
                        args,
                        env,
                        cwd,
                    } => (
                        "stdio",
                        pigeon_protocol::McpEntry {
                            command: Some(command.clone()),
                            args: args.clone(),
                            env: env.clone(),
                            cwd: cwd.clone(),
                            timeout: Some(s.timeout),
                            ..Default::default()
                        },
                    ),
                    Transport::Http {
                        url,
                        headers,
                        oauth,
                    } => (
                        "http",
                        pigeon_protocol::McpEntry {
                            url: Some(url.clone()),
                            headers: headers.clone(),
                            oauth: *oauth,
                            timeout: Some(s.timeout),
                            ..Default::default()
                        },
                    ),
                    Transport::Sse { url } => (
                        "sse",
                        pigeon_protocol::McpEntry {
                            url: Some(url.clone()),
                            ..Default::default()
                        },
                    ),
                };
                pigeon_protocol::McpServerInfo {
                    signed_in: kind == "http" && pigeon_mcp::auth::has_token(&s.name),
                    name: s.name,
                    source: s.source.label().into(),
                    editable: s.source.editable(),
                    enabled: s.enabled,
                    kind: kind.into(),
                    entry,
                }
            })
            .collect())
    }

    pub async fn mcp_test(
        &self,
        project: Option<&str>,
        name: &str,
    ) -> Result<pigeon_protocol::McpTestReport> {
        let cwd = Self::mcp_cwd(project)?;
        let r = pigeon_mcp::test_server(&self.0.opts.dirs, &cwd, name).await?;
        let st = mcp_state(&pigeon_mcp::ServerStatus {
            name: r.name.clone(),
            status: r.status.clone(),
            source: pigeon_mcp::ServerSource::PigeonGlobal,
        });
        Ok(pigeon_protocol::McpTestReport {
            name: r.name,
            state: st.state,
            detail: st.detail,
            tools: r.tools,
            prompts: r.prompts,
            resources: r.resources,
            log: r.log,
        })
    }

    fn mcp_file(&self, project: Option<&str>) -> Result<PathBuf> {
        Ok(match project {
            Some(p) => Self::project_path(p)?.join(".pigeon/config.toml"),
            None => self.0.opts.dirs.config_file(),
        })
    }

    /// Add or replace one of Pigeon's own servers.
    pub fn mcp_set(&self, req: pigeon_protocol::McpSet) -> Result<()> {
        let e = req.entry;
        let entry = pigeon_config::McpServerEntry {
            command: e.command.filter(|c| !c.trim().is_empty()),
            args: e.args,
            env: e.env,
            cwd: e.cwd.filter(|c| !c.trim().is_empty()),
            url: e.url.filter(|u| !u.trim().is_empty()),
            headers: e.headers,
            oauth: e.oauth.then_some(true),
            timeout: e.timeout,
        };
        let file = self.mcp_file(req.project.as_deref())?;
        self.mcp_edit(req.project.as_deref(), || {
            pigeon_mcp::edit::set_server(&file, &req.name, &entry)
        })
    }

    /// The user's own edits to a project's settings don't end its trust.
    fn mcp_edit<T>(&self, project: Option<&str>, f: impl FnOnce() -> Result<T>) -> Result<T> {
        match project {
            Some(p) => pigeon_config::trust::keeping(&self.0.opts.dirs, &Self::project_path(p)?, f),
            None => f(),
        }
    }

    /// Trust a project's own settings as the user saw them. Sessions started
    /// from now on use them.
    pub fn trust_project(&self, project: &str, seen: &str) -> Result<()> {
        let path = Self::project_path(project)?;
        pigeon_config::trust::trust(&self.0.opts.dirs, &path, seen)?;
        let mut changed = Vec::new();
        for (id, slot) in self.0.agents.lock().unwrap().iter_mut() {
            if slot.project == path && !slot.info.untrusted.is_empty() {
                slot.info.untrusted.clear();
                changed.push((id.clone(), slot.info.clone()));
            }
        }
        for (id, info) in changed {
            self.0.bus.publish(
                kinds::AGENT_UPDATED,
                Some(&id),
                serde_json::to_value(&info)?,
            );
        }
        Ok(())
    }

    pub fn mcp_remove(&self, project: Option<&str>, name: &str) -> Result<bool> {
        let file = self.mcp_file(project)?;
        self.mcp_edit(project, || pigeon_mcp::edit::remove_server(&file, name))
    }

    pub fn mcp_set_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        pigeon_mcp::edit::set_enabled(&self.0.opts.dirs.config_file(), name, enabled)
    }

    /// Start an OAuth sign-in; returns the URL to open. `mcp.login_done` follows.
    pub async fn mcp_login(&self, project: Option<&str>, name: &str) -> Result<String> {
        let cwd = Self::mcp_cwd(project)?;
        let s = pigeon_mcp::config::discover(&self.0.opts.dirs, &cwd)
            .into_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| anyhow!("no MCP server named {name}"))?;
        let pigeon_mcp::Transport::Http { url, .. } = &s.transport else {
            bail!("{name} is a local server; it doesn't need a sign-in");
        };
        let login = pigeon_mcp::auth::login(
            name,
            &pigeon_mcp::config::expand(url),
            std::time::Duration::from_secs(300),
        )
        .await?;
        let bus = Arc::downgrade(&self.0);
        let n = name.to_string();
        let finish = login.finish;
        tokio::spawn(async move {
            let r = finish.await.map_err(anyhow::Error::from).and_then(|r| r);
            if let Some(inner) = bus.upgrade() {
                inner.bus.publish(
                    kinds::MCP_LOGIN_DONE,
                    None,
                    json!({"name": n, "ok": r.is_ok(), "error": r.err().map(|e| format!("{e:#}"))}),
                );
            }
        });
        Ok(login.url)
    }

    pub fn mcp_presets(&self) -> Vec<pigeon_protocol::McpPreset> {
        pigeon_mcp::edit::presets(false)
            .into_iter()
            .map(|p| pigeon_protocol::McpPreset {
                id: p.id,
                name: p.name,
                description: p.description,
                entry: pigeon_protocol::McpEntry {
                    command: p.entry.command,
                    args: p.entry.args,
                    ..Default::default()
                },
            })
            .collect()
    }

    // ------------------------------------------------------------ skills and sub-agents

    /// Skills for a project folder (global ones are always included).
    pub fn skills(&self, project: Option<&str>) -> Result<Vec<pigeon_core::skills::SkillEntry>> {
        let p = match project {
            Some(p) => Self::project_path(p)?,
            None => std::env::current_dir()?,
        };
        let cfg = self.runtime_for(&p)?.cfg.clone();
        Ok(pigeon_config::skills::discover(
            &self.0.opts.dirs,
            &p,
            &cfg.skills.disabled,
        ))
    }

    pub fn set_skill_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        // Config is read fresh for each new agent, so this applies to the next one.
        pigeon_config::skills::set_enabled(&self.0.opts.dirs, name, enabled)
    }

    pub fn subagents(
        &self,
        project: Option<&str>,
    ) -> Result<Vec<pigeon_core::skills::SubAgentDef>> {
        let p = match project {
            Some(p) => Self::project_path(p)?,
            None => std::env::current_dir()?,
        };
        let cfg = self.runtime_for(&p)?.cfg.clone();
        Ok(pigeon_config::subagents::discover(
            &self.0.opts.dirs,
            &p,
            &cfg.subagents.models,
        ))
    }

    // ------------------------------------------------------------ rules

    fn rules_file(&self, project: Option<&str>) -> Result<PathBuf> {
        Ok(match project {
            Some(p) => pigeon_config::trust::rules_file(&self.0.opts.dirs, &Self::project_path(p)?),
            None => self.0.opts.dirs.config_file(),
        })
    }

    pub fn rules(&self, project: Option<&str>) -> Result<Vec<RuleInfo>> {
        let mut out = Vec::new();
        let mut push = |file: PathBuf, scope: &str| -> Result<()> {
            if !file.exists() {
                return Ok(());
            }
            let cfg = pigeon_config::read_file(&file)?;
            for (effect, list) in [
                ("allow", &cfg.permissions.allow),
                ("deny", &cfg.permissions.deny),
            ] {
                for r in list {
                    out.push(RuleInfo {
                        effect: effect.into(),
                        rule: r.clone(),
                        scope: scope.into(),
                        file: file.display().to_string(),
                        project: project.unwrap_or_default().to_string(),
                        hits: self.0.ledger.rule_hits(r),
                    });
                }
            }
            Ok(())
        };
        push(self.0.opts.dirs.config_file(), "global")?;
        if let Some(p) = project {
            let path = Self::project_path(p)?;
            push(self.rules_file(project)?, "project")?;
            // Its own rules, as far as they count.
            let own = path.join(".pigeon").join("config.toml");
            if pigeon_config::trust::is_trusted(&self.0.opts.dirs, &path) {
                push(own, "project")?;
            }
        }
        Ok(out)
    }

    pub fn change_rule(
        &self,
        project: Option<&str>,
        effect: &str,
        rule: &str,
        add: bool,
    ) -> Result<bool> {
        rules::check_rule(rule)?;
        let eff = match effect {
            "allow" => rules::Effect::Allow,
            "deny" => rules::Effect::Deny,
            _ => bail!("effect must be allow or deny"),
        };
        let file = self.rules_file(project)?;
        let changed = if add {
            rules::add_rule(&file, eff, rule)?
        } else {
            let mut removed = rules::remove_rule(&file, eff, rule)?;
            // It may be one of the project's own.
            if let Some(p) = project {
                let path = Self::project_path(p)?;
                let own = path.join(".pigeon").join("config.toml");
                if own.exists() {
                    removed |= pigeon_config::trust::keeping(&self.0.opts.dirs, &path, || {
                        rules::remove_rule(&own, eff, rule)
                    })?;
                }
            }
            removed
        };
        // Apply to running agents in scope.
        let scope = project.map(Self::project_path).transpose()?;
        let parsed = pigeon_core::Rule::parse(rule);
        for slot in self.0.agents.lock().unwrap().values() {
            if scope.as_ref().is_some_and(|p| *p != slot.project) {
                continue;
            }
            let mut p = slot.perms.lock().unwrap();
            let list = if eff == rules::Effect::Allow {
                &mut p.allow
            } else {
                &mut p.deny
            };
            list.retain(|r| *r != parsed);
            if add {
                list.push(parsed.clone());
            }
        }
        Ok(changed)
    }

    // ------------------------------------------------------------ agents

    pub async fn create_agent(&self, req: pigeon_protocol::CreateAgent) -> Result<AgentInfo> {
        self.spawn_agent(req, None, SpawnOptions::default()).await
    }

    /// Continue a saved session as a live agent.
    pub async fn resume_agent(&self, req: pigeon_protocol::ResumeAgent) -> Result<AgentInfo> {
        let path = PathBuf::from(&req.session_path);
        if !path.is_file() {
            bail!("no session file at {}", path.display());
        }
        if self
            .0
            .agents
            .lock()
            .unwrap()
            .values()
            .any(|a| a.session_path == path)
        {
            bail!("that session is already open as an agent");
        }
        let records = session::read_records(&path)?;
        let (cwd, title) = {
            let mut cwd = None;
            let mut title = None;
            for r in &records {
                match r {
                    session::Record::Meta { cwd: c, .. } => cwd = Some(c.clone()),
                    session::Record::Message { message }
                        if title.is_none() && message.role == pigeon_core::Role::User =>
                    {
                        let t = message.text();
                        if !t.trim().is_empty() {
                            title = Some(title_from(&t));
                        }
                    }
                    _ => {}
                }
            }
            (
                cwd.ok_or_else(|| anyhow!("the session has no project folder recorded"))?,
                title,
            )
        };
        let (_, session_model) = session::load_messages(&path)?;
        let ticket = self.0.tickets.of_session(&path.display().to_string())?;
        let create = pigeon_protocol::CreateAgent {
            project: cwd,
            prompt: req.prompt,
            model: req.model.or(session_model.filter(|m| m != "none")),
            // A ticket's session goes on with the mode it was given.
            mode: ticket.as_ref().map(|(_, mode, _)| mode.clone()),
            title,
        };
        let opts = SpawnOptions {
            ticket: ticket.map(|(t, _, _)| t),
        };
        self.spawn_agent(create, Some(path), opts).await
    }

    async fn spawn_agent(
        &self,
        req: pigeon_protocol::CreateAgent,
        resume: Option<PathBuf>,
        opts: SpawnOptions,
    ) -> Result<AgentInfo> {
        let project = Self::project_path(&req.project)?;
        // What the trust question is about, read before the settings are used.
        let fingerprint = pigeon_config::trust::fingerprint(&project);
        let untrusted = if pigeon_config::trust::is_trusted(&self.0.opts.dirs, &project) {
            Vec::new()
        } else {
            pigeon_config::trust::wants(&project)
        };
        let runtime = self.runtime_for(&project)?;
        let cfg = runtime.cfg.clone();
        let model_name = match req.model.clone().or(cfg.model.clone()) {
            Some(m) => m,
            None => pigeon_config::default_model(&cfg, &runtime.http)
                .await
                .ok_or_else(|| anyhow!("no model configured; pass a model such as dashscope:qwen-plus or ollama:<model>"))?,
        };
        let (provider, model, label, effort) = match &self.0.opts.provider_factory {
            Some(f) => (f(&model_name), model_name.clone(), model_name.clone(), None),
            None => {
                let (p, c) = runtime.provider(&model_name)?;
                (p, c.model, c.label, c.effort)
            }
        };
        // Test providers (provider_factory) are treated as seeing images.
        let vision = self.0.opts.provider_factory.is_some() || runtime.vision(&label).await;
        let mode: Mode = req
            .mode
            .clone()
            .or(cfg.mode.clone())
            .map(|m| m.parse())
            .transpose()
            .map_err(|e: String| anyhow!(e))?
            .unwrap_or_default();
        let effort = effort.and_then(|e| e.parse::<Effort>().ok());

        let id = short_id();
        let executor = Arc::new(pigeon_tools::HostExecutor::new());
        let mut ctx = ToolCtx::new(project.clone(), executor.clone());
        ctx.processes = Arc::new(pigeon_core::process::ProcessTable::new(
            self.0.opts.dirs.state.join("processes").join(&id),
        ));
        let processes = ctx.processes.clone();
        processes.enable_wakes();
        ctx.file_guard = self.0.file_guard.clone();
        ctx.agent_id = id.clone();
        let mut settings = BTreeMap::new();
        if let Some(u) = &cfg.web_search.searxng_url {
            settings.insert("searxng_url".to_string(), u.clone());
        }
        if opts.ticket.is_some() {
            ctx.claims = Some(scheduler::file_claims(self, &id, &project));
            ctx.command_lock = Some(
                self.0
                    .command_locks
                    .lock()
                    .unwrap()
                    .entry(project.clone())
                    .or_default()
                    .clone(),
            );
            settings.insert(pigeon_core::tool::UNATTENDED.into(), "1".into());
        }
        ctx.settings = Arc::new(settings);
        let images = Arc::new(pigeon_config::image_store(&cfg, &self.0.opts.dirs));
        ctx.images = images.clone();
        let mut env = EnvInfo::detect(&project);
        env.shell = executor.shell_name().to_string();
        let files = pigeon_config::instruction_files(&self.0.opts.dirs, &project);
        let skills =
            pigeon_config::skills::discover(&self.0.opts.dirs, &project, &cfg.skills.disabled);
        let mut system_prompt = build_system_prompt(&env, &files, &skills);
        let mut tools = pigeon_tools::default_tools(pigeon_tools::http_client());
        pigeon_tools::add_skills(&mut tools, &mut ctx, skills);
        let (mem_project, mem_global) = pigeon_config::memory_stores(&self.0.opts.dirs, &project);
        system_prompt.push_str(&pigeon_tools::memory::add_memory(
            &mut tools,
            &mut ctx,
            mem_project,
            mem_global,
        ));
        if let Some(hub) = pigeon_lsp::LspHub::from_config(&cfg, &project) {
            pigeon_lsp::attach(&mut tools, &mut ctx, hub);
        }
        let debug = pigeon_dap::DebugSlot::new(pigeon_dap::adapters_dir(&self.0.opts.dirs.data));
        pigeon_dap::attach(&mut tools, &mut ctx, debug.clone());
        if let Some((after, settle)) = pigeon_config::computer_options(&cfg) {
            pigeon_computer::attach(
                &mut tools,
                pigeon_computer::Options {
                    screenshot_after_action: after,
                    settle: std::time::Duration::from_millis(settle),
                },
            );
        }
        pigeon_tools::add_subagents(
            &mut tools,
            pigeon_config::subagents::discover(&self.0.opts.dirs, &project, &cfg.subagents.models),
        );
        if let Some(t) = opts.ticket {
            let t = self.0.tickets.get(t)?;
            let tree = self.0.tickets.tree(t.root)?;
            system_prompt.push_str(&scheduler::instructions(&t, &tree));
            tools.register(scheduler::ticket_tool(self, &id));
        }
        let perms = Arc::new(Mutex::new({
            let mut p = PermissionState::new(mode, &cfg.permissions.allow, &cfg.permissions.deny);
            p.desktop = pigeon_config::desktop_policy(&cfg);
            p
        }));
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let config = AgentConfig {
            model,
            model_label: label.clone(),
            system_prompt,
            max_tokens: cfg.max_tokens.unwrap_or(32_000),
            effort,
            max_turns: cfg.max_turns.unwrap_or(50),
            output_limit: cfg.output_limit.unwrap_or(30_000),
            step: false,
            interactive: true,
            vision,
            keep_images: cfg.images.keep_recent.unwrap_or(5),
            subagent: false,
            budget: cfg.budget.budget(),
            context_window: if self.0.opts.provider_factory.is_some() {
                128_000
            } else {
                runtime.context_window(&label).await
            },
            context_window_guessed: self.0.opts.provider_factory.is_none()
                && pigeon_config::pricing::window_guessed(&label),
            compaction: {
                let (auto, threshold, keep_recent_turns) = pigeon_config::compaction(&cfg);
                pigeon_core::compact::CompactSettings {
                    auto,
                    threshold,
                    keep_recent_turns,
                }
            },
        };
        let mut agent = Agent::new(provider, tools, perms.clone(), ctx, config, tx);
        let writer = match &resume {
            Some(path) => {
                agent.messages = session::load_messages(path)?.0;
                SessionWriter::open(path)?
            }
            None => {
                SessionWriter::create(&self.0.opts.dirs.sessions_for(&project), &project, &label)?
            }
        };
        let session_id = writer.id.clone();
        let session_path = writer.path.clone();
        agent.set_session(writer);
        agent.usage_sink = Some(Arc::new(pigeon_config::usage::FileUsage::new(
            &self.0.opts.dirs,
            &project,
        )));
        // The user's hooks; a project's own hooks wait until trusted.
        let hookset = pigeon_hooks::HookSet::load(
            &self.0.opts.dirs,
            &project,
            cfg.hooks.import_claude.unwrap_or(false),
        );
        let hook_notes: Vec<String> = hookset
            .problems
            .iter()
            .cloned()
            .chain((!hookset.untrusted.is_empty()).then(|| {
                format!(
                    "This project has {} hook(s) that aren't trusted yet, so they don't run. Check them with `pigeon hooks list`, then run `pigeon hooks trust` here.",
                    hookset.untrusted.len()
                )
            }))
            .collect();
        if !hookset.is_empty() {
            agent.hooks = Some(Arc::new(hookset));
        }
        for n in hook_notes {
            let _ = agent
                .event_sender()
                .send(pigeon_core::AgentEvent::Warning(n));
        }
        agent
            .session_start(if resume.is_some() {
                "resume"
            } else {
                "startup"
            })
            .await;
        agent.permission_handler = Some(Arc::new(Approvals {
            agent_id: id.clone(),
            inner: Arc::downgrade(&self.0),
        }));
        let mcp = pigeon_mcp::start_for(&self.0.opts.dirs, &project, &cfg, &label);
        if let Some(h) = &mcp {
            pigeon_mcp::attach(&mut agent, h);
            // Keep AgentInfo.mcp current and tell clients.
            let weak = Arc::downgrade(&self.0);
            let aid = id.clone();
            h.set_status_listener(move |st| {
                let Some(inner) = weak.upgrade() else { return };
                let info = {
                    let mut agents = inner.agents.lock().unwrap();
                    let Some(slot) = agents.get_mut(&aid) else {
                        return;
                    };
                    let new = mcp_state(&st);
                    match slot.info.mcp.iter_mut().find(|m| m.name == new.name) {
                        Some(m) => *m = new,
                        None => slot.info.mcp.push(new),
                    }
                    slot.info.clone()
                };
                inner.bus.publish(
                    kinds::AGENT_UPDATED,
                    Some(&aid),
                    serde_json::to_value(&info).unwrap_or(Value::Null),
                );
            });
        }
        agent.model_resolver = Some(match &self.0.opts.provider_factory {
            Some(f) => {
                let f = f.clone();
                Arc::new(move |m: &str| Ok((f(m), m.to_string(), m.to_string())))
            }
            None => {
                let rt = runtime.clone();
                Arc::new(move |m: &str| {
                    let (p, c) = rt.provider(m)?;
                    Ok((p, c.model, c.label))
                })
            }
        });
        agent.prompter = Some(Arc::new(Prompter {
            agent_id: id.clone(),
            inner: Arc::downgrade(&self.0),
        }));

        let title = req.title.clone().unwrap_or_else(|| {
            req.prompt
                .as_deref()
                .map(title_from)
                .unwrap_or_else(|| NEW_SESSION.into())
        });
        let info = AgentInfo {
            id: id.clone(),
            title,
            project: project.display().to_string(),
            model: label,
            mode: mode.label().into(),
            status: AgentStatus::Done,
            created: now(),
            updated: now(),
            steps: 0,
            usage: Default::default(),
            cost: None,
            context_tokens: 0,
            session_id,
            queued: 0,
            recent: Vec::new(),
            last_error: None,
            todos: resume
                .as_deref()
                .map(session::load_todos)
                .unwrap_or_default(),
            plan: resume.as_deref().and_then(session::load_plan),
            ticket: opts.ticket.and_then(|t| self.ticket_tag(t)),
            untrusted,
            fingerprint,
            mcp: mcp
                .as_ref()
                .map(|h| h.statuses().iter().map(mcp_state).collect())
                .unwrap_or_default(),
            processes: Vec::new(),
            problems: Vec::new(),
            debug: None,
            computer: None,
        };
        let mut info = info;
        info.cost = pigeon_config::pricing::cost(&info.model, &info.usage);
        self.0.agents.lock().unwrap().insert(
            id.clone(),
            AgentSlot {
                info: info.clone(),
                agent: Arc::new(tokio::sync::Mutex::new(agent)),
                perms,
                project,
                session_path,
                cancel: None,
                queue: VecDeque::new(),
                ticket: opts.ticket,
                busy: false,
                runtime,
                calls: HashMap::new(),
                sub_cost: 0.0,
                mcp,
                processes,
                debug,
                images,
            },
        );
        self.spawn_forwarder(id.clone(), rx);
        self.0.bus.publish(
            kinds::AGENT_CREATED,
            Some(&id),
            serde_json::to_value(&info)?,
        );
        tracing::info!(agent = %id, model = %info.model, project = %info.project, "agent created");
        if let Some(p) = req.prompt.filter(|p| !p.trim().is_empty()) {
            self.send(&id, p)?;
        }
        self.agent_info(&id)
    }

    /// `/skill-name …` becomes the skill's instructions plus the request.
    fn expand_skill(&self, id: &str, text: String) -> String {
        if !text.trim_start().starts_with('/') {
            return text;
        }
        let Some(project) = self
            .0
            .agents
            .lock()
            .unwrap()
            .get(id)
            .map(|s| s.info.project.clone())
        else {
            return text;
        };
        let project = PathBuf::from(project);
        let disabled = self
            .runtime_for(&project)
            .map(|r| r.cfg.skills.disabled.clone())
            .unwrap_or_default();
        let skills = pigeon_config::skills::discover(&self.0.opts.dirs, &project, &disabled);
        pigeon_core::skills::expand_command(&skills, &text).unwrap_or(text)
    }

    /// Queue a message; it starts right away when the agent is idle.
    pub fn send(&self, id: &str, text: String) -> Result<()> {
        self.send_with_images(id, text, Vec::new())
    }

    /// Queue a message with images (paths the daemon can read, or bytes).
    pub fn send_with_images(
        &self,
        id: &str,
        text: String,
        images: Vec<pigeon_protocol::ImageInput>,
    ) -> Result<()> {
        use base64::Engine;
        let text = self.expand_skill(id, text);
        {
            let mut agents = self.0.agents.lock().unwrap();
            let slot = agents
                .get_mut(id)
                .ok_or_else(|| anyhow!("no agent with id {id}"))?;
            if slot.info.title == NEW_SESSION && !text.trim().is_empty() {
                slot.info.title = title_from(&text);
            }
            let mut refs = Vec::new();
            for im in images {
                let r = match (&im.path, &im.data) {
                    (Some(p), _) => slot.images.store_file(std::path::Path::new(p)),
                    (None, Some(d)) => base64::engine::general_purpose::STANDARD
                        .decode(d.as_bytes())
                        .map_err(|e| anyhow!("bad image data: {e}"))
                        .and_then(|b| slot.images.store_bytes(&b)),
                    (None, None) => continue,
                };
                refs.push(r.map_err(|e| anyhow!("can't use an attached image: {e:#}"))?);
            }
            self.queue(
                id,
                slot,
                Queued {
                    text,
                    images: refs,
                    raw: false,
                    only_tool: None,
                },
            );
        }
        self.kick(id);
        Ok(())
    }

    fn queue(&self, id: &str, slot: &mut AgentSlot, q: Queued) {
        self.rejoin_ticket(id, slot);
        slot.queue.push_back(q);
        slot.info.queued = slot.queue.len().saturating_sub(usize::from(!slot.busy));
    }

    /// Pigeon's own message: nothing in it is expanded.
    pub(crate) fn send_raw(&self, id: &str, text: String) -> Result<()> {
        self.send_own(id, text, None)
    }

    /// With `only_tool`, the model can do nothing else in this turn.
    pub(crate) fn send_own(&self, id: &str, text: String, only_tool: Option<String>) -> Result<()> {
        {
            let mut agents = self.0.agents.lock().unwrap();
            let slot = agents
                .get_mut(id)
                .ok_or_else(|| anyhow!("no agent with id {id}"))?;
            self.queue(
                id,
                slot,
                Queued {
                    text,
                    images: Vec::new(),
                    raw: true,
                    only_tool,
                },
            );
        }
        self.kick(id);
        Ok(())
    }

    fn kick(&self, id: &str) {
        let agent = {
            let mut agents = self.0.agents.lock().unwrap();
            let Some(slot) = agents.get_mut(id) else {
                return;
            };
            if slot.busy || (slot.queue.is_empty() && !slot.processes.should_wake()) {
                return;
            }
            slot.busy = true;
            (slot.agent.clone(), slot.mcp.clone())
        };
        let (agent, hub) = agent;
        let d = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            let mut guard = SettleGuard {
                daemon: d.clone(),
                id: id.clone(),
                stop: None,
                broken: true,
            };
            loop {
                let (prompt, cancel) = {
                    let mut agents = d.0.agents.lock().unwrap();
                    let Some(slot) = agents.get_mut(&id) else {
                        // Archived meanwhile.
                        guard.broken = false;
                        return;
                    };
                    match slot.queue.pop_front() {
                        Some(p) => {
                            let c = CancellationToken::new();
                            slot.cancel = Some(c.clone());
                            slot.info.queued = slot.queue.len();
                            (Some(p), c)
                        }
                        // Background commands finished: the agent goes on.
                        None if slot.processes.should_wake() => {
                            let c = CancellationToken::new();
                            slot.cancel = Some(c.clone());
                            (None, c)
                        }
                        None => {
                            slot.busy = false;
                            slot.cancel = None;
                            guard.broken = false;
                            return;
                        }
                    }
                };
                let Some(prompt) = prompt else {
                    guard.stop = Some(agent.lock().await.run_finished_commands(cancel).await);
                    d.touch();
                    continue;
                };
                // Status changes come from the agent's own events (TurnStarted /
                // TurnFinished) in the event relay, so they stay in order with its messages.
                // MCP prompts (`/mcp__server__prompt …`) and `@server:uri` resources.
                let Queued {
                    text: prompt,
                    images,
                    raw,
                    only_tool,
                } = prompt;
                let prompt = match hub.as_ref().filter(|_| !raw) {
                    Some(h) => {
                        let p = match h.expand_prompt(&prompt).await {
                            Some(Ok(text)) => text,
                            Some(Err(e)) => {
                                format!("{prompt}\n\n(The MCP prompt could not be loaded: {e:#})")
                            }
                            None => prompt,
                        };
                        h.expand_mentions(&p).await
                    }
                    None => prompt,
                };
                let stop = {
                    let mut a = agent.lock().await;
                    a.only_tool = only_tool;
                    let stop = a.run_with_images(prompt, images, cancel).await;
                    a.only_tool = None;
                    stop
                };
                guard.stop = Some(stop);
                d.touch();
            }
        });
    }

    fn set_status(&self, id: &str, status: AgentStatus, error: Option<String>) {
        let info = {
            let mut agents = self.0.agents.lock().unwrap();
            let Some(slot) = agents.get_mut(id) else {
                return;
            };
            if slot.info.status == status && error.is_none() {
                return;
            }
            slot.info.status = status;
            if error.is_some() {
                slot.info.last_error = error;
            }
            slot.info.updated = now();
            slot.info.clone()
        };
        self.0.bus.publish(
            kinds::AGENT_UPDATED,
            Some(id),
            serde_json::to_value(&info).unwrap_or(Value::Null),
        );
    }

    /// Sessions as they come to rest.
    pub fn watch_settled(&self) -> tokio::sync::broadcast::Receiver<Settled> {
        self.0.settled.subscribe()
    }

    fn session_settled(&self, s: Settled) {
        tracing::debug!(agent = %s.agent_id, stop = ?s.stop, "session settled");
        self.ticket_settled(&s);
        let _ = self.0.settled.send(s);
    }

    /// Something a session waited for was answered: it runs again, unless it
    /// waits for something else too.
    fn resume_status(&self, id: &str) {
        if !self.waiting(id) {
            self.set_status(id, AgentStatus::Running, None);
        }
    }

    fn waiting(&self, id: &str) -> bool {
        self.0
            .approvals
            .lock()
            .unwrap()
            .values()
            .any(|p| p.info.agent_id == id)
            || self
                .0
                .questions
                .lock()
                .unwrap()
                .values()
                .any(|p| p.info.agent_id == id)
    }

    /// Stop every session and wait a little for them to end.
    pub async fn stop_all(&self) {
        let ids: Vec<String> = self.0.agents.lock().unwrap().keys().cloned().collect();
        for id in &ids {
            let _ = self.stop(id);
        }
        for _ in 0..30 {
            if !self.0.agents.lock().unwrap().values().any(|a| a.busy) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    fn spawn_forwarder(
        &self,
        id: String,
        mut rx: tokio::sync::mpsc::UnboundedReceiver<AgentEvent>,
    ) {
        let d = self.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                d.on_agent_event(&id, &ev);
                d.0.bus.publish(kinds::AGENT, Some(&id), ev.to_json());
            }
        });
    }

    fn on_agent_event(&self, id: &str, ev: &AgentEvent) {
        let mut changed = false;
        let info = {
            let mut agents = self.0.agents.lock().unwrap();
            let Some(slot) = agents.get_mut(id) else {
                return;
            };
            let project = slot.info.project.clone();
            match ev {
                AgentEvent::ToolCallStarted {
                    id: call,
                    name,
                    summary,
                    ..
                } => {
                    slot.calls
                        .insert(call.clone(), (name.clone(), summary.clone()));
                    slot.info.recent.push(RecentStep {
                        tool: name.clone(),
                        summary: summary.clone(),
                        result: None,
                        is_error: false,
                    });
                    if slot.info.recent.len() > 5 {
                        slot.info.recent.remove(0);
                    }
                    changed = true;
                }
                AgentEvent::ToolCallFinished {
                    id: call,
                    name,
                    is_error,
                    summary,
                    ..
                } => {
                    slot.info.steps += 1;
                    let subject = slot
                        .calls
                        .get(call)
                        .map(|c| c.1.clone())
                        .unwrap_or_default();
                    if let Some(step) = slot
                        .info
                        .recent
                        .iter_mut()
                        .rev()
                        .find(|s| s.tool == *name && s.result.is_none())
                    {
                        step.result = summary.clone();
                        step.is_error = *is_error;
                    }
                    self.0.ledger.tool(id, &project, name, &subject, *is_error);
                    changed = true;
                }
                AgentEvent::PermissionDecided { id: call, decision } => {
                    let (tool, subject) = slot.calls.get(call).cloned().unwrap_or_default();
                    self.0
                        .ledger
                        .decision(id, &project, &tool, &subject, decision);
                }
                AgentEvent::Todos(t) => {
                    slot.info.todos = t.clone();
                    changed = true;
                }
                AgentEvent::Plan(p) => {
                    slot.info.plan = Some((**p).clone());
                    changed = true;
                }
                AgentEvent::Diagnostics(d) => {
                    slot.info.problems = d.clone();
                    changed = true;
                }
                AgentEvent::Debug(d) => {
                    slot.info.debug = Some(d.clone());
                    changed = true;
                }
                AgentEvent::Computer(c) => {
                    slot.info.computer = Some(c.clone());
                    changed = true;
                }
                AgentEvent::Compacted { after, .. } => {
                    slot.info.context_tokens = *after;
                    changed = true;
                }
                AgentEvent::Process(p) => {
                    match slot.info.processes.iter_mut().find(|x| x.id == p.id) {
                        Some(x) => *x = p.clone(),
                        None => slot.info.processes.push(p.clone()),
                    }
                    changed = true;
                }
                AgentEvent::Usage(u) => {
                    slot.info.usage.add(u);
                    if u.input > 0 || u.cache_read > 0 {
                        slot.info.context_tokens = u.input + u.cache_read + u.cache_write;
                    }
                    slot.info.cost =
                        pigeon_config::pricing::cost(&slot.info.model, &slot.info.usage)
                            .map(|c| c + slot.sub_cost);
                    let call_cost = pigeon_config::pricing::cost(&slot.info.model, u);
                    self.0
                        .ledger
                        .usage(id, &project, &slot.info.model, u, call_cost);
                    changed = true;
                }
                AgentEvent::Error(e) => {
                    slot.info.last_error = Some(e.clone());
                    changed = true;
                }
                AgentEvent::TurnFinished { stop, .. } => {
                    // Computer use ends with the turn.
                    if slot
                        .info
                        .computer
                        .as_ref()
                        .is_some_and(|c| c.state != "stopped")
                    {
                        slot.info.computer = None;
                    }
                    slot.calls.clear();
                    let status = status_for(stop);
                    if status == AgentStatus::Stopped {
                        slot.queue.clear();
                        slot.info.queued = 0;
                    }
                    slot.info.status = status;
                    changed = true;
                }
                AgentEvent::TurnStarted { turn: 1 } => {
                    // Events are handled after the fact: an approval or question
                    // may already be waiting, and that status must stay.
                    let waiting = self.waiting(id);
                    if !waiting {
                        slot.info.status = AgentStatus::Running;
                        changed = true;
                    }
                }
                AgentEvent::SubAgent {
                    agent,
                    model,
                    event,
                    ..
                } => match event.as_ref() {
                    AgentEvent::ToolCallStarted {
                        id: call,
                        name,
                        summary,
                        ..
                    } => {
                        let tool = format!("{agent} › {name}");
                        slot.calls
                            .insert(call.clone(), (name.clone(), summary.clone()));
                        slot.info.recent.push(RecentStep {
                            tool,
                            summary: summary.clone(),
                            result: None,
                            is_error: false,
                        });
                        if slot.info.recent.len() > 5 {
                            slot.info.recent.remove(0);
                        }
                        changed = true;
                    }
                    AgentEvent::ToolCallFinished {
                        id: call,
                        name,
                        is_error,
                        summary,
                        ..
                    } => {
                        slot.info.steps += 1;
                        let tool = format!("{agent} › {name}");
                        let subject = slot
                            .calls
                            .get(call)
                            .map(|c| c.1.clone())
                            .unwrap_or_default();
                        if let Some(step) = slot
                            .info
                            .recent
                            .iter_mut()
                            .rev()
                            .find(|s| s.tool == tool && s.result.is_none())
                        {
                            step.result = summary.clone();
                            step.is_error = *is_error;
                        }
                        self.0.ledger.tool(id, &project, name, &subject, *is_error);
                        changed = true;
                    }
                    AgentEvent::PermissionDecided { id: call, decision } => {
                        let (tool, subject) = slot.calls.get(call).cloned().unwrap_or_default();
                        self.0
                            .ledger
                            .decision(id, &project, &tool, &subject, decision);
                    }
                    AgentEvent::Usage(u) => {
                        let c = pigeon_config::pricing::cost(model, u);
                        slot.sub_cost += c.unwrap_or(0.0);
                        if let Some(total) = slot.info.cost.as_mut() {
                            *total += c.unwrap_or(0.0);
                        } else if c.is_some() {
                            slot.info.cost = c;
                        }
                        self.0.ledger.usage(id, &project, model, u, c);
                        changed = true;
                    }
                    _ => {}
                },
                _ => {}
            }
            if changed {
                slot.info.updated = now();
            }
            slot.info.clone()
        };
        if changed {
            self.0.bus.publish(
                kinds::AGENT_UPDATED,
                Some(id),
                serde_json::to_value(&info).unwrap_or(Value::Null),
            );
        }
        if matches!(ev, AgentEvent::Process(p) if !p.running) {
            self.kick(id);
        }
    }

    pub fn stop(&self, id: &str) -> Result<()> {
        let mut agents = self.0.agents.lock().unwrap();
        let slot = agents
            .get_mut(id)
            .ok_or_else(|| anyhow!("no agent with id {id}"))?;
        slot.queue.clear();
        slot.info.queued = 0;
        if let Some(c) = &slot.cancel {
            c.cancel();
        }
        slot.processes.stop_all();
        slot.debug.stop_blocking();
        if let Some(d) = slot.info.debug.as_mut()
            && d.state != "exited"
        {
            d.state = "ended".into();
        }
        Ok(())
    }

    fn memory_stores(
        &self,
        project: Option<&str>,
    ) -> Result<(
        pigeon_core::memory::MemoryStore,
        pigeon_core::memory::MemoryStore,
    )> {
        let cwd = match project {
            Some(p) => Self::project_path(p)?,
            None => std::env::current_dir()?,
        };
        Ok(pigeon_config::memory_stores(&self.0.opts.dirs, &cwd))
    }

    pub fn memory_list(&self, project: Option<&str>) -> Result<Value> {
        let (p, g) = self.memory_stores(project)?;
        let mut out = Vec::new();
        for st in [&p, &g] {
            for m in st.list() {
                out.push(json!({"scope": st.scope, "name": m.name, "kind": m.kind, "description": m.description, "body": m.body}));
            }
        }
        Ok(Value::Array(out))
    }

    pub fn memory_add(&self, project: Option<&str>, text: &str, global: bool) -> Result<String> {
        let (p, g) = self.memory_stores(project)?;
        let st = if global { g } else { p };
        let name = pigeon_core::memory::slug(text);
        let desc: String = text.chars().take(120).collect();
        st.save(&name, &desc, if global { "user" } else { "project" }, text)?;
        Ok(name)
    }

    pub fn memory_delete(&self, project: Option<&str>, name: &str, global: bool) -> Result<()> {
        let (p, g) = self.memory_stores(project)?;
        if global {
            g.delete(name)
        } else {
            p.delete(name)
        }
    }

    /// Summarize the agent's older messages now (only while it's idle).
    pub async fn compact(&self, id: &str, instructions: Option<String>) -> Result<()> {
        let agent = {
            let mut agents = self.0.agents.lock().unwrap();
            let slot = agents
                .get_mut(id)
                .ok_or_else(|| anyhow!("no agent with id {id}"))?;
            if slot.busy {
                anyhow::bail!("the agent is working; compact when it's done");
            }
            slot.busy = true;
            slot.agent.clone()
        };
        let r = agent
            .lock()
            .await
            .compact(instructions.as_deref(), false, &CancellationToken::new())
            .await;
        if let Some(slot) = self.0.agents.lock().unwrap().get_mut(id) {
            slot.busy = false;
        }
        self.kick(id);
        r.map(|_| ())
    }

    /// Stop computer use: end the agent's turn (held keys are released by the tool).
    pub fn computer_stop(&self, id: &str) -> Result<()> {
        self.stop(id)?;
        let info = {
            let mut agents = self.0.agents.lock().unwrap();
            let Some(slot) = agents.get_mut(id) else {
                return Ok(());
            };
            if let Some(c) = slot.info.computer.as_mut() {
                c.state = "stopped".into();
            }
            slot.info.updated = now();
            slot.info.clone()
        };
        self.0.bus.publish(
            kinds::AGENT_UPDATED,
            Some(id),
            serde_json::to_value(&info).unwrap_or(Value::Null),
        );
        Ok(())
    }

    /// End the agent's debug session (the user pressed Stop in the Debug panel).
    pub async fn debug_stop(&self, agent_id: &str) -> Result<()> {
        let debug = {
            let agents = self.0.agents.lock().unwrap();
            agents
                .get(agent_id)
                .ok_or_else(|| anyhow!("no agent with id {agent_id}"))?
                .debug
                .clone()
        };
        let info = debug.stop().await;
        let snapshot = {
            let mut agents = self.0.agents.lock().unwrap();
            let Some(slot) = agents.get_mut(agent_id) else {
                return Ok(());
            };
            slot.info.debug = info;
            slot.info.updated = now();
            slot.info.clone()
        };
        self.0.bus.publish(
            kinds::AGENT_UPDATED,
            Some(agent_id),
            serde_json::to_value(&snapshot).unwrap_or(Value::Null),
        );
        Ok(())
    }

    pub fn archive(&self, id: &str) -> Result<()> {
        self.stop(id)?;
        let slot = self.0.agents.lock().unwrap().remove(id);
        if let Some(s) = &slot {
            let agent = s.agent.clone();
            tokio::spawn(async move { agent.lock().await.session_end("other").await });
        }
        // Stop its MCP servers.
        if let Some(h) = slot.and_then(|s| s.mcp) {
            tokio::spawn(async move { h.shutdown().await });
        }
        // Drop its pending approvals.
        let ids: Vec<String> = self
            .0
            .approvals
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p.info.agent_id == id)
            .map(|(k, _)| k.clone())
            .collect();
        for a in ids {
            let _ = self.answer(&a, Answer::Deny, Some("the agent was archived".into()));
        }
        self.0
            .bus
            .publish(kinds::AGENT_REMOVED, Some(id), json!({"id": id}));
        Ok(())
    }

    pub fn set_model(&self, id: &str, model_name: &str) -> Result<AgentInfo> {
        let (runtime, agent) = {
            let agents = self.0.agents.lock().unwrap();
            let slot = agents
                .get(id)
                .ok_or_else(|| anyhow!("no agent with id {id}"))?;
            if slot.busy {
                bail!("the agent is working; stop it or wait before switching models");
            }
            (slot.runtime.clone(), slot.agent.clone())
        };
        let (provider, model, label) = match &self.0.opts.provider_factory {
            Some(f) => (
                f(model_name),
                model_name.to_string(),
                model_name.to_string(),
            ),
            None => {
                let (p, c) = runtime.provider(model_name)?;
                (p, c.model, c.label)
            }
        };
        let mut a = agent
            .try_lock()
            .map_err(|_| anyhow!("the agent is working; try again in a moment"))?;
        a.set_provider(provider, model, label.clone());
        drop(a);
        // Whether the new model reads images (may ask a local server).
        if self.0.opts.provider_factory.is_none() {
            let (agent, rt, l) = (agent.clone(), runtime.clone(), label.clone());
            tokio::spawn(async move {
                let v = rt.vision(&l).await;
                let w = rt.context_window(&l).await;
                let mut a = agent.lock().await;
                a.config.vision = v;
                a.config.context_window = w;
                a.config.context_window_guessed = pigeon_config::pricing::window_guessed(&l);
            });
        }
        let info = {
            let mut agents = self.0.agents.lock().unwrap();
            let slot = agents
                .get_mut(id)
                .ok_or_else(|| anyhow!("agent went away"))?;
            slot.info.model = label;
            slot.info.cost = pigeon_config::pricing::cost(&slot.info.model, &slot.info.usage);
            slot.info.updated = now();
            slot.info.clone()
        };
        self.0
            .bus
            .publish(kinds::AGENT_UPDATED, Some(id), serde_json::to_value(&info)?);
        Ok(info)
    }

    pub fn set_mode(&self, id: &str, mode: &str) -> Result<AgentInfo> {
        let m: Mode = mode.parse().map_err(|e: String| anyhow!(e))?;
        let info = {
            let mut agents = self.0.agents.lock().unwrap();
            let slot = agents
                .get_mut(id)
                .ok_or_else(|| anyhow!("no agent with id {id}"))?;
            slot.perms.lock().unwrap().mode = m;
            slot.info.mode = m.label().into();
            slot.info.updated = now();
            slot.info.clone()
        };
        self.0
            .bus
            .publish(kinds::AGENT_UPDATED, Some(id), serde_json::to_value(&info)?);
        Ok(info)
    }

    // ------------------------------------------------------------ approvals

    pub fn answer(&self, approval_id: &str, answer: Answer, note: Option<String>) -> Result<()> {
        let pending = self
            .0
            .approvals
            .lock()
            .unwrap()
            .remove(approval_id)
            .ok_or_else(|| anyhow!("no pending approval {approval_id} (already answered?)"))?;
        let req = &pending.info.request;
        let mut saved_rule = None;
        let reply = match answer {
            Answer::AllowOnce => PermissionReply::AllowOnce,
            Answer::Deny => PermissionReply::Deny { note: note.clone() },
            Answer::AllowProject | Answer::AllowGlobal => {
                if let Some(rule) =
                    PermissionState::session_rule_for(&req.tool, req.kind, &req.subject)
                {
                    let rule = rule.to_string();
                    let project =
                        (answer == Answer::AllowProject).then_some(pending.info.project.as_str());
                    match self.change_rule(project, "allow", &rule, true) {
                        Ok(_) => saved_rule = Some(rule),
                        Err(e) => tracing::warn!("could not save rule {rule}: {e:#}"),
                    }
                }
                PermissionReply::AllowOnce
            }
        };
        let _ = pending.reply.send(reply);
        self.resume_status(&pending.info.agent_id);
        self.0.bus.publish(
            kinds::APPROVAL_RESOLVED,
            Some(&pending.info.agent_id),
            json!({"id": approval_id, "answer": answer, "note": note, "rule": saved_rule}),
        );
        self.touch();
        Ok(())
    }
}

/// Answers permission questions by storing them until a client answers.
struct Approvals {
    agent_id: String,
    inner: Weak<Inner>,
}

/// Removes an approval if the agent stops waiting (cancelled) before anyone answers.
struct PendingGuard {
    inner: Weak<Inner>,
    id: String,
    agent_id: String,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade()
            && inner.approvals.lock().unwrap().remove(&self.id).is_some()
        {
            inner.bus.publish(
                kinds::APPROVAL_RESOLVED,
                Some(&self.agent_id),
                json!({"id": self.id, "answer": "cancelled"}),
            );
        }
    }
}

#[async_trait]
impl PermissionHandler for Approvals {
    async fn ask(&self, req: ApprovalRequest) -> PermissionReply {
        let Some(inner) = self.inner.upgrade() else {
            return PermissionReply::Deny {
                note: Some("the agent service is shutting down".into()),
            };
        };
        let d = Daemon(inner.clone());
        let (title, project) = match inner.agents.lock().unwrap().get(&self.agent_id) {
            Some(s) => (s.info.title.clone(), s.info.project.clone()),
            None => {
                return PermissionReply::Deny {
                    note: Some("unknown agent".into()),
                };
            }
        };
        let id = short_id();
        let info = ApprovalInfo {
            id: id.clone(),
            agent_id: self.agent_id.clone(),
            agent_title: title,
            project,
            created: now(),
            request: req,
        };
        let (tx, rx) = oneshot::channel();
        inner.approvals.lock().unwrap().insert(
            id.clone(),
            Pending {
                info: info.clone(),
                reply: tx,
            },
        );
        d.set_status(&self.agent_id, AgentStatus::Waiting, None);
        inner.bus.publish(
            kinds::APPROVAL_ADDED,
            Some(&self.agent_id),
            serde_json::to_value(&info).unwrap_or(Value::Null),
        );
        let _guard = PendingGuard {
            inner: self.inner.clone(),
            id,
            agent_id: self.agent_id.clone(),
        };
        drop(inner);
        rx.await.unwrap_or(PermissionReply::Deny { note: None })
    }
}

/// Answers `ask_user` questions by storing them until a client answers.
struct Prompter {
    agent_id: String,
    inner: Weak<Inner>,
}

struct QuestionGuard {
    inner: Weak<Inner>,
    id: String,
    agent_id: String,
}

impl Drop for QuestionGuard {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade()
            && inner.questions.lock().unwrap().remove(&self.id).is_some()
        {
            inner.bus.publish(
                kinds::QUESTION_RESOLVED,
                Some(&self.agent_id),
                json!({"id": self.id, "answer": "cancelled"}),
            );
        }
    }
}

#[async_trait]
impl pigeon_core::UserPrompter for Prompter {
    async fn ask(&self, q: pigeon_core::Question) -> pigeon_core::QuestionReply {
        use pigeon_core::QuestionReply;
        let Some(inner) = self.inner.upgrade() else {
            return QuestionReply::Dismissed;
        };
        let d = Daemon(inner.clone());
        let Some((title, project)) = inner
            .agents
            .lock()
            .unwrap()
            .get(&self.agent_id)
            .map(|s| (s.info.title.clone(), s.info.project.clone()))
        else {
            return QuestionReply::Dismissed;
        };
        let id = short_id();
        let info = pigeon_protocol::QuestionInfo {
            id: id.clone(),
            agent_id: self.agent_id.clone(),
            agent_title: title,
            project,
            created: now(),
            question: q,
        };
        let (tx, rx) = oneshot::channel();
        inner.questions.lock().unwrap().insert(
            id.clone(),
            PendingQuestion {
                info: info.clone(),
                reply: tx,
            },
        );
        d.set_status(&self.agent_id, AgentStatus::Waiting, None);
        inner.bus.publish(
            kinds::QUESTION_ADDED,
            Some(&self.agent_id),
            serde_json::to_value(&info).unwrap_or(Value::Null),
        );
        let _guard = QuestionGuard {
            inner: self.inner.clone(),
            id,
            agent_id: self.agent_id.clone(),
        };
        drop(inner);
        rx.await.unwrap_or(QuestionReply::Dismissed)
    }
}

/// Run the daemon in this process until it is stopped or goes idle.
/// Logs go to Pigeon's logs folder (`pigeond.log`).
pub async fn run_foreground(endpoint: Option<PathBuf>) -> anyhow::Result<()> {
    let dirs = pigeon_config::Dirs::detect()?;
    std::fs::create_dir_all(dirs.logs())?;
    let appender = tracing_appender::rolling::daily(dirs.logs(), "pigeond.log");
    let (writer, _guard) = tracing_appender::non_blocking(appender);
    let filter = tracing_subscriber::EnvFilter::try_from_env("PIGEON_LOG").unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new(
            "warn,pigeon_daemon=info,pigeon_core=info,pigeon_providers=info,pigeon_tools=info",
        )
    });
    let _ = tracing_subscriber::fmt()
        .with_writer(writer)
        .with_ansi(false)
        .with_env_filter(filter)
        .try_init();

    let cfg = pigeon_config::load(
        &dirs,
        &std::env::current_dir().unwrap_or_else(|_| dirs.data.clone()),
    )
    .map(|l| l.config)
    .unwrap_or_default();
    let idle_minutes = cfg.daemon.idle_minutes.unwrap_or(10);
    let endpoint = endpoint.unwrap_or_else(pigeon_protocol::default_endpoint);
    let d = Daemon::new(Options {
        dirs,
        endpoint,
        idle: (idle_minutes > 0).then(|| std::time::Duration::from_secs(idle_minutes * 60)),
        provider_factory: None,
        memory_ledger: false,
    })?;
    tracing::info!(
        pid = std::process::id(),
        idle_minutes,
        "pigeond {} starting",
        env!("CARGO_PKG_VERSION")
    );
    if let Some(idle) = d.0.idle_duration() {
        server::spawn_idle_watch(d.clone(), idle);
    }
    let d2 = d.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        d2.0.shutdown.cancel();
    });
    let d3 = d.clone();
    server::serve(d).await?;
    d3.stop_all().await;
    tracing::info!("pigeond stopped");
    Ok(())
}
