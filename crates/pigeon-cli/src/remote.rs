//! `pigeon daemon|agents|approvals`: talk to the background service.

use std::io::{IsTerminal, Write};

use anyhow::{Result, anyhow, bail};
use pigeon_client::Client;
use pigeon_protocol::{
    AgentInfo, AgentStatus, Answer, AnswerApproval, ApprovalInfo, CreateAgent, DaemonStatus,
    EventEnvelope, History, SendMessage, Subscribe, kinds, methods,
};
use serde_json::{Value, json};

use crate::args::{AnswerArg, ApprovalsCmd, DaemonCmd, SessionsCmd};

struct Style {
    dim: &'static str,
    green: &'static str,
    yellow: &'static str,
    red: &'static str,
    blue: &'static str,
    bold: &'static str,
    reset: &'static str,
}

fn style() -> Style {
    if std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        Style {
            dim: "\x1b[2m",
            green: "\x1b[32m",
            yellow: "\x1b[33m",
            red: "\x1b[31m",
            blue: "\x1b[34m",
            bold: "\x1b[1m",
            reset: "\x1b[0m",
        }
    } else {
        Style {
            dim: "",
            green: "",
            yellow: "",
            red: "",
            blue: "",
            bold: "",
            reset: "",
        }
    }
}

fn status_mark(s: AgentStatus, st: &Style) -> String {
    let (c, w) = match s {
        AgentStatus::Running => (st.blue, "running"),
        AgentStatus::Waiting => (st.yellow, "waiting"),
        AgentStatus::Done => (st.green, "done"),
        AgentStatus::Stopped => (st.red, "stopped"),
        AgentStatus::Failed => (st.red, "failed"),
    };
    format!("{c}● {w:<7}{}", st.reset)
}

async fn connect(start: bool) -> Result<Client> {
    let ep = pigeon_protocol::default_endpoint();
    if start {
        Client::connect_or_start(&ep).await
    } else {
        Client::connect(&ep).await
    }
}

pub async fn resolve_agent(c: &Client, prefix: &str) -> Result<String> {
    let agents: Vec<AgentInfo> = c.call(methods::AGENTS_LIST, json!({})).await?;
    let hits: Vec<&AgentInfo> = agents.iter().filter(|a| a.id.starts_with(prefix)).collect();
    match hits.as_slice() {
        [one] => Ok(one.id.clone()),
        [] => bail!("no running session id starts with {prefix} (`pigeon sessions` lists them)"),
        _ => bail!(
            "{prefix} matches {} sessions; use more characters",
            hits.len()
        ),
    }
}

async fn resolve_approval(c: &Client, prefix: &str) -> Result<String> {
    let list: Vec<ApprovalInfo> = c.call(methods::APPROVALS_LIST, json!({})).await?;
    let hits: Vec<&ApprovalInfo> = list.iter().filter(|a| a.id.starts_with(prefix)).collect();
    match hits.as_slice() {
        [one] => Ok(one.id.clone()),
        [] => bail!("no waiting approval starts with {prefix}"),
        _ => bail!("{prefix} matches several approvals; use more characters"),
    }
}

