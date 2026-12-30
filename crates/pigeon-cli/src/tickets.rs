//! `pigeon tickets`.

use std::path::Path;

use anyhow::{Context, Result, anyhow};
use pigeon_client::Client;
use pigeon_protocol::methods;
use pigeon_protocol::tickets::{Ticket, TicketKind, mark, tree_text, why};
use serde_json::{Value, json};

use crate::args::TicketsCmd;

async fn connect() -> Result<Client> {
    Client::connect_or_start(&pigeon_protocol::default_endpoint()).await
}

/// A newer pigeon talking to an older running service.
fn hint(e: anyhow::Error) -> anyhow::Error {
    if format!("{e:#}").contains("unknown method") {
        e.context("The running service is older than this pigeon. Restart it: pigeon daemon stop")
    } else {
        e
    }
}

async fn list(c: &Client, project: Option<&Path>) -> Result<Vec<Ticket>> {
    c.call(
        methods::TICKETS_LIST,
        json!({"project": project.map(|p| p.display().to_string())}),
    )
    .await
    .map_err(hint)
}

async fn find(c: &Client, cwd: &Path, number: &str) -> Result<(Ticket, Vec<Ticket>)> {
    let n: i64 = number
        .trim_start_matches('#')
        .parse()
        .with_context(|| format!("{number} isn't a ticket number"))?;
    let all = list(c, Some(cwd)).await?;
    let t = all
        .iter()
        .find(|t| t.number == n)
        .cloned()
        .ok_or_else(|| anyhow!("there's no ticket #{n} in this project"))?;
    let tree = all.into_iter().filter(|x| x.root == t.root).collect();
    Ok((t, tree))
}

pub async fn run(cmd: &Option<TicketsCmd>, cwd: &Path) -> Result<i32> {
    let c = connect().await?;
    match cmd {
        None => show_list(&c, Some(cwd), false).await?,
        Some(TicketsCmd::List { all, done }) => show_list(&c, (!all).then_some(cwd), *done).await?,
        Some(TicketsCmd::Show { number }) => {
            let (t, tree) = find(&c, cwd, number).await?;
            println!("{} {}", t.label(), t.title);
            println!("{}", t.lane.title());
            let w = why(&t, &tree);
            if !w.is_empty() {
                println!("{w}");
            }
            for (name, v) in [
                ("Files", t.files.join(", ")),
                ("Done when", t.acceptance.clone()),
            ] {
                if !v.is_empty() {
                    println!("{name}: {v}");
                }
            }
            if !t.body.is_empty() {
                println!("\n{}", t.body);
            }
            let under: Vec<Ticket> = match t.kind {
                TicketKind::Plan => tree,
                _ => tree
                    .into_iter()
                    .filter(|x| x.id == t.id || x.parent == Some(t.id))
                    .collect(),
            };
            println!("\n{}", tree_text(&under).trim_end());
            for r in &t.runs {
                println!(
                    "run {} {} {}",
                    r.started,
                    r.session_id.as_deref().unwrap_or("-"),
                    r.result.as_deref().unwrap_or("working")
                );
            }
        }
        Some(TicketsCmd::Start {
            number,
            accept_edits,
            model,
        }) => {
            let (t, _) = find(&c, cwd, number).await?;
            let mode = if *accept_edits {
                "accept-edits"
            } else {
                "default"
            };
            let t: Ticket = c
                .call(
                    methods::TICKETS_START,
                    json!({"id": t.id, "mode": mode, "model": model}),
                )
                .await
                .map_err(hint)?;
            println!(
                "Started {} {}. `pigeon tickets` shows how it goes, `pigeon approvals` what it asks.",
                t.label(),
                t.title
            );
        }
        Some(TicketsCmd::Pause { number, stop }) => {
            let (t, _) = find(&c, cwd, number).await?;
            let _: Value = c
                .call(methods::TICKETS_PAUSE, json!({"id": t.id, "stop": stop}))
                .await
                .map_err(hint)?;
            println!("Paused {} {}.", t.label(), t.title);
        }
        Some(TicketsCmd::Continue { number }) => {
            let (t, _) = find(&c, cwd, number).await?;
            let a: pigeon_protocol::AgentInfo = c
                .call(methods::TICKETS_CONTINUE, json!({"id": t.id}))
                .await
                .map_err(hint)?;
            println!("{} goes on in session {}.", t.label(), a.id);
        }
        Some(TicketsCmd::Done { number }) => set(&c, cwd, number, "done").await?,
        Some(TicketsCmd::Reopen { number }) => set(&c, cwd, number, "open").await?,
        Some(TicketsCmd::Cancel { number }) => set(&c, cwd, number, "cancelled").await?,
        Some(TicketsCmd::Resolve { number }) => {
            let (t, _) = find(&c, cwd, number).await?;
            let open: Vec<_> = t.open_blockers().collect();
            if open.is_empty() {
                println!("{} has no open blockers.", t.label());
            }
            for b in open {
                let _: Value = c
                    .call(
                        methods::TICKETS_RESOLVE,
                        json!({"blocker": b.id, "resolved": true}),
                    )
                    .await?;
                println!("Resolved: {}", b.text);
            }
        }
    }
    Ok(0)
}

async fn set(c: &Client, cwd: &Path, number: &str, status: &str) -> Result<()> {
    let (t, _) = find(c, cwd, number).await?;
    let t: Ticket = c
        .call(
            methods::TICKETS_UPDATE,
            json!({"id": t.id, "status": status}),
        )
        .await?;
    println!("{} {} {}", mark(&t), t.label(), t.title);
    Ok(())
}

async fn show_list(c: &Client, project: Option<&Path>, done: bool) -> Result<()> {
    let mut all = list(c, project).await?;
    let over: Vec<i64> = all
        .iter()
        .filter(|t| t.kind == TicketKind::Plan && t.status.over())
        .map(|t| t.id)
        .collect();
    if !done {
        all.retain(|t| !over.contains(&t.root));
    }
    if all.is_empty() {
        println!("No open tickets. Plan something in Plan only mode and approve the plan.");
        return Ok(());
    }
    let mut last = String::new();
    for root in all.iter().filter(|t| t.kind == TicketKind::Plan) {
        if project.is_none() && root.project != last {
            last = root.project.clone();
            println!("{last}");
        }
        let tree: Vec<Ticket> = all.iter().filter(|t| t.root == root.id).cloned().collect();
        print!("{}", tree_text(&tree));
    }
    Ok(())
}
