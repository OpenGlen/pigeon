//! Attach mode: the TUI shows and drives an agent that runs in `pigeond`.
//!
//! Service events are turned back into [`AgentEvent`]s so the rest of the TUI
//! works unchanged; approvals become the usual permission prompt and the
//! answer goes back to the service. Quitting the TUI leaves the agent running.

use std::sync::{Arc, Mutex};

use pigeon_client::Client;
use pigeon_core::{AgentEvent, PermissionAsk, PermissionReply};
use pigeon_protocol::{
    AgentInfo, Answer, ApprovalInfo, CreateAgent, EventEnvelope, Subscribe, kinds, methods,
};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone)]
pub struct Remote {
    pub client: Arc<Client>,
    /// `None` until the first message creates the agent.
    pub agent_id: Arc<Mutex<Option<String>>>,
    pub project: String,
    pub model: Option<String>,
    pub mode: Option<String>,
    /// Injects errors into the TUI's event stream.
    pub tx: UnboundedSender<AgentEvent>,
}

impl Remote {
    pub fn id(&self) -> Option<String> {
        self.agent_id.lock().unwrap().clone()
    }

    fn fail(&self, what: &str, e: anyhow::Error, end_turn: bool) {
        let _ = self.tx.send(AgentEvent::Error(format!("{what}: {e:#}")));
        if end_turn {
            let _ = self.tx.send(AgentEvent::TurnFinished {
                stop: pigeon_core::StopReason::Other("error".into()),
                duration_ms: 0,
            });
        }
    }

    /// Send a message, creating the agent first if needed. The agent is
    /// created empty so its id is known before any of its events arrive.
    pub fn send(&self, prompt: String, images: Vec<pigeon_core::ImageRef>) {
        let me = self.clone();
        tokio::spawn(async move {
            let id = match me.id() {
                Some(id) => id,
                None => {
                    let req = CreateAgent {
                        project: me.project.clone(),
                        prompt: None,
                        model: me.model.clone(),
                        mode: me.mode.clone(),
                        title: Some(title_from(&prompt)),
                    };
                    match me
                        .client
                        .call::<_, AgentInfo>(methods::AGENTS_CREATE, req)
                        .await
                    {
                        Ok(info) => {
                            *me.agent_id.lock().unwrap() = Some(info.id.clone());
                            let _ = me.tx.send(AgentEvent::Warning(format!(
                                "Started session {id} in pigeond. It keeps running if you quit; reattach with `pigeon --attach {id}`.",
                                id = info.id
                            )));
                            info.id
                        }
                        Err(e) => return me.fail("Could not start the session", e, true),
                    }
                }
            };
            let r: anyhow::Result<Value> = me
                .client
                .call(
                    methods::AGENTS_SEND,
                    json!({"agent_id": id, "text": prompt, "images": images.iter().map(|i| json!({"path": i.path})).collect::<Vec<_>>()}),
                )
                .await;
            if let Err(e) = r {
                me.fail("Could not send the message", e, true);
            }
        });
    }

    fn call_bg(&self, method: &'static str, params: Value, what: &'static str) {
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = me.client.call::<_, Value>(method, params).await {
                me.fail(what, e, false);
            }
        });
    }

    /// Ask pigeond to compact the agent's conversation.
    pub fn compact(&self, instructions: String) {
        if let Some(id) = self.id() {
            self.call_bg(
                methods::AGENTS_COMPACT,
                json!({"agent_id": id, "instructions": instructions}),
                "Could not compact",
            );
        }
    }

    /// Move the command the agent waits for to the background.
    pub fn background(&self) {
        if let Some(id) = self.id() {
            self.call_bg(
                methods::PROCESSES_BACKGROUND,
                json!({"agent_id": id}),
                "Could not move the command",
            );
        }
    }

    pub fn stop(&self) {
        if let Some(id) = self.id() {
            self.call_bg(
                methods::AGENTS_STOP,
                json!({"agent_id": id}),
                "Could not stop the session",
            );
        }
    }

    pub fn set_mode(&mut self, mode: &str) {
        self.mode = Some(mode.to_string());
        if let Some(id) = self.id() {
            self.call_bg(
                methods::AGENTS_SET_MODE,
                json!({"agent_id": id, "mode": mode}),
                "Could not change the mode",
            );
        }
    }

    pub fn set_model(&mut self, model: &str) {
        self.model = Some(model.to_string());
        if let Some(id) = self.id() {
            self.call_bg(
                methods::AGENTS_SET_MODEL,
                json!({"agent_id": id, "model": model}),
                "Could not change the model",
            );
        }
    }
}