pub async fn daemon(cmd: &DaemonCmd, dirs: &pigeon_config::Dirs) -> Result<i32> {
    let st = style();
    match cmd {
        DaemonCmd::Run { socket } => {
            pigeon_daemon::run_foreground(socket.clone()).await?;
            Ok(0)
        }
        DaemonCmd::Start => {
            let c = connect(true).await?;
            let s: DaemonStatus = c.call(methods::DAEMON_STATUS, json!({})).await?;
            println!(
                "pigeond {} is running (pid {}) at {}",
                s.version, s.pid, s.endpoint
            );
            Ok(0)
        }
        DaemonCmd::Status => match connect(false).await {
            Ok(c) => {
                let s: DaemonStatus = c.call(methods::DAEMON_STATUS, json!({})).await?;
                println!(
                    "{}pigeond {}{} running · pid {} · since {}",
                    st.bold, s.version, st.reset, s.pid, s.started
                );
                println!("socket   {}", s.endpoint);
                println!(
                    "sessions {} ({} running, {} waiting)",
                    s.agents, s.running, s.waiting
                );
                println!("clients  {}", s.clients.saturating_sub(1));
                let dirs = pigeon_config::Dirs::detect()?;
                let today: u64 =
                    pigeon_config::usage::report(&pigeon_config::usage::usage_dir(&dirs), 1, "day")
                        .iter()
                        .map(|r| r.tokens)
                        .sum();
                println!("tokens   {} today", pigeon_core::budget::human(today));
                Ok(0)
            }
            Err(_) => {
                println!(
                    "pigeond is not running. `pigeon daemon start` starts it; Pigeon Desktop starts it on its own."
                );
                Ok(3)
            }
        },
        DaemonCmd::Stop => match connect(false).await {
            Ok(c) => {
                let _: Value = c.call(methods::DAEMON_SHUTDOWN, json!({})).await?;
                println!("pigeond is stopping.");
                Ok(0)
            }
            Err(_) => {
                println!("pigeond is not running.");
                Ok(0)
            }
        },
        DaemonCmd::Logs { lines } => {
            let mut files: Vec<_> = std::fs::read_dir(dirs.logs())?
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with("pigeond.log"))
                })
                .collect();
            files.sort();
            let Some(last) = files.last() else {
                println!("No pigeond log yet in {}", dirs.logs().display());
                return Ok(0);
            };
            let text = std::fs::read_to_string(last)?;
            let all: Vec<&str> = text.lines().collect();
            for l in &all[all.len().saturating_sub(*lines)..] {
                println!("{l}");
            }
            println!("{}({}){}", st.dim, last.display(), st.reset);
            Ok(0)
        }
    }
}

fn print_agents(agents: &[AgentInfo]) {
    let st = style();
    if agents.is_empty() {
        println!("No running sessions. Start one with: pigeon sessions new \"<task>\"");
        return;
    }
    for a in agents {
        let project = std::path::Path::new(&a.project)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let cost = format!(
            "{} tokens",
            pigeon_core::budget::human(pigeon_core::budget::weighted(&a.usage))
        );
        println!(
            "{}  {}  {:<40} {}{} · {} · {} steps · {}{}",
            &a.id[..8.min(a.id.len())],
            status_mark(a.status, &st),
            a.title.chars().take(40).collect::<String>(),
            st.dim,
            project,
            a.model,
            a.steps,
            cost,
            st.reset
        );
        if let Some(step) = a.recent.last() {
            println!(
                "            {}last: {} {}{}",
                st.dim,
                step.tool,
                step.summary.chars().take(60).collect::<String>(),
                st.reset
            );
        }
    }
}

fn print_questions(list: &[pigeon_protocol::QuestionInfo]) {
    let st = style();
    if list.is_empty() {
        println!("No questions waiting.");
        return;
    }
    for q in list {
        println!(
            "{}{}{}  {}  {}· {}{}",
            st.yellow,
            &q.id[..8.min(q.id.len())],
            st.reset,
            q.question.question,
            st.dim,
            q.agent_title,
            st.reset
        );
        for (i, o) in q.question.options.iter().enumerate() {
            let desc = if o.description.is_empty() {
                String::new()
            } else {
                format!("  {}{}{}", st.dim, o.description, st.reset)
            };
            println!("    {}. {}{desc}", i + 1, o.label);
        }
    }
    println!(
        "{}Answer with: pigeon questions answer <id> <number|label|your own words>{}",
        st.dim, st.reset
    );
}

