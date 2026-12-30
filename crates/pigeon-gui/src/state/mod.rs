//! Client-side state: agents, approvals and timelines, fed by pigeond events.

pub mod backend;
pub mod timeline;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui_kit::{Context, EventEmitter};
use pigeon_protocol::{
    AgentInfo, Answer, ApprovalInfo, CreateAgent, EventEnvelope, GlobalSettings, History,
    LedgerSummary, ProjectSummary, ProviderSummary, RuleInfo, SessionSummary, kinds, methods,
};
use serde_json::{Value, json};

use backend::Backend;
use timeline::Timeline;

#[derive(Clone, Debug, PartialEq)]
pub enum Conn {
    Connecting,
    Connected,
    Failed(String),
}

/// Things views may want to react to.
pub enum StoreEvent {
    /// The new session could not be created (the reason is in the toast).
    CreateFailed,
    /// An agent this window created; open it.
    Created(String),
    /// A new approval arrived from the service.
    ApprovalAdded(Box<ApprovalInfo>),
    QuestionAdded(Box<pigeon_protocol::QuestionInfo>),
    /// An agent started controlling the mouse and keyboard (agent title).
    ControlStarted(String),
}

pub struct Store {
    pub conn: Conn,
    backend: Option<Arc<Backend>>,
    rt: Arc<tokio::runtime::Runtime>,
    pub agents: Vec<AgentInfo>,
    pub approvals: Vec<ApprovalInfo>,
    pub questions: Vec<pigeon_protocol::QuestionInfo>,
    pub skills: Vec<pigeon_core::skills::SkillEntry>,
    pub mcp_servers: Vec<pigeon_protocol::McpServerInfo>,
    pub mcp_presets: Vec<pigeon_protocol::McpPreset>,
    pub mcp_reports: HashMap<String, pigeon_protocol::McpTestReport>,
    pub mcp_testing: std::collections::HashSet<String>,
    pub mcp_logs: HashMap<String, String>,
    /// (agent id, process id) -> recent output
    pub process_tails: HashMap<(String, String), String>,
    pub subagents: Vec<pigeon_core::skills::SubAgentDef>,
    pub usage_by_day: Vec<pigeon_config::usage::Row>,
    pub usage_by_project: Vec<pigeon_config::usage::Row>,
    pub usage_by_model: Vec<pigeon_config::usage::Row>,
    /// Memories of the selected project and global: {scope, name, kind, description, body}.
    pub memories: Vec<Value>,
    pub timelines: HashMap<String, Timeline>,
    pub summary: LedgerSummary,
    pub projects: Vec<ProjectSummary>,
    pub sessions: Vec<SessionSummary>,
    pub providers: Vec<ProviderSummary>,
    /// Every project's tickets.
    pub tickets: Vec<pigeon_protocol::tickets::Ticket>,
    /// Plans the user put off, by (id, revision).
    pub plans_hidden: std::collections::HashSet<(String, u32)>,
    pub providers_loading: bool,
    /// Changes whenever `settings` was read or a save failed.
    pub settings_rev: u64,
    pub rules: Vec<RuleInfo>,
    pub settings: Option<GlobalSettings>,
    pub toast: Option<(String, Instant)>,
    last_seq: Option<u64>,
    /// Answers given to approvals, for tests without a service.
    #[cfg(test)]
    pub answers_tried: Vec<Answer>,
}

impl EventEmitter<StoreEvent> for Store {}

