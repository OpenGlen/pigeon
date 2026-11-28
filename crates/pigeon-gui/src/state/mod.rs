//! Client-side state: agents, approvals and timelines, fed by pigeond events.

pub mod backend;
pub mod timeline;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui_kit::{Context, EventEmitter};
use pigeon_protocol::{
    AgentInfo, Answer, ApprovalInfo, CreateAgent, EventEnvelope, History, LedgerSummary,
    ProjectSummary, SessionSummary, kinds, methods,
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
    /// An agent this window created; open it.
    Created(String),
}

pub struct Store {
    pub conn: Conn,
    backend: Option<Arc<Backend>>,
    rt: Arc<tokio::runtime::Runtime>,
    pub agents: Vec<AgentInfo>,
    pub approvals: Vec<ApprovalInfo>,
    pub timelines: HashMap<String, Timeline>,
    pub summary: LedgerSummary,
    pub projects: Vec<ProjectSummary>,
    pub sessions: Vec<SessionSummary>,
    pub toast: Option<(String, Instant)>,
    last_seq: Option<u64>,
}

impl EventEmitter<StoreEvent> for Store {}

impl Store {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let s = Self {
            conn: Conn::Connecting,
            backend: None,
            rt: backend::runtime(),
            agents: Vec::new(),
            approvals: Vec::new(),
            timelines: HashMap::new(),
            summary: LedgerSummary::default(),
            projects: Vec::new(),
            sessions: Vec::new(),
            toast: None,
            last_seq: None,
        };
        Self::connect_loop(cx);
        s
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
                                "Lost the connection to the agent service; reconnecting…".into(),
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

    pub fn connected(&self) -> bool {
        self.conn == Conn::Connected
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
            self.toast("Not connected to the agent service yet.", cx);
            return;
        };
        let fut = b.call::<R>(method, params);
        cx.spawn(async move |this, cx| {
            let r = fut.await;
            let _ = this.update(cx, |s, cx| match r {
                Ok(v) => done(s, v, cx),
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
        self.refresh_summary(cx);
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
                    self.approvals.push(a);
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
                self.toast = Some((format!("Two agents edited {path}"), Instant::now()));
            }
            kinds::LAGGED => self.refresh(cx),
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

    pub fn create_agent(
        &mut self,
        project: String,
        prompt: String,
        model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let req = CreateAgent {
            project,
            prompt: Some(prompt.clone()),
            model,
            mode: None,
            title: None,
        };
        self.call(
            methods::AGENTS_CREATE,
            serde_json::to_value(req).unwrap(),
            cx,
            move |s, info: AgentInfo, cx| {
                let mut t = Timeline::new_loaded();
                t.push_user(&prompt);
                s.timelines.insert(info.id.clone(), t);
                if !s.agents.iter().any(|a| a.id == info.id) {
                    s.agents.push(info.clone());
                }
                cx.emit(StoreEvent::Created(info.id));
                cx.notify();
            },
        );
    }

    pub fn send(&mut self, id: &str, text: String, cx: &mut Context<Self>) {
        if let Some(t) = self.timelines.get_mut(id) {
            t.push_user(&text);
        }
        self.call(
            methods::AGENTS_SEND,
            json!({"agent_id": id, "text": text}),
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

    pub fn pending_for(&self, agent_id: &str) -> Option<&ApprovalInfo> {
        self.approvals.iter().find(|a| a.agent_id == agent_id)
    }

    pub fn running(&self) -> usize {
        self.agents
            .iter()
            .filter(|a| a.status == pigeon_protocol::AgentStatus::Running)
            .count()
    }

    pub fn waiting(&self) -> usize {
        self.agents
            .iter()
            .filter(|a| a.status == pigeon_protocol::AgentStatus::Waiting)
            .count()
    }
}

fn tracing_log(msg: &str) {
    eprintln!("pigeon-desktop: {msg}");
}