/// Turn what was typed into a reply: option numbers ("1" or "1,3"), an option label, or free text.
pub fn parse_question_answer(q: &pigeon_core::Question, text: &str) -> pigeon_core::QuestionReply {
    use pigeon_core::QuestionReply;
    let t = text.trim();
    let nums: Option<Vec<usize>> = t
        .split(',')
        .map(|p| p.trim().parse::<usize>().ok())
        .collect();
    if let Some(nums) =
        nums.filter(|n| !n.is_empty() && n.iter().all(|i| (1..=q.options.len()).contains(i)))
    {
        let take = if q.multi_select { nums.len() } else { 1 };
        return QuestionReply::Chosen {
            labels: nums
                .iter()
                .take(take)
                .map(|i| q.options[i - 1].label.clone())
                .collect(),
        };
    }
    if let Some(o) = q.options.iter().find(|o| o.label.eq_ignore_ascii_case(t)) {
        return QuestionReply::Chosen {
            labels: vec![o.label.clone()],
        };
    }
    QuestionReply::Other {
        text: t.to_string(),
    }
}

pub async fn questions(cmd: &Option<crate::args::QuestionsCmd>) -> Result<i32> {
    use crate::args::QuestionsCmd;
    let c = connect(false)
        .await
        .map_err(|_| anyhow!("pigeond is not running (`pigeon daemon start`)"))?;
    let list: Vec<pigeon_protocol::QuestionInfo> =
        c.call(methods::QUESTIONS_LIST, json!({})).await?;
    let find = |prefix: &str| -> Result<pigeon_protocol::QuestionInfo> {
        let hits: Vec<_> = list.iter().filter(|q| q.id.starts_with(prefix)).collect();
        match hits.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(anyhow!("no waiting question starts with {prefix}")),
            _ => Err(anyhow!(
                "{prefix} matches several questions; use more characters"
            )),
        }
    };
    let (id, reply) = match cmd.as_ref().unwrap_or(&QuestionsCmd::List) {
        QuestionsCmd::List => {
            print_questions(&list);
            return Ok(0);
        }
        QuestionsCmd::Answer { id, answer } => {
            let q = find(id)?;
            let text = answer.join(" ");
            if text.trim().is_empty() {
                bail!("give an option number, a label or your own answer");
            }
            (q.id.clone(), parse_question_answer(&q.question, &text))
        }
        QuestionsCmd::Dismiss { id } => (find(id)?.id, pigeon_core::QuestionReply::Dismissed),
    };
    let _: Value = c
        .call(
            methods::QUESTIONS_ANSWER,
            pigeon_protocol::AnswerQuestion {
                question_id: id,
                reply: reply.clone(),
            },
        )
        .await?;
    println!("Answered: {}", reply.display());
    Ok(0)
}

fn print_approvals(list: &[ApprovalInfo]) {
    let st = style();
    if list.is_empty() {
        println!("Nothing waiting for approval.");
        return;
    }
    for a in list {
        println!(
            "{}{}{}  {} {}  {}· {}{}",
            st.yellow,
            &a.id[..8.min(a.id.len())],
            st.reset,
            a.request.tool,
            a.request.summary,
            st.dim,
            a.agent_title,
            st.reset
        );
    }
    println!(
        "{}Answer with: pigeon approvals answer <id> once|project|global|deny [--note \"…\"]{}",
        st.dim, st.reset
    );
}