impl Store {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let s = Self::empty();
        Self::connect_loop(cx);
        s
    }

    /// A store that never connects (snapshot tests).
    #[cfg(test)]
    pub fn offline() -> Self {
        let mut s = Self::empty();
        s.conn = Conn::Connected;
        s
    }

    fn empty() -> Self {
        Self {
            conn: Conn::Connecting,
            backend: None,
            rt: backend::runtime(),
            agents: Vec::new(),
            approvals: Vec::new(),
            questions: Vec::new(),
            skills: Vec::new(),
            mcp_servers: Vec::new(),
            mcp_presets: Vec::new(),
            mcp_reports: HashMap::new(),
            mcp_testing: Default::default(),
            mcp_logs: HashMap::new(),
            process_tails: HashMap::new(),
            subagents: Vec::new(),
            memories: Vec::new(),
            usage_by_day: Vec::new(),
            usage_by_project: Vec::new(),
            usage_by_model: Vec::new(),
            timelines: HashMap::new(),
            summary: LedgerSummary::default(),
            projects: Vec::new(),
            sessions: Vec::new(),
            providers: Vec::new(),
            tickets: Vec::new(),
            plans_hidden: Default::default(),
            providers_loading: false,
            settings_rev: 0,
            rules: Vec::new(),
            settings: None,
            toast: None,
            last_seq: None,
            #[cfg(test)]
            answers_tried: Vec::new(),
        }
    }

    /// Connect, follow events, and reconnect if pigeond goes away.
    fn connect_loop(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let rt = match this.update(cx, |s, _| s.rt.clone()) {
                    Ok(r) => r,
                    Err(_) => return,
                };
                match Backend::connect(rt).await {
                    Ok(b) => {
                        let after = this.update(cx, |s, cx| {
                            s.backend = Some(b.clone());
                            s.conn = Conn::Connected;
                            cx.notify();
                            s.last_seq
                        });
                        let Ok(after) = after else { return };
                        let _ = this.update(cx, |s, cx| {
                            s.refresh(cx);
                            s.refresh_history(cx);
                            s.refresh_tickets(cx);
                            s.refresh_providers(cx);
                            s.refresh_skills(None, cx);
                            s.call(
                                methods::CONFIG_GET,
                                json!({}),
                                cx,
                                |s, v: GlobalSettings, cx| {
                                    s.settings = Some(v);
                                    cx.notify();
                                },
                            );
                        });
                        match b.subscribe(after).await {
                            Ok(mut rx) => {
                                while let Some(e) = rx.next().await {
                                    if this.update(cx, |s, cx| s.on_event(e, cx)).is_err() {
                                        return;
                                    }
                                }
                            }
                            Err(e) => tracing_log(&format!("subscribe failed: {e:#}")),
                        }
                        let _ = this.update(cx, |s, cx| {
                            s.backend = None;
                            s.conn = Conn::Failed(
                                "Lost the connection to the session service; reconnecting…".into(),
                            );
                            cx.notify();
                        });
                    }
                    Err(e) => {
                        let _ = this.update(cx, |s, cx| {
                            s.conn = Conn::Failed(format!("{e:#}"));
                            cx.notify();
                        });
                    }
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        })
        .detach();
    }

    pub fn toast(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.toast = Some((msg.into(), Instant::now()));
        cx.notify();
    }

    /// Run a call and report errors as a toast.
    fn call<R: serde::de::DeserializeOwned + Send + 'static>(
        &mut self,
        method: &'static str,
        params: Value,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Store, R, &mut Context<Store>) + 'static,
    ) {
        let Some(b) = self.backend.clone() else {
            self.toast("Not connected to the session service yet.", cx);
            return;
        };
        let fut = b.call::<R>(method, params);
        cx.spawn(async move |this, cx| {
            let r = fut.await;
            let _ = this.update(cx, |s, cx| match r {
                Ok(v) => done(s, v, cx),
                Err(e) if format!("{e:#}").contains("unknown method") => s.toast(
                    "The running session service is older than this app. Restart it: pigeon daemon stop",
                    cx,
                ),
                Err(e) => s.toast(format!("{e:#}"), cx),
            });
        })
        .detach();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.call(
            methods::AGENTS_LIST,
            json!({}),
            cx,
            |s, v: Vec<AgentInfo>, cx| {
                s.agents = v;
                cx.notify();
            },
        );
        self.call(
            methods::APPROVALS_LIST,
            json!({}),
            cx,
            |s, v: Vec<ApprovalInfo>, cx| {
                s.approvals = v;
                cx.notify();
            },
        );
        self.call(
            methods::QUESTIONS_LIST,
            json!({}),
            cx,
            |s, v: Vec<pigeon_protocol::QuestionInfo>, cx| {
                s.questions = v;
                cx.notify();
            },
        );
        self.refresh_summary(cx);
    }

    /// Trust a project's own settings as the user saw them.
    pub fn trust_project(&mut self, project: &str, seen: &str, cx: &mut Context<Self>) {
        self.call(
            methods::PROJECTS_TRUST,
            json!({"project": project, "fingerprint": seen}),
            cx,
            |s, _: Value, cx| {
                s.toast("Trusted. New sessions here use the project's settings.", cx);
                s.refresh(cx);
            },
        );
    }

    // -------------------------------------------------------------- tickets

    pub fn refresh_tickets(&mut self, cx: &mut Context<Self>) {
        if self.backend.is_none() {
            return; // loaded on connect
        }
        self.call(
            methods::TICKETS_LIST,
            json!({}),
            cx,
            |s, v: Vec<pigeon_protocol::tickets::Ticket>, cx| {
                s.tickets = v;
                cx.notify();
            },
        );
    }

    /// Create the tickets of the plan the user is looking at.
    pub fn approve_plan(
        &mut self,
        agent: &str,
        plan: &pigeon_core::plan::PlanDraft,
        start: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        self.call(
            methods::TICKETS_APPROVE,
            json!({"agent_id": agent, "draft_id": plan.id, "revision": plan.revision}),
            cx,
            move |s, t: pigeon_protocol::tickets::Ticket, cx| {
                s.toast(format!("Created {} {}", t.label(), t.title), cx);
                s.refresh_tickets(cx);
                if let Some(mode) = start {
                    s.start_ticket(t.id, mode, cx);
                }
            },
        );
    }

    /// Move a ticket by hand: `open`, `done` or `cancelled`.
    pub fn set_ticket(&mut self, id: i64, status: &str, cx: &mut Context<Self>) {
        self.call(
            methods::TICKETS_UPDATE,
            json!({"id": id, "status": status}),
            cx,
            |s, _: Value, cx| s.refresh_tickets(cx),
        );
    }

    /// Work on a plan or one step, in `default` or `accept-edits` mode.
    pub fn start_ticket(&mut self, id: i64, mode: &str, cx: &mut Context<Self>) {
        self.call(
            methods::TICKETS_START,
            json!({"id": id, "mode": mode}),
            cx,
            |s, t: pigeon_protocol::tickets::Ticket, cx| {
                s.toast(format!("Started {} {}", t.label(), t.title), cx);
                s.refresh_tickets(cx);
            },
        );
    }

    pub fn pause_ticket(&mut self, id: i64, stop: bool, cx: &mut Context<Self>) {
        self.call(
            methods::TICKETS_PAUSE,
            json!({"id": id, "stop": stop}),
            cx,
            |s, _: Value, cx| s.refresh_tickets(cx),
        );
    }

    /// Go on with a ticket in its latest session.
    pub fn continue_ticket(&mut self, id: i64, cx: &mut Context<Self>) {
        self.call(
            methods::TICKETS_CONTINUE,
            json!({"id": id}),
            cx,
            |s, info: AgentInfo, cx| {
                if !s.agents.iter().any(|a| a.id == info.id) {
                    s.agents.push(info);
                }
                s.refresh_tickets(cx);
            },
        );
    }

    pub fn resolve_blocker(&mut self, blocker: i64, resolved: bool, cx: &mut Context<Self>) {
        self.call(
            methods::TICKETS_RESOLVE,
            json!({"blocker": blocker, "resolved": resolved}),
            cx,
            |s, _: Value, cx| s.refresh_tickets(cx),
        );
    }

    /// Projects and recent sessions (for the Projects and Sessions screens).
    pub fn refresh_history(&mut self, cx: &mut Context<Self>) {
        if self.backend.is_none() {
            return; // loaded on connect
        }
        self.call(
            methods::PROJECTS_LIST,
            json!({}),
            cx,
            |s, v: Vec<ProjectSummary>, cx| {
                s.projects = v;
                cx.notify();
            },
        );
        self.call(
            methods::SESSIONS_LIST,
            json!({}),
            cx,
            |s, v: Vec<SessionSummary>, cx| {
                s.sessions = v;
                cx.notify();
            },
        );
    }

    /// Continue a saved session as a live agent; opens it when ready.
    pub fn resume(&mut self, session_path: &str, cx: &mut Context<Self>) {
        self.call(
            methods::AGENTS_RESUME,
            json!({"session_path": session_path}),
            cx,
            |s, info: AgentInfo, cx| {
                if !s.agents.iter().any(|a| a.id == info.id) {
                    s.agents.push(info.clone());
                }
                cx.emit(StoreEvent::Created(info.id));
                cx.notify();
            },
        );
    }

    // ------------------------------------------------------------ settings

    /// Providers (with a live connection check), rules and global settings.
    pub fn refresh_settings(&mut self, cx: &mut Context<Self>) {
        if self.backend.is_none() {
            return;
        }
        self.refresh_providers(cx);
        self.refresh_rules(cx);
        self.fetch_settings(cx);
        self.refresh_summary(cx);
    }

    pub fn refresh_providers(&mut self, cx: &mut Context<Self>) {
        self.providers_loading = true;
        cx.notify();
        self.call(
            methods::PROVIDERS_LIST,
            json!({}),
            cx,
            |s, v: Vec<ProviderSummary>, cx| {
                s.providers = v;
                s.providers_loading = false;
                cx.notify();
            },
        );
    }

    /// Global rules plus the rules of every known project.
    pub fn refresh_rules(&mut self, cx: &mut Context<Self>) {
        let mut projects: Vec<Option<String>> = vec![None];
        projects.extend(self.projects.iter().map(|p| Some(p.path.clone())));
        self.rules.clear();
        for p in projects {
            self.call(
                methods::RULES_LIST,
                json!({"project": p}),
                cx,
                |s, v: Vec<RuleInfo>, cx| {
                    for r in v {
                        if !s
                            .rules
                            .iter()
                            .any(|x| x.file == r.file && x.rule == r.rule && x.effect == r.effect)
                        {
                            s.rules.push(r);
                        }
                    }
                    s.rules
                        .sort_by(|a, b| b.hits.cmp(&a.hits).then(a.rule.cmp(&b.rule)));
                    cx.notify();
                },
            );
        }
    }

    pub fn set_key(&mut self, provider: &str, key: String, cx: &mut Context<Self>) {
        let name = provider.to_string();
        self.call(
            methods::PROVIDERS_SET_KEY,
            json!({"provider": provider, "key": key}),
            cx,
            move |s, _: Value, cx| {
                s.toast(format!("Saved the {name} key to the system keychain."), cx);
                s.refresh_providers(cx);
            },
        );
    }

    pub fn remove_key(&mut self, provider: &str, cx: &mut Context<Self>) {
        let name = provider.to_string();
        self.call(methods::PROVIDERS_REMOVE_KEY, json!({"provider": provider, "key": ""}), cx, move |s, v: Value, cx| {
            let removed = v.get("removed").and_then(Value::as_bool).unwrap_or(false);
            s.toast(if removed { format!("Removed the {name} key from the keychain.") } else { format!("No {name} key was in the keychain (it may come from an environment variable).") }, cx);
            s.refresh_providers(cx);
        });
    }

    /// Save one global setting. `settings_rev` changes when the answer is in,
    /// also after a failure, so fields go back to what's really saved.
    pub fn set_setting(&mut self, key: &str, value: String, cx: &mut Context<Self>) {
        let saved = match key {
            "model" => "Saved the default model.".to_string(),
            "mode" => "Saved the default permission mode.".to_string(),
            "searxng_url" => "Saved the web search setting.".to_string(),
            k => format!("Saved {k}."),
        };
        let Some(b) = self.backend.clone() else {
            self.settings_rev += 1;
            self.toast("Not connected to the session service yet.", cx);
            return;
        };
        let fut = b.call::<Value>(methods::CONFIG_SET, json!({"key": key, "value": value}));
        cx.spawn(async move |this, cx| {
            let r = fut.await;
            let _ = this.update(cx, |s, cx| match r {
                Ok(_) => {
                    s.toast(saved, cx);
                    s.fetch_settings(cx);
                }
                Err(e) => {
                    s.settings_rev += 1;
                    s.toast(format!("{e:#}"), cx);
                }
            });
        })
        .detach();
    }

    fn fetch_settings(&mut self, cx: &mut Context<Self>) {
        self.call(
            methods::CONFIG_GET,
            json!({}),
            cx,
            |s, v: GlobalSettings, cx| {
                s.settings = Some(v);
                s.settings_rev += 1;
                cx.notify();
            },
        );
    }

    /// `project` None changes the global config.
    pub fn add_rule(
        &mut self,
        effect: &str,
        rule: String,
        project: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let r = rule.clone();
        self.call(
            methods::RULES_ADD,
            json!({"effect": effect, "rule": rule, "project": project}),
            cx,
            move |s, _: Value, cx| {
                s.toast(format!("Added rule {r}."), cx);
                s.refresh_rules(cx);
                s.refresh_summary(cx);
            },
        );
    }

    pub fn remove_rule(&mut self, rule: &RuleInfo, cx: &mut Context<Self>) {
        let project = (rule.scope == "project").then(|| rule.project.clone());
        let r = rule.rule.clone();
        self.call(
            methods::RULES_REMOVE,
            json!({"effect": rule.effect, "rule": rule.rule, "project": project}),
            cx,
            move |s, _: Value, cx| {
                s.toast(format!("Removed rule {r}."), cx);
                s.refresh_rules(cx);
            },
        );
    }

    pub fn set_agent_model(&mut self, id: &str, model: &str, cx: &mut Context<Self>) {
        self.call(
            methods::AGENTS_SET_MODEL,
            json!({"agent_id": id, "model": model}),
            cx,
            |s, info: AgentInfo, cx| {
                if let Some(a) = s.agents.iter_mut().find(|a| a.id == info.id) {
                    *a = info;
                }
                cx.notify();
            },
        );
    }

    pub fn set_agent_mode(&mut self, id: &str, mode: &str, cx: &mut Context<Self>) {
        self.call(
            methods::AGENTS_SET_MODE,
            json!({"agent_id": id, "mode": mode}),
            cx,
            |s, info: AgentInfo, cx| {
                if let Some(a) = s.agents.iter_mut().find(|a| a.id == info.id) {
                    *a = info;
                }
                cx.notify();
            },
        );
    }

    pub fn refresh_summary(&mut self, cx: &mut Context<Self>) {
        self.call(
            methods::LEDGER_SUMMARY,
            json!({}),
            cx,
            |s, v: LedgerSummary, cx| {
                s.summary = v;
                cx.notify();
            },
        );
    }

    fn on_event(&mut self, e: EventEnvelope, cx: &mut Context<Self>) {
        if e.seq > 0 {
            self.last_seq = Some(e.seq);
        }
        match e.kind.as_str() {
            kinds::AGENT_CREATED | kinds::AGENT_UPDATED => {
                if let Ok(info) = serde_json::from_value::<AgentInfo>(e.data) {
                    let finished = !info.status.is_active();
                    let controlling = |a: &AgentInfo| {
                        a.computer
                            .as_ref()
                            .is_some_and(|c| c.state == "controlling")
                    };
                    let was = self
                        .agents
                        .iter()
                        .find(|a| a.id == info.id)
                        .is_some_and(controlling);
                    if !was && controlling(&info) {
                        cx.emit(StoreEvent::ControlStarted(info.title.clone()));
                    }
                    match self.agents.iter_mut().find(|a| a.id == info.id) {
                        Some(a) => *a = info,
                        None => self.agents.push(info),
                    }
                    if finished {
                        self.refresh_summary(cx);
                    }
                }
            }
            kinds::AGENT_REMOVED => {
                if let Some(id) = &e.agent_id {
                    self.agents.retain(|a| &a.id != id);
                    self.timelines.remove(id);
                }
            }
            kinds::APPROVAL_ADDED => {
                if let Ok(a) = serde_json::from_value::<ApprovalInfo>(e.data)
                    && !self.approvals.iter().any(|x| x.id == a.id)
                {
                    cx.emit(StoreEvent::ApprovalAdded(Box::new(a.clone())));
                    self.approvals.push(a);
                }
            }
            kinds::QUESTION_ADDED => {
                if let Ok(q) = serde_json::from_value::<pigeon_protocol::QuestionInfo>(e.data)
                    && !self.questions.iter().any(|x| x.id == q.id)
                {
                    cx.emit(StoreEvent::QuestionAdded(Box::new(q.clone())));
                    self.questions.push(q);
                }
            }
            kinds::MCP_LOGIN_DONE => {
                let name = e.data["name"].as_str().unwrap_or("").to_string();
                let msg = if e.data["ok"].as_bool() == Some(true) {
                    format!("Signed in to {name}. New sessions can use it.")
                } else {
                    format!(
                        "Sign-in to {name} failed: {}",
                        e.data["error"].as_str().unwrap_or("unknown error")
                    )
                };
                self.toast = Some((msg, Instant::now()));
            }
            kinds::QUESTION_RESOLVED => {
                if let Some(id) = e.data["id"].as_str() {
                    self.questions.retain(|q| q.id != id);
                }
            }
            kinds::APPROVAL_RESOLVED => {
                if let Some(id) = e.data["id"].as_str() {
                    self.approvals.retain(|a| a.id != id);
                }
                if let Some(rule) = e.data["rule"].as_str() {
                    self.toast = Some((format!("Saved rule {rule}"), Instant::now()));
                }
            }
            kinds::AGENT => {
                if let Some(id) = &e.agent_id
                    && let Some(t) = self.timelines.get_mut(id)
                {
                    t.apply(&e.data);
                }
            }
            kinds::FILE_CONFLICT => {
                let path = e.data["path"].as_str().unwrap_or("a file");
                self.toast = Some((format!("Two sessions edited {path}"), Instant::now()));
            }
            kinds::TICKET_UPDATED => self.refresh_tickets(cx),
            kinds::LAGGED => {
                self.refresh(cx);
                self.refresh_tickets(cx);
            }
            _ => {}
        }
        cx.notify();
    }

    /// Make sure a timeline exists for `id`, loading its history the first time.
    pub fn ensure_timeline(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.timelines.contains_key(id) {
            return;
        }
        self.timelines.insert(id.to_string(), Timeline::default());
        let id2 = id.to_string();
        self.call(
            methods::AGENTS_HISTORY,
            json!({"agent_id": id}),
            cx,
            move |s, h: History, cx| {
                let t = s.timelines.entry(id2).or_default();
                // Keep anything that streamed in while history was loading.
                let live = std::mem::take(&mut t.items);
                t.load_history(&h.messages);
                for item in live {
                    if !t.items.contains(&item) {
                        t.items.push(item);
                    }
                }
                cx.notify();
            },
        );
    }

    pub fn agent(&self, id: &str) -> Option<&AgentInfo> {
        self.agents.iter().find(|a| a.id == id)
    }

    /// Start a session in `project` with its first message (which names it).
    pub fn create_session(
        &mut self,
        project: String,
        mode: Option<String>,
        model: Option<String>,
        (text, images): (String, Vec<std::path::PathBuf>),
        cx: &mut Context<Self>,
    ) {
        let Some(b) = self.backend.clone() else {
            self.toast("Not connected to the session service yet.", cx);
            cx.emit(StoreEvent::CreateFailed);
            return;
        };
        let req = CreateAgent {
            project,
            prompt: None,
            model: model.filter(|m| !m.is_empty()),
            mode,
            title: None,
        };
        let fut = b.call::<AgentInfo>(methods::AGENTS_CREATE, serde_json::to_value(req).unwrap());
        cx.spawn(async move |this, cx| {
            let r = fut.await;
            let _ = this.update(cx, |s, cx| match r {
                Ok(info) => {
                    s.timelines.insert(info.id.clone(), Timeline::new_loaded());
                    if !s.agents.iter().any(|a| a.id == info.id) {
                        s.agents.push(info.clone());
                    }
                    s.send_with_images(&info.id, text, images, cx);
                    cx.emit(StoreEvent::Created(info.id));
                    cx.notify();
                }
                Err(e) => {
                    s.toast(format!("{e:#}"), cx);
                    cx.emit(StoreEvent::CreateFailed);
                }
            });
        })
        .detach();
    }

    /// Send a message with image files attached (the service stores copies).
    pub fn send_with_images(
        &mut self,
        id: &str,
        text: String,
        images: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if let Some(t) = self.timelines.get_mut(id) {
            if !text.trim().is_empty() {
                t.push_user(&text);
            }
            t.push_images(images.clone());
        }
        let images: Vec<Value> = images.iter().map(|p| json!({"path": p})).collect();
        self.call(
            methods::AGENTS_SEND,
            json!({"agent_id": id, "text": text, "images": images}),
            cx,
            |_, _: Value, cx| cx.notify(),
        );
    }

    pub fn stop(&mut self, id: &str, cx: &mut Context<Self>) {
        self.call(
            methods::AGENTS_STOP,
            json!({"agent_id": id}),
            cx,
            |_, _: Value, _| {},
        );
    }

    pub fn archive(&mut self, id: &str, cx: &mut Context<Self>) {
        self.call(
            methods::AGENTS_ARCHIVE,
            json!({"agent_id": id}),
            cx,
            |_, _: Value, _| {},
        );
    }

    pub fn answer(
        &mut self,
        approval_id: &str,
        answer: Answer,
        note: Option<String>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        self.answers_tried.push(answer);
        let id = approval_id.to_string();
        self.call(
            methods::APPROVALS_ANSWER,
            json!({"approval_id": approval_id, "answer": answer, "note": note}),
            cx,
            move |s, _: Value, cx| {
                s.approvals.retain(|a| a.id != id);
                cx.notify();
            },
        );
    }

    // ------------------------------------------------------------ background commands

    pub fn fetch_process_output(
        &mut self,
        agent_id: &str,
        process_id: &str,
        cx: &mut Context<Self>,
    ) {
        let key = (agent_id.to_string(), process_id.to_string());
        self.call(
            methods::PROCESSES_OUTPUT,
            json!({"agent_id": agent_id, "process_id": process_id}),
            cx,
            move |s, v: Value, cx| {
                s.process_tails
                    .insert(key, v["output"].as_str().unwrap_or("").to_string());
                cx.notify();
            },
        );
    }

    pub fn stop_process(&mut self, agent_id: &str, process_id: &str, cx: &mut Context<Self>) {
        let p = process_id.to_string();
        self.call(
            methods::PROCESSES_STOP,
            json!({"agent_id": agent_id, "process_id": process_id}),
            cx,
            move |s, _: Value, cx| {
                s.toast(format!("Stopped {p}."), cx);
            },
        );
    }

    /// Move the command the session waits for to the background.
    pub fn move_to_background(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        self.call(
            methods::PROCESSES_BACKGROUND,
            json!({"agent_id": agent_id}),
            cx,
            |s, v: Value, cx| {
                s.toast(
                    if v["moved"].as_u64().unwrap_or(0) == 0 {
                        "This session isn't waiting for a command."
                    } else {
                        "It goes on in the background. See Processes on the right."
                    },
                    cx,
                );
            },
        );
    }

    /// Summarize an agent's older messages now.
    pub fn compact(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        self.toast("Compacting…".to_string(), cx);
        self.call(
            methods::AGENTS_COMPACT,
            json!({"agent_id": agent_id}),
            cx,
            move |s, _: Value, cx| {
                s.toast("Compacted.".to_string(), cx);
            },
        );
    }

    /// Stop an agent's computer use now.
    pub fn stop_computer(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        self.call(
            methods::COMPUTER_STOP,
            json!({"agent_id": agent_id}),
            cx,
            move |s, _: Value, cx| {
                s.toast("Stopped computer use.".to_string(), cx);
            },
        );
    }

    /// End an agent's debug session.
    pub fn stop_debug(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        self.call(
            methods::DEBUG_STOP,
            json!({"agent_id": agent_id}),
            cx,
            move |s, _: Value, cx| {
                s.toast("Debug session ended.".to_string(), cx);
            },
        );
    }

    // ------------------------------------------------------------ MCP servers

    pub fn refresh_mcp(&mut self, project: Option<String>, cx: &mut Context<Self>) {
        if self.backend.is_none() {
            return;
        }
        self.call(
            methods::MCP_LIST,
            json!({"project": project}),
            cx,
            |s, v: Vec<pigeon_protocol::McpServerInfo>, cx| {
                s.mcp_servers = v;
                cx.notify();
            },
        );
        if self.mcp_presets.is_empty() {
            self.call(
                methods::MCP_PRESETS,
                json!({}),
                cx,
                |s, v: Vec<pigeon_protocol::McpPreset>, cx| {
                    s.mcp_presets = v;
                    cx.notify();
                },
            );
        }
    }

    pub fn test_mcp(&mut self, project: Option<String>, name: &str, cx: &mut Context<Self>) {
        self.mcp_testing.insert(name.to_string());
        cx.notify();
        let n = name.to_string();
        let Some(b) = self.backend.clone() else {
            return;
        };
        let fut = b.call::<pigeon_protocol::McpTestReport>(
            methods::MCP_TEST,
            json!({"project": project, "name": name}),
        );
        cx.spawn(async move |this, cx| {
            let r = fut.await;
            let _ = this.update(cx, |s, cx| {
                s.mcp_testing.remove(&n);
                match r {
                    Ok(rep) => {
                        s.mcp_reports.insert(n.clone(), rep);
                    }
                    Err(e) => s.toast(format!("{e:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn set_mcp(
        &mut self,
        project: Option<String>,
        name: &str,
        entry: pigeon_protocol::McpEntry,
        cx: &mut Context<Self>,
    ) {
        let n = name.to_string();
        let p = project.clone();
        self.call(
            methods::MCP_SET,
            json!({"project": project, "name": name, "entry": entry}),
            cx,
            move |s, _: Value, cx| {
                s.toast(format!("Saved {n}. New sessions will use it."), cx);
                s.refresh_mcp(p, cx);
            },
        );
    }

    pub fn remove_mcp(&mut self, project: Option<String>, name: &str, cx: &mut Context<Self>) {
        let n = name.to_string();
        let p = project.clone();
        self.call(
            methods::MCP_REMOVE,
            json!({"project": project, "name": name}),
            cx,
            move |s, _: Value, cx| {
                s.mcp_reports.remove(&n);
                s.toast(format!("Removed {n}."), cx);
                s.refresh_mcp(p, cx);
            },
        );
    }

    pub fn set_mcp_enabled(
        &mut self,
        project: Option<String>,
        name: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let n = name.to_string();
        self.call(
            methods::MCP_SET_ENABLED,
            json!({"name": name, "enabled": enabled}),
            cx,
            move |s, _: Value, cx| {
                s.toast(
                    format!(
                        "{n} is {} for new agents.",
                        if enabled { "on" } else { "off" }
                    ),
                    cx,
                );
                s.refresh_mcp(project, cx);
            },
        );
    }

    /// Start an OAuth sign-in; opens the browser. `mcp.login_done` reports the result.
    pub fn login_mcp(&mut self, project: Option<String>, name: &str, cx: &mut Context<Self>) {
        let n = name.to_string();
        self.call(
            methods::MCP_LOGIN,
            json!({"project": project, "name": name}),
            cx,
            move |s, v: Value, cx| {
                let url = v["url"].as_str().unwrap_or("").to_string();
                if crate::views::settings::open_path(&url).is_err() {
                    s.toast(format!("Open this to sign in to {n}: {url}"), cx);
                } else {
                    s.toast(format!("Sign in to {n} in your browser…"), cx);
                }
            },
        );
    }

    pub fn logout_mcp(&mut self, project: Option<String>, name: &str, cx: &mut Context<Self>) {
        let n = name.to_string();
        self.call(
            methods::MCP_LOGOUT,
            json!({"name": name}),
            cx,
            move |s, _: Value, cx| {
                s.toast(format!("Signed out of {n}."), cx);
                s.refresh_mcp(project, cx);
            },
        );
    }

    pub fn mcp_log(&mut self, name: &str, cx: &mut Context<Self>) {
        let n = name.to_string();
        self.call(
            methods::MCP_LOG,
            json!({"name": name, "lines": 40}),
            cx,
            move |s, v: Value, cx| {
                let log = v["log"].as_str().unwrap_or("").to_string();
                s.mcp_logs.insert(
                    n,
                    if log.is_empty() {
                        "(no log yet)".into()
                    } else {
                        log
                    },
                );
                cx.notify();
            },
        );
    }

    /// Skills and sub-agent definitions as seen from `project` (global ones always).
    pub fn refresh_skills(&mut self, project: Option<String>, cx: &mut Context<Self>) {
        if self.backend.is_none() {
            return;
        }
        self.call(
            methods::SKILLS_LIST,
            json!({"project": project}),
            cx,
            |s, v: Vec<pigeon_core::skills::SkillEntry>, cx| {
                s.skills = v;
                cx.notify();
            },
        );
        self.call(
            methods::SUBAGENTS_LIST,
            json!({"project": project}),
            cx,
            |s, v: Vec<pigeon_core::skills::SubAgentDef>, cx| {
                s.subagents = v;
                cx.notify();
            },
        );
        self.call(
            methods::MEMORY_LIST,
            json!({"project": project}),
            cx,
            |s, v: Vec<Value>, cx| {
                s.memories = v;
                cx.notify();
            },
        );
    }

    /// Usage of the last `days` days, by day, project and model.
    pub fn refresh_usage(&mut self, days: u32, cx: &mut Context<Self>) {
        for by in ["day", "project", "model"] {
            self.call(
                methods::USAGE_REPORT,
                json!({"days": days, "by": by}),
                cx,
                move |s, v: Vec<pigeon_config::usage::Row>, cx| {
                    match by {
                        "day" => s.usage_by_day = v,
                        "project" => s.usage_by_project = v,
                        _ => s.usage_by_model = v,
                    }
                    cx.notify();
                },
            );
        }
    }

    /// Save a `#` note to a project's memory.
    pub fn add_memory(&mut self, project: &str, text: &str, cx: &mut Context<Self>) {
        self.call(
            methods::MEMORY_ADD,
            json!({"project": project, "text": text}),
            cx,
            |s, v: Value, cx| {
                s.toast(
                    format!(
                        "Saved to project memory as '{}'.",
                        v["name"].as_str().unwrap_or("")
                    ),
                    cx,
                );
            },
        );
    }

    pub fn delete_memory(
        &mut self,
        project: Option<String>,
        name: &str,
        global: bool,
        cx: &mut Context<Self>,
    ) {
        let p = project.clone();
        self.call(
            methods::MEMORY_DELETE,
            json!({"project": project, "name": name, "global": global}),
            cx,
            move |s, _: Value, cx| {
                s.toast("Deleted.".to_string(), cx);
                s.refresh_skills(p.clone(), cx);
            },
        );
    }

    pub fn set_skill_enabled(&mut self, name: &str, enabled: bool, cx: &mut Context<Self>) {
        let n = name.to_string();
        self.call(
            methods::SKILLS_SET_ENABLED,
            json!({"name": name, "enabled": enabled}),
            cx,
            move |s, _: Value, cx| {
                if let Some(k) = s.skills.iter_mut().find(|k| k.name == n) {
                    k.enabled = enabled;
                }
                s.toast(
                    format!(
                        "{n} is {} for new agents.",
                        if enabled { "on" } else { "off" }
                    ),
                    cx,
                );
            },
        );
    }

    pub fn answer_question(
        &mut self,
        question_id: &str,
        reply: pigeon_core::QuestionReply,
        cx: &mut Context<Self>,
    ) {
        let id = question_id.to_string();
        self.call(
            methods::QUESTIONS_ANSWER,
            json!({"question_id": question_id, "reply": reply}),
            cx,
            move |s, _: Value, cx| {
                s.questions.retain(|q| q.id != id);
                cx.notify();
            },
        );
    }

    pub fn question_for(&self, agent_id: &str) -> Option<&pigeon_protocol::QuestionInfo> {
        self.questions.iter().find(|q| q.agent_id == agent_id)
    }

    pub fn pending_for(&self, agent_id: &str) -> Option<&ApprovalInfo> {
        self.approvals.iter().find(|a| a.agent_id == agent_id)
    }
}

fn tracing_log(msg: &str) {
    eprintln!("pigeon-desktop: {msg}");
}
