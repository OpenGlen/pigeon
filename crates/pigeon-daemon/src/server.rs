//! The local socket server: JSON-RPC requests in, responses and events out.
// Handlers return the full JSON-RPC error response as their error type on purpose.
#![allow(clippy::result_large_err)]

use std::sync::atomic::Ordering;

use anyhow::{Result, bail};
use pigeon_protocol::tickets::{
    ApprovePlan, ListTickets, PauseTicket, ResolveBlocker, StartTicket, TicketRef, UpdateTicket,
};
use pigeon_protocol::{
    AgentRef, AnswerApproval, CreateAgent, EventEnvelope, History, Notification, ProjectRef,
    Request, Response, RuleChange, SendMessage, SetMode, SetModel, Subscribe, codes, encode, kinds,
    methods,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::Daemon;

fn params<T: DeserializeOwned>(v: Value) -> Result<T, Response> {
    let v = if v.is_null() { json!({}) } else { v };
    serde_json::from_value(v)
        .map_err(|e| Response::err(0, codes::INVALID_PARAMS, format!("invalid params: {e}")))
}

async fn dispatch(
    d: &Daemon,
    req: Request,
    out: &mpsc::UnboundedSender<String>,
    closed: &tokio_util::sync::CancellationToken,
) -> Response {
    let id = req.id;
    let res: Result<Value, Response> = async {
        let fail = |e: anyhow::Error| Response::err(id, codes::FAILED, format!("{e:#}"));
        let to = |v: anyhow::Result<Value>| v.map_err(fail);
        Ok(match req.method.as_str() {
            methods::DAEMON_STATUS => serde_json::to_value(d.status()).unwrap(),
            methods::DAEMON_SHUTDOWN => {
                d.0.shutdown.cancel();
                json!({"ok": true})
            }
            methods::AGENTS_LIST => serde_json::to_value(d.list_agents()).unwrap(),
            methods::AGENTS_CREATE => {
                let p: CreateAgent = params(req.params)?;
                to(d.create_agent(p)
                    .await
                    .map(|i| serde_json::to_value(i).unwrap()))?
            }
            methods::AGENTS_SEND => {
                let p: SendMessage = params(req.params)?;
                to(d.send_with_images(&p.agent_id, p.text, p.images)
                    .map(|_| json!({"ok": true})))?
            }
            methods::MEMORY_LIST => {
                let p: Value = params(req.params)?;
                to(d.memory_list(p["project"].as_str()))?
            }
            methods::MEMORY_ADD => {
                let p: Value = params(req.params)?;
                to(d.memory_add(
                    p["project"].as_str(),
                    p["text"].as_str().unwrap_or(""),
                    p["global"].as_bool().unwrap_or(false),
                )
                .map(|n| json!({"name": n})))?
            }
            methods::MEMORY_DELETE => {
                let p: Value = params(req.params)?;
                to(d.memory_delete(
                    p["project"].as_str(),
                    p["name"].as_str().unwrap_or(""),
                    p["global"].as_bool().unwrap_or(false),
                )
                .map(|_| json!({"ok": true})))?
            }
            methods::USAGE_REPORT => {
                let p: Value = params(req.params)?;
                let days = p["days"].as_u64().unwrap_or(7).clamp(1, 366) as u32;
                serde_json::to_value(d.usage_report(days, p["by"].as_str().unwrap_or("day")))
                    .unwrap()
            }
            methods::PROJECTS_TRUST => {
                let p: Value = params(req.params)?;
                to(d.trust_project(
                    p["project"].as_str().unwrap_or(""),
                    p["fingerprint"].as_str().unwrap_or(""),
                )
                .map(|_| json!({"ok": true})))?
            }
            methods::TICKETS_LIST => {
                let p: ListTickets = params(req.params)?;
                to(d.tickets(p.project.as_deref()).map(|t| json!(t)))?
            }
            methods::TICKETS_GET => {
                let p: TicketRef = params(req.params)?;
                to(d.ticket_tree(p.id).map(|t| json!(t)))?
            }
            methods::TICKETS_APPROVE => {
                let p: ApprovePlan = params(req.params)?;
                to(d.approve_plan(p).map(|t| json!(t)))?
            }
            methods::TICKETS_UPDATE => {
                let p: UpdateTicket = params(req.params)?;
                to(d.update_ticket(p.id, &p.status).map(|t| json!(t)))?
            }
            methods::TICKETS_START => {
                let p: StartTicket = params(req.params)?;
                to(d.start_ticket(p).map(|t| json!(t)))?
            }
            methods::TICKETS_PAUSE => {
                let p: PauseTicket = params(req.params)?;
                to(d.pause_ticket(p).map(|_| json!({"ok": true})))?
            }
            methods::TICKETS_CONTINUE => {
                let p: TicketRef = params(req.params)?;
                to(d.continue_ticket(p.id).await.map(|a| json!(a)))?
            }
            methods::TICKETS_RESOLVE => {
                let p: ResolveBlocker = params(req.params)?;
                to(d.resolve_blocker(p.blocker, p.resolved)
                    .map(|_| json!({"ok": true})))?
            }
            methods::AGENTS_COMPACT => {
                let p: Value = params(req.params)?;
                let id = p["agent_id"].as_str().unwrap_or("").to_string();
                let instr = p["instructions"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from);
                to(d.compact(&id, instr).await.map(|_| json!({"ok": true})))?
            }
            methods::AGENTS_STOP => {
                let p: AgentRef = params(req.params)?;
                to(d.stop(&p.agent_id).map(|_| json!({"ok": true})))?
            }
            methods::AGENTS_ARCHIVE => {
                let p: AgentRef = params(req.params)?;
                to(d.archive(&p.agent_id).map(|_| json!({"ok": true})))?
            }
            methods::AGENTS_SET_MODEL => {
                let p: SetModel = params(req.params)?;
                to(d.set_model(&p.agent_id, &p.model)
                    .map(|i| serde_json::to_value(i).unwrap()))?
            }
            methods::AGENTS_SET_MODE => {
                let p: SetMode = params(req.params)?;
                to(d.set_mode(&p.agent_id, &p.mode)
                    .map(|i| serde_json::to_value(i).unwrap()))?
            }
            methods::AGENTS_HISTORY => {
                let p: AgentRef = params(req.params)?;
                to(d.history(&p.agent_id)
                    .map(|m| serde_json::to_value(History { messages: m }).unwrap()))?
            }
            methods::APPROVALS_LIST => serde_json::to_value(d.list_approvals()).unwrap(),
            methods::QUESTIONS_LIST => serde_json::to_value(d.list_questions()).unwrap(),
            methods::MCP_LIST => {
                let p: ProjectRef = params(req.params)?;
                to(d.mcp_list(p.project.as_deref())
                    .map(|v| serde_json::to_value(v).unwrap()))?
            }
            methods::MCP_TEST => {
                let p: pigeon_protocol::McpName = params(req.params)?;
                to(d.mcp_test(p.project.as_deref(), &p.name)
                    .await
                    .map(|v| serde_json::to_value(v).unwrap()))?
            }
            methods::MCP_SET => {
                let p: pigeon_protocol::McpSet = params(req.params)?;
                to(d.mcp_set(p).map(|_| json!({"ok": true})))?
            }
            methods::MCP_REMOVE => {
                let p: pigeon_protocol::McpName = params(req.params)?;
                to(d.mcp_remove(p.project.as_deref(), &p.name)
                    .map(|r| json!({"removed": r})))?
            }
            methods::MCP_SET_ENABLED => {
                let p: pigeon_protocol::McpName = params(req.params)?;
                to(d.mcp_set_enabled(&p.name, p.enabled.unwrap_or(true))
                    .map(|_| json!({"ok": true})))?
            }
            methods::MCP_LOGIN => {
                let p: pigeon_protocol::McpName = params(req.params)?;
                to(d.mcp_login(p.project.as_deref(), &p.name)
                    .await
                    .map(|url| json!({"url": url})))?
            }
            methods::MCP_LOGOUT => {
                let p: pigeon_protocol::McpName = params(req.params)?;
                json!({"removed": pigeon_mcp::auth::logout(&p.name)})
            }
            methods::MCP_LOG => {
                let p: pigeon_protocol::McpName = params(req.params)?;
                json!({"log": pigeon_mcp::log_tail(&d.0.opts.dirs, &p.name, p.lines.unwrap_or(60))})
            }
            methods::MCP_PRESETS => serde_json::to_value(d.mcp_presets()).unwrap(),
            methods::PROCESSES_OUTPUT => {
                let p: pigeon_protocol::ProcessRef = params(req.params)?;
                to(d.process_output(&p.agent_id, &p.process_id)
                    .map(|t| json!({"output": t})))?
            }
            methods::PROCESSES_STOP => {
                let p: pigeon_protocol::ProcessRef = params(req.params)?;
                to(d.process_stop(&p.agent_id, &p.process_id)
                    .map(|_| json!({"ok": true})))?
            }
            methods::PROCESSES_BACKGROUND => {
                let p: AgentRef = params(req.params)?;
                to(d.processes_background(&p.agent_id)
                    .map(|n| json!({"moved": n})))?
            }
            methods::COMPUTER_STOP => {
                let p: AgentRef = params(req.params)?;
                to(d.computer_stop(&p.agent_id).map(|_| json!({"ok": true})))?
            }
            methods::DEBUG_STOP => {
                let p: AgentRef = params(req.params)?;
                to(d.debug_stop(&p.agent_id).await.map(|_| json!({"ok": true})))?
            }
            methods::SKILLS_LIST => {
                let p: ProjectRef = params(req.params)?;
                to(d.skills(p.project.as_deref())
                    .map(|v| serde_json::to_value(v).unwrap()))?
            }
            methods::SKILLS_SET_ENABLED => {
                let p: pigeon_protocol::SetSkillEnabled = params(req.params)?;
                to(d.set_skill_enabled(&p.name, p.enabled)
                    .map(|_| json!({"ok": true})))?
            }
            methods::SUBAGENTS_LIST => {
                let p: ProjectRef = params(req.params)?;
                to(d.subagents(p.project.as_deref())
                    .map(|v| serde_json::to_value(v).unwrap()))?
            }
            methods::QUESTIONS_ANSWER => {
                let p: pigeon_protocol::AnswerQuestion = params(req.params)?;
                to(d.answer_question(&p.question_id, p.reply)
                    .map(|_| json!({"ok": true})))?
            }
            methods::APPROVALS_ANSWER => {
                let p: AnswerApproval = params(req.params)?;
                to(d.answer(&p.approval_id, p.answer, p.note)
                    .map(|_| json!({"ok": true})))?
            }
            methods::EVENTS_SUBSCRIBE => {
                let p: Subscribe = params(req.params)?;
                subscribe(d, p, out.clone(), closed.clone());
                json!({"last_seq": d.0.bus.last_seq()})
            }
            methods::SESSIONS_LIST => {
                let p: ProjectRef = params(req.params)?;
                to(d.sessions(p.project.as_deref())
                    .map(|s| serde_json::to_value(s).unwrap()))?
            }
            methods::PROJECTS_LIST => serde_json::to_value(d.projects()).unwrap(),
            methods::PROVIDERS_SET_KEY => {
                let p: pigeon_protocol::SetKey = params(req.params)?;
                to(d.set_key(&p.provider, &p.key).map(|_| json!({"ok": true})))?
            }
            methods::PROVIDERS_REMOVE_KEY => {
                let p: pigeon_protocol::SetKey = params(req.params)?;
                to(d.remove_key(&p.provider).map(|r| json!({"removed": r})))?
            }
            methods::CONFIG_GET => to(d.settings().map(|s| serde_json::to_value(s).unwrap()))?,
            methods::CONFIG_SET => {
                let p: pigeon_protocol::SetSetting = params(req.params)?;
                to(d.set_setting(&p.key, &p.value).map(|_| json!({"ok": true})))?
            }
            methods::AGENTS_RESUME => {
                let p: pigeon_protocol::ResumeAgent = params(req.params)?;
                to(d.resume_agent(p)
                    .await
                    .map(|i| serde_json::to_value(i).unwrap()))?
            }
            methods::PROVIDERS_LIST => {
                let p: ProjectRef = params(req.params)?;
                to(d.providers(p.project.as_deref())
                    .await
                    .map(|s| serde_json::to_value(s).unwrap()))?
            }
            methods::RULES_LIST => {
                let p: ProjectRef = params(req.params)?;
                to(d.rules(p.project.as_deref())
                    .map(|s| serde_json::to_value(s).unwrap()))?
            }
            methods::RULES_ADD | methods::RULES_REMOVE => {
                let p: RuleChange = params(req.params)?;
                let add = req.method == methods::RULES_ADD;
                to(d.change_rule(p.project.as_deref(), &p.effect, &p.rule, add)
                    .map(|c| json!({"changed": c})))?
            }
            methods::LEDGER_SUMMARY => serde_json::to_value(d.ledger_summary()).unwrap(),
            other => {
                return Err(Response::err(
                    id,
                    codes::METHOD_NOT_FOUND,
                    format!("unknown method {other}"),
                ));
            }
        })
    }
    .await;
    match res {
        Ok(v) => Response::ok(id, v),
        Err(mut r) => {
            r.id = id;
            r
        }
    }
}

fn wanted(e: &EventEnvelope, agent: &Option<String>) -> bool {
    match agent {
        None => true,
        Some(a) => {
            e.agent_id.as_deref() == Some(a.as_str())
                || e.kind.starts_with("approval.")
                || e.kind == kinds::FILE_CONFLICT
                || e.kind == kinds::TICKET_UPDATED
        }
    }
}

/// Forward events to one connection until it closes (`closed` is cancelled).
fn subscribe(
    d: &Daemon,
    p: Subscribe,
    out: mpsc::UnboundedSender<String>,
    closed: tokio_util::sync::CancellationToken,
) {
    let (backlog, mut rx) = d.0.bus.subscribe(p.after_seq);
    let agent = p.agent_id;
    tokio::spawn(async move {
        for e in backlog {
            if wanted(&e, &agent) && out.send(encode(&Notification::event(e))).is_err() {
                return;
            }
        }
        loop {
            let next = tokio::select! {
                r = rx.recv() => r,
                _ = closed.cancelled() => return,
            };
            match next {
                Ok(e) => {
                    if wanted(&e, &agent) && out.send(encode(&Notification::event(e))).is_err() {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    let e = EventEnvelope {
                        seq: 0,
                        ts: chrono::Local::now().to_rfc3339(),
                        agent_id: None,
                        kind: kinds::LAGGED.into(),
                        data: json!({"missed": n}),
                    };
                    if out.send(encode(&Notification::event(e))).is_err() {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
    });
}

/// Serve one client connection until it closes.
pub async fn handle<S>(d: Daemon, stream: S)
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    d.0.clients.fetch_add(1, Ordering::SeqCst);
    d.touch();
    let (r, mut w) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    // Cancelled when this connection ends, so its subscriptions stop too.
    let closed = tokio_util::sync::CancellationToken::new();
    let writer = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if w.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            let _ = w.flush().await;
        }
    });
    let mut lines = BufReader::new(r).lines();
    loop {
        let line = tokio::select! {
            l = lines.next_line() => l,
            _ = d.0.shutdown.cancelled() => break,
        };
        let Ok(Some(line)) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        d.touch();
        let resp = match serde_json::from_str::<Request>(&line) {
            Ok(req) => {
                tracing::debug!(method = %req.method, id = req.id, "request");
                dispatch(&d, req, &tx, &closed).await
            }
            Err(e) => Response::err(
                0,
                codes::PARSE_ERROR,
                format!("could not parse request: {e}"),
            ),
        };
        if tx.send(encode(&resp)).is_err() {
            break;
        }
    }
    closed.cancel();
    drop(tx);
    // Subscriptions held writer handles; give queued lines a moment, then stop.
    let abort = writer.abort_handle();
    if tokio::time::timeout(std::time::Duration::from_millis(500), writer)
        .await
        .is_err()
    {
        abort.abort();
    }
    d.0.clients.fetch_sub(1, Ordering::SeqCst);
    d.touch();
}

/// Stop when idle for `idle` (no running agents, no pending approvals, no clients).
pub fn spawn_idle_watch(d: Daemon, idle: std::time::Duration) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
                _ = d.0.shutdown.cancelled() => return,
            }
            if d.is_idle() && d.idle_for() >= idle {
                tracing::info!("idle for {:?}; shutting down", d.idle_for());
                d.0.shutdown.cancel();
                return;
            }
        }
    });
}