/// Print one event as a line; returns the agent status when it changed.
fn print_event(e: &EventEnvelope, titles: &std::collections::HashMap<String, String>) {
    let st = style();
    let who = e
        .agent_id
        .as_ref()
        .and_then(|id| titles.get(id))
        .map(|t| t.chars().take(24).collect::<String>())
        .unwrap_or_default();
    let tag = format!("{}{:<24}{} ", st.dim, who, st.reset);
    match e.kind.as_str() {
        kinds::AGENT => {
            let d = &e.data;
            match d["type"].as_str().unwrap_or("") {
                "assistant_message" => {
                    let text: String = d["message"]["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|b| b["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !text.trim().is_empty() {
                        println!("{tag}{}", text.trim().replace('\n', &format!("\n{tag}")));
                    }
                }
                "tool_call_started" => println!(
                    "{tag}{}→ {} {}{}",
                    st.dim,
                    d["name"].as_str().unwrap_or(""),
                    d["summary"].as_str().unwrap_or(""),
                    st.reset
                ),
                "tool_call_finished" => {
                    let err = d["is_error"].as_bool().unwrap_or(false);
                    let mark = if err {
                        format!("{}✕{}", st.red, st.reset)
                    } else {
                        format!("{}●{}", st.green, st.reset)
                    };
                    println!(
                        "{tag}{mark} {} {}{}{}",
                        d["name"].as_str().unwrap_or(""),
                        st.dim,
                        d["summary"].as_str().unwrap_or(""),
                        st.reset
                    );
                }
                "warning" => println!(
                    "{tag}{}warning:{} {}",
                    st.yellow,
                    st.reset,
                    d["message"].as_str().unwrap_or("")
                ),
                "error" => println!(
                    "{tag}{}error:{} {}",
                    st.red,
                    st.reset,
                    d["message"].as_str().unwrap_or("")
                ),
                _ => {}
            }
        }
        kinds::APPROVAL_ADDED => {
            let id = e.data["id"].as_str().unwrap_or("");
            println!(
                "{tag}{}? approval {}{}: {} {}",
                st.yellow,
                &id[..8.min(id.len())],
                st.reset,
                e.data["request"]["tool"].as_str().unwrap_or(""),
                e.data["request"]["summary"].as_str().unwrap_or("")
            );
        }
        kinds::QUESTION_ADDED => {
            let id = e.data["id"].as_str().unwrap_or("");
            println!(
                "{tag}{}? question {}{}: {}",
                st.yellow,
                &id[..8.min(id.len())],
                st.reset,
                e.data["question"]["question"].as_str().unwrap_or("")
            );
        }
        kinds::QUESTION_RESOLVED => println!(
            "{tag}{}answered: {}{}",
            st.dim,
            e.data["answer"].as_str().unwrap_or(""),
            st.reset
        ),
        kinds::APPROVAL_RESOLVED => println!(
            "{tag}{}approval {}{}",
            st.dim,
            e.data["answer"].as_str().unwrap_or(""),
            st.reset
        ),
        kinds::AGENT_CREATED => println!("{tag}{}created{}", st.dim, st.reset),
        kinds::FILE_CONFLICT => println!(
            "{tag}{}two sessions edited {}{}",
            st.yellow,
            e.data["path"].as_str().unwrap_or(""),
            st.reset
        ),
        kinds::LAGGED => println!("{}(missed {} events){}", st.dim, e.data["missed"], st.reset),
        _ => {}
    }
}

async fn ask_in_terminal(info: &ApprovalInfo) -> Option<(Answer, Option<String>)> {
    if !std::io::stdin().is_terminal() {
        return None;
    }
    let prompt = format!(
        "Allow {} {}?  [y] once  [p] always in this project  [g] always everywhere  [n] deny: ",
        info.request.tool, info.request.summary
    );
    tokio::task::spawn_blocking(move || {
        print!("{prompt}");
        let _ = std::io::stdout().flush();
        let mut s = String::new();
        std::io::stdin().read_line(&mut s).ok()?;
        Some(match s.trim().to_lowercase().as_str() {
            "y" | "yes" | "" => (Answer::AllowOnce, None),
            "p" => (Answer::AllowProject, None),
            "g" => (Answer::AllowGlobal, None),
            _ => {
                print!("Note for the session (optional): ");
                let _ = std::io::stdout().flush();
                let mut n = String::new();
                let _ = std::io::stdin().read_line(&mut n);
                (
                    Answer::Deny,
                    Some(n.trim().to_string()).filter(|n| !n.is_empty()),
                )
            }
        })
    })
    .await
    .ok()
    .flatten()
}

/// Ask an agent's question at the terminal; `None` when stdin isn't a terminal.
async fn question_in_terminal(
    info: &pigeon_protocol::QuestionInfo,
) -> Option<pigeon_core::QuestionReply> {
    if !std::io::stdin().is_terminal() {
        return None;
    }
    let q = info.question.clone();
    tokio::task::spawn_blocking(move || {
        for (i, o) in q.options.iter().enumerate() {
            println!(
                "  {}. {}{}",
                i + 1,
                o.label,
                if o.description.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", o.description)
                }
            );
        }
        print!(
            "{} (number{}, or type your answer; empty dismisses): ",
            q.question,
            if q.multi_select { "s like 1,3" } else { "" }
        );
        let _ = std::io::stdout().flush();
        let mut s = String::new();
        std::io::stdin().read_line(&mut s).ok()?;
        Some(if s.trim().is_empty() {
            pigeon_core::QuestionReply::Dismissed
        } else {
            parse_question_answer(&q, &s)
        })
    })
    .await
    .ok()
    .flatten()
}