fn title_from(prompt: &str) -> String {
    let line = prompt
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("New session")
        .trim();
    let mut t: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        t.push('…');
    }
    t
}

/// The TUI's permission prompt for a service approval; the reply is sent back.
pub fn ask_for(remote: &Remote, a: ApprovalInfo) -> AgentEvent {
    let r = a.request;
    let (mut ask, rx) = PermissionAsk::new(
        r.call_id,
        r.tool,
        r.kind,
        r.summary,
        r.preview,
        r.outside_project,
    );
    ask.reason = r.reason;
    let client = remote.client.clone();
    let approval_id = a.id;
    tokio::spawn(async move {
        // Dropped without a reply (e.g. answered elsewhere): nothing to send.
        let Ok(reply) = rx.await else { return };
        let (answer, note) = match reply {
            PermissionReply::AllowOnce => (Answer::AllowOnce, None),
            PermissionReply::AllowSession => (Answer::AllowProject, None),
            PermissionReply::Deny { note } => (Answer::Deny, note),
        };
        let _ = client
            .call::<_, Value>(
                methods::APPROVALS_ANSWER,
                json!({"approval_id": approval_id, "answer": answer, "note": note}),
            )
            .await;
    });
    AgentEvent::PermissionRequest(ask)
}

/// The TUI's question card for a service question; the answer is sent back.
pub fn question_for(remote: &Remote, q: pigeon_protocol::QuestionInfo) -> AgentEvent {
    let (ask, rx) = pigeon_core::QuestionAsk::new(q.question);
    let client = remote.client.clone();
    let id = q.id;
    tokio::spawn(async move {
        let Ok(reply) = rx.await else { return };
        let _ = client
            .call::<_, Value>(
                methods::QUESTIONS_ANSWER,
                pigeon_protocol::AnswerQuestion {
                    question_id: id,
                    reply,
                },
            )
            .await;
    });
    AgentEvent::Question(ask)
}

/// Translate one service event for the attached agent, if it is for it.
pub fn translate(remote: &Remote, env: &EventEnvelope) -> Option<AgentEvent> {
    let id = remote.id()?;
    if env.agent_id.as_deref() != Some(id.as_str()) {
        return None;
    }
    match env.kind.as_str() {
        kinds::AGENT => AgentEvent::from_json(&env.data),
        kinds::APPROVAL_ADDED => {
            let a: ApprovalInfo = serde_json::from_value(env.data.clone()).ok()?;
            Some(ask_for(remote, a))
        }
        kinds::QUESTION_ADDED => {
            let q: pigeon_protocol::QuestionInfo = serde_json::from_value(env.data.clone()).ok()?;
            Some(question_for(remote, q))
        }
        kinds::FILE_CONFLICT => Some(AgentEvent::Warning(format!(
            "Another session edited a file this session is working on: {}",
            env.data.get("path").and_then(Value::as_str).unwrap_or("")
        ))),
        _ => None,
    }
}

/// Forward service events to the TUI until the connection closes.
pub async fn bridge(
    remote: Remote,
    mut events: tokio::sync::mpsc::UnboundedReceiver<EventEnvelope>,
) {
    while let Some(env) = events.recv().await {
        if env.kind == kinds::AGENT_REMOVED && env.agent_id == remote.id() {
            let _ = remote.tx.send(AgentEvent::Warning(
                "The session was archived in another window.".into(),
            ));
            continue;
        }
        if let Some(ev) = translate(&remote, &env)
            && remote.tx.send(ev).is_err()
        {
            return;
        }
    }
    let _ = remote
        .tx
        .send(AgentEvent::Error("Lost the connection to pigeond.".into()));
}

/// Connect, subscribe and start forwarding. Returns pending approvals for
/// the agent so the TUI can show them straight away.
pub async fn start(remote: &Remote) -> anyhow::Result<()> {
    let events = remote.client.subscribe(Subscribe::default()).await?;
    tokio::spawn(bridge(remote.clone(), events));
    if let Some(id) = remote.id() {
        let list: Vec<ApprovalInfo> = remote
            .client
            .call(methods::APPROVALS_LIST, json!({}))
            .await?;
        for a in list.into_iter().filter(|a| a.agent_id == id) {
            let _ = remote.tx.send(ask_for(remote, a));
        }
        let qs: Vec<pigeon_protocol::QuestionInfo> = remote
            .client
            .call(methods::QUESTIONS_LIST, json!({}))
            .await?;
        for q in qs.into_iter().filter(|q| q.agent_id == id) {
            let _ = remote.tx.send(question_for(remote, q));
        }
    }
    Ok(())
}