/// Listen on `endpoint` until shutdown.
#[cfg(unix)]
pub async fn serve(d: Daemon) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let path = d.0.opts.endpoint.clone();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    if path.exists() {
        if tokio::net::UnixStream::connect(&path).await.is_ok() {
            bail!("pigeond is already running at {}", path.display());
        }
        std::fs::remove_file(&path)?;
    }
    let listener = tokio::net::UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    tracing::info!("listening on {}", path.display());
    d.start_scheduler();
    loop {
        tokio::select! {
            r = listener.accept() => {
                let (stream, _) = r?;
                tokio::spawn(handle(d.clone(), stream));
            }
            _ = d.0.shutdown.cancelled() => break,
        }
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[cfg(windows)]
pub async fn serve(d: Daemon) -> Result<()> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let name = d.0.opts.endpoint.display().to_string();
    let mut server = match ServerOptions::new().first_pipe_instance(true).create(&name) {
        Ok(s) => s,
        Err(e) => bail!("pigeond is already running at {name} ({e})"),
    };
    tracing::info!("listening on {name}");
    d.start_scheduler();
    loop {
        tokio::select! {
            r = server.connect() => {
                r?;
                let connected = server;
                server = ServerOptions::new().create(&name)?;
                tokio::spawn(handle(d.clone(), connected));
            }
            _ = d.0.shutdown.cancelled() => break,
        }
    }
    Ok(())
}