/// Follow events until the agent finishes (when `until_done`), or forever.
async fn watch(c: &Client, agent: Option<String>, until_done: bool) -> Result<i32> {
    let agents: Vec<AgentInfo> = c.call(methods::AGENTS_LIST, json!({})).await?;
    let mut titles: std::collections::HashMap<String, String> = agents
        .iter()
        .map(|a| (a.id.clone(), a.title.clone()))
        .collect();
    let mut rx = c
        .subscribe(Subscribe {
            after_seq: None,
            agent_id: agent.clone(),
        })
        .await?;
    // Approvals that were already waiting.
    if until_done {
        let waiting: Vec<ApprovalInfo> = c.call(methods::APPROVALS_LIST, json!({})).await?;
        for w in waiting
            .iter()
            .filter(|w| Some(&w.agent_id) == agent.as_ref())
        {
            if let Some((a, note)) = ask_in_terminal(w).await {
                let _: Value = c
                    .call(
                        methods::APPROVALS_ANSWER,
                        AnswerApproval {
                            approval_id: w.id.clone(),
                            answer: a,
                            note,
                        },
                    )
                    .await?;
            }
        }
    }
    loop {
        let e = tokio::select! {
            e = rx.recv() => match e { Some(e) => e, None => bail!("lost the connection to pigeond") },
            _ = tokio::signal::ctrl_c() => return Ok(130),
        };
        if e.kind == kinds::AGENT_CREATED
            && let (Some(id), Some(t)) = (&e.agent_id, e.data["title"].as_str())
        {
            titles.insert(id.clone(), t.to_string());
        }
        print_event(&e, &titles);
        if e.kind == kinds::QUESTION_ADDED && until_done {
            let info: pigeon_protocol::QuestionInfo = serde_json::from_value(e.data.clone())?;
            if Some(&info.agent_id) == agent.as_ref() {
                match question_in_terminal(&info).await {
                    Some(reply) => {
                        let r: Result<Value> = c
                            .call(
                                methods::QUESTIONS_ANSWER,
                                pigeon_protocol::AnswerQuestion {
                                    question_id: info.id,
                                    reply,
                                },
                            )
                            .await;
                        if let Err(err) = r {
                            println!("{err}");
                        }
                    }
                    None => println!(
                        "  answer from another terminal: pigeon questions answer {} <number|text>",
                        &info.id[..8.min(info.id.len())]
                    ),
                }
            }
        }
        if e.kind == kinds::APPROVAL_ADDED && until_done {
            let info: ApprovalInfo = serde_json::from_value(e.data.clone())?;
            if Some(&info.agent_id) == agent.as_ref() {
                if let Some((a, note)) = ask_in_terminal(&info).await {
                    let r: Result<Value> = c
                        .call(
                            methods::APPROVALS_ANSWER,
                            AnswerApproval {
                                approval_id: info.id,
                                answer: a,
                                note,
                            },
                        )
                        .await;
                    if let Err(err) = r {
                        println!("{err}");
                    }
                } else {
                    println!(
                        "  answer from another terminal: pigeon approvals answer {} once|deny",
                        &info.id[..8.min(info.id.len())]
                    );
                }
            }
        }
        if until_done && e.kind == kinds::AGENT_UPDATED && e.agent_id == agent {
            let status: AgentStatus = serde_json::from_value(e.data["status"].clone())?;
            if !status.is_active() {
                let st = style();
                println!("{}", status_mark(status, &st));
                return Ok(if status == AgentStatus::Done { 0 } else { 1 });
            }
        }
    }
}

