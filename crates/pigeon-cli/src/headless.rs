//! `pigeon -p "task"`: run one request without the TUI.

use std::io::{IsTerminal, Read, Write};

use anyhow::Result;
use pigeon_core::{AgentEvent, StopReason};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::args::Output;
use crate::setup::Built;

pub async fn run(mut built: Built, task: String, output: Output) -> Result<i32> {
    let task = if task == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        s
    } else {
        task
    };
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            c2.cancel();
        }
    });

    let color = std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let (dim, green, red, yellow, reset) = if color {
        ("\x1b[2m", "\x1b[32m", "\x1b[31m", "\x1b[33m", "\x1b[0m")
    } else {
        ("", "", "", "", "")
    };

    let mut events = std::mem::replace(&mut built.events, tokio::sync::mpsc::unbounded_channel().1);
    let printer = tokio::spawn(async move {
        let mut out = std::io::stdout();
        let mut err = std::io::stderr();
        let mut final_text = String::new();
        let mut last_was_text = false;
        while let Some(ev) = events.recv().await {
            match output {
                Output::StreamJson => {
                    let _ = writeln!(out, "{}", ev.to_json());
                    let _ = out.flush();
                    if let AgentEvent::AssistantMessage(m) = &ev {
                        let t = m.text();
                        if !t.is_empty() {
                            final_text = t;
                        }
                    }
                    continue;
                }
                Output::Json => {
                    if let AgentEvent::AssistantMessage(m) = &ev {
                        let t = m.text();
                        if !t.is_empty() {
                            final_text = t;
                        }
                    }
                    if let AgentEvent::Error(e) = &ev {
                        let _ = writeln!(err, "error: {e}");
                    }
                    continue;
                }
                Output::Text => {}
            }
            match ev {
                AgentEvent::TextDelta(t) => {
                    let _ = write!(out, "{t}");
                    let _ = out.flush();
                    last_was_text = true;
                }
                AgentEvent::AssistantMessage(m) => {
                    let t = m.text();
                    if !t.is_empty() {
                        final_text = t;
                    }
                    if last_was_text {
                        let _ = writeln!(out);
                        last_was_text = false;
                    }
                }
                AgentEvent::ToolCallFinished {
                    name,
                    is_error,
                    summary,
                    output: o,
                    ..
                } => {
                    let mark = if is_error {
                        format!("{red}✕{reset}")
                    } else {
                        format!("{green}●{reset}")
                    };
                    let detail = summary.unwrap_or_default();
                    let _ = writeln!(err, "{mark} {name:<10} {dim}{detail}{reset}");
                    if is_error {
                        let first = o.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                        let _ = writeln!(
                            err,
                            "  {dim}{}{reset}",
                            first.chars().take(160).collect::<String>()
                        );
                    }
                }
                AgentEvent::ToolCallStarted { name, summary, .. } => {
                    let _ = writeln!(err, "{dim}→ {name} {summary}{reset}");
                }
                AgentEvent::SubAgent { agent, event, .. } => {
                    if let AgentEvent::ToolCallStarted { name, summary, .. } = event.as_ref() {
                        let _ = writeln!(err, "{dim}  ↳ {agent} → {name} {summary}{reset}");
                    }
                }
                AgentEvent::PermissionDecided { decision, .. }
                    if decision.starts_with("denied") =>
                {
                    let _ = writeln!(err, "  {yellow}{decision}{reset}");
                }
                AgentEvent::Warning(w) => {
                    let _ = writeln!(err, "{yellow}warning:{reset} {w}");
                }
                AgentEvent::Error(e) => {
                    let _ = writeln!(err, "{red}error:{reset} {e}");
                }
                _ => {}
            }
        }
        final_text
    });

    let stop = built.agent.run(task, cancel).await;
    // Background commands end with the run.
    built.agent.ctx.stop_background();
    built.agent.session_end("exit").await;
    let usage = built.agent.usage.clone();
    let session = built.agent.session_id().map(String::from);
    let model = built.agent.config.model_label.clone();
    drop(built);
    let final_text = printer.await.unwrap_or_default();

    if output == Output::Json {
        println!(
            "{}",
            json!({
                "result": final_text,
                "stop": stop.label(),
                "model": model,
                "session_id": session,
                "usage": usage,
            })
        );
    }
    Ok(match stop {
        StopReason::EndTurn | StopReason::MaxTokens => 0,
        StopReason::Refusal => 2,
        StopReason::MaxTurns => 3,
        StopReason::Cancelled => 130,
        _ => 1,
    })
}