pub async fn sessions(
    cmd: &Option<SessionsCmd>,
    dirs: &pigeon_config::Dirs,
    cwd: &std::path::Path,
) -> Result<i32> {
    match cmd.as_ref().unwrap_or(&SessionsCmd::List) {
        SessionsCmd::List => {
            let st = style();
            match connect(false).await {
                Ok(c) => {
                    let a: Vec<AgentInfo> = c.call(methods::AGENTS_LIST, json!({})).await?;
                    println!("{}Running{}", st.bold, st.reset);
                    print_agents(&a);
                }
                Err(_) => println!(
                    "{}The background service isn't running, so no sessions are running (`pigeon daemon start`).{}",
                    st.dim, st.reset
                ),
            }
            println!("\n{}Saved here{}", st.bold, st.reset);
            crate::commands::sessions(dirs, cwd)?;
            Ok(0)
        }
        SessionsCmd::Saved => crate::commands::sessions(dirs, cwd).map(|_| 0),
        SessionsCmd::New {
            prompt,
            project,
            model,
            mode,
            title,
            watch: follow,
        } => {
            let c = connect(true).await?;
            let project = project.clone().unwrap_or(std::env::current_dir()?);
            let info: AgentInfo = c
                .call(
                    methods::AGENTS_CREATE,
                    CreateAgent {
                        project: project.display().to_string(),
                        prompt: Some(prompt.clone()),
                        model: model.clone(),
                        mode: mode.clone(),
                        title: title.clone(),
                    },
                )
                .await?;
            println!(
                "Started session {} ({}) on {}",
                &info.id[..8],
                info.model,
                info.project
            );
            if *follow {
                return watch(&c, Some(info.id), true).await;
            }
            println!("Follow it with: pigeon sessions watch {}", &info.id[..8]);
            Ok(0)
        }
        SessionsCmd::Send { id, text, images } => {
            let c = connect(false).await?;
            let id = resolve_agent(&c, id).await?;
            let _: Value = c
                .call(
                    methods::AGENTS_SEND,
                    SendMessage {
                        agent_id: id,
                        text: text.clone(),
                        images: images
                            .iter()
                            .map(|p| pigeon_protocol::ImageInput {
                                path: Some(
                                    std::fs::canonicalize(p)
                                        .unwrap_or_else(|_| p.clone())
                                        .display()
                                        .to_string(),
                                ),
                                data: None,
                            })
                            .collect(),
                    },
                )
                .await?;
            println!("Sent.");
            Ok(0)
        }
        SessionsCmd::Stop { id } => {
            let c = connect(false).await?;
            let id = resolve_agent(&c, id).await?;
            let _: Value = c
                .call(methods::AGENTS_STOP, json!({"agent_id": id}))
                .await?;
            println!("Stopping.");
            Ok(0)
        }
        SessionsCmd::Archive { id } => {
            let c = connect(false).await?;
            let id = resolve_agent(&c, id).await?;
            let _: Value = c
                .call(methods::AGENTS_ARCHIVE, json!({"agent_id": id}))
                .await?;
            println!("Archived. Its session stays saved (`pigeon sessions`).");
            Ok(0)
        }
        SessionsCmd::History { id } => {
            let c = connect(false).await?;
            let id = resolve_agent(&c, id).await?;
            let h: History = c
                .call(methods::AGENTS_HISTORY, json!({"agent_id": id}))
                .await?;
            for m in &h.messages {
                for b in &m.content {
                    match b {
                        pigeon_core::Block::Notice { text } => {
                            println!("  ! {}", text.lines().next().unwrap_or(""))
                        }
                        pigeon_core::Block::Text { text } => {
                            println!("{:?}: {}", m.role, text.trim())
                        }
                        pigeon_core::Block::ToolCall { name, input, .. } => {
                            println!("  → {name} {input}")
                        }
                        pigeon_core::Block::ToolResult {
                            output, is_error, ..
                        } => {
                            println!(
                                "  {} {}",
                                if *is_error { "✕" } else { "←" },
                                output.lines().next().unwrap_or("")
                            )
                        }
                        pigeon_core::Block::Opaque { .. } => {}
                        pigeon_core::Block::Image(i) => {
                            println!("  [{}] {}", i.label(), i.path.display())
                        }
                    }
                }
            }
            Ok(0)
        }
        SessionsCmd::Watch { id } => {
            let c = connect(false).await?;
            let id = match id {
                Some(p) => Some(resolve_agent(&c, p).await?),
                None => None,
            };
            let until = id.is_some();
            watch(&c, id, until).await
        }
        SessionsCmd::Model { id, model } => {
            let c = connect(false).await?;
            let id = resolve_agent(&c, id).await?;
            let i: AgentInfo = c
                .call(
                    methods::AGENTS_SET_MODEL,
                    json!({"agent_id": id, "model": model}),
                )
                .await?;
            println!("Model: {}", i.model);
            Ok(0)
        }
        SessionsCmd::Mode { id, mode } => {
            let c = connect(false).await?;
            let id = resolve_agent(&c, id).await?;
            let i: AgentInfo = c
                .call(
                    methods::AGENTS_SET_MODE,
                    json!({"agent_id": id, "mode": mode}),
                )
                .await?;
            println!("Mode: {}", i.mode);
            Ok(0)
        }
    }
}

pub async fn approvals(cmd: &Option<ApprovalsCmd>) -> Result<i32> {
    let c = connect(false)
        .await
        .map_err(|_| anyhow!("pigeond is not running (`pigeon daemon start`)"))?;
    match cmd.as_ref().unwrap_or(&ApprovalsCmd::List) {
        ApprovalsCmd::List => {
            let l: Vec<ApprovalInfo> = c.call(methods::APPROVALS_LIST, json!({})).await?;
            print_approvals(&l);
            let q: Vec<pigeon_protocol::QuestionInfo> =
                c.call(methods::QUESTIONS_LIST, json!({})).await?;
            if !q.is_empty() {
                println!();
                print_questions(&q);
            }
            Ok(0)
        }
        ApprovalsCmd::Answer { id, answer, note } => {
            let id = resolve_approval(&c, id).await?;
            let answer = match answer {
                AnswerArg::Once => Answer::AllowOnce,
                AnswerArg::Project => Answer::AllowProject,
                AnswerArg::Global => Answer::AllowGlobal,
                AnswerArg::Deny => Answer::Deny,
            };
            let _: Value = c
                .call(
                    methods::APPROVALS_ANSWER,
                    AnswerApproval {
                        approval_id: id,
                        answer,
                        note: note.clone(),
                    },
                )
                .await?;
            println!("Done.");
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pigeon_core::{Question, QuestionOption, QuestionReply};

    #[test]
    fn typed_answers() {
        let opt = |l: &str| QuestionOption {
            label: l.into(),
            description: String::new(),
        };
        let mut q = Question {
            id: "q".into(),
            question: "?".into(),
            options: vec![opt("SQLite"), opt("Postgres")],
            multi_select: false,
        };
        assert_eq!(
            parse_question_answer(&q, "2"),
            QuestionReply::Chosen {
                labels: vec!["Postgres".into()]
            }
        );
        assert_eq!(
            parse_question_answer(&q, "postgres"),
            QuestionReply::Chosen {
                labels: vec!["Postgres".into()]
            }
        );
        assert_eq!(
            parse_question_answer(&q, "3"),
            QuestionReply::Other { text: "3".into() }
        );
        assert_eq!(
            parse_question_answer(&q, "use both"),
            QuestionReply::Other {
                text: "use both".into()
            }
        );
        q.multi_select = true;
        assert_eq!(
            parse_question_answer(&q, "1, 2"),
            QuestionReply::Chosen {
                labels: vec!["SQLite".into(), "Postgres".into()]
            }
        );
    }
}
