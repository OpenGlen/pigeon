mod args;
mod commands;
mod headless;
mod logging;
mod mcp;
mod remote;
mod setup;
mod tickets;

use anyhow::Result;
use clap::Parser;

use args::{Args, Cmd};

fn main() {
    let args = Args::parse();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let code = match rt.block_on(real_main(args)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e:#}");
            1
        }
    };
    rt.shutdown_timeout(std::time::Duration::from_millis(200));
    std::process::exit(code);
}

async fn real_main(args: Args) -> Result<i32> {
    let dirs = pigeon_config::Dirs::detect()?;
    let cwd = std::env::current_dir()?;
    let _guard = logging::init(&dirs.logs(), args.log_level.as_deref());

    match &args.command {
        Some(Cmd::Login { provider }) => return commands::login(provider).map(|_| 0),
        Some(Cmd::Logout { provider }) => return commands::logout(provider).map(|_| 0),
        Some(Cmd::Config) => return commands::config(&dirs, &cwd).map(|_| 0),
        Some(Cmd::Doctor) => return commands::doctor(&dirs, &cwd).await.map(|_| 0),
        Some(Cmd::Skills { cmd }) => return commands::skills(&dirs, &cwd, cmd).map(|_| 0),
        Some(Cmd::Memory { cmd }) => return commands::memory(&dirs, &cwd, cmd).map(|_| 0),
        Some(Cmd::Hooks { cmd }) => return commands::hooks(&dirs, &cwd, cmd).await,
        Some(Cmd::Usage { by, days }) => return commands::usage(&dirs, by, *days).map(|_| 0),
        Some(Cmd::Subagents) => return commands::subagents(&dirs, &cwd).map(|_| 0),
        Some(Cmd::Mcp { cmd }) => return mcp::run(cmd, &dirs, &cwd).await,
        Some(Cmd::Lsp { cmd }) => return commands::lsp(cmd, &dirs, &cwd).map(|_| 0),
        Some(Cmd::Inspect { session }) => {
            return commands::inspect(&dirs, &cwd, session).map(|_| 0);
        }
        Some(Cmd::Daemon { cmd }) => return remote::daemon(cmd, &dirs).await,
        Some(Cmd::Sessions { cmd }) => return remote::sessions(cmd, &dirs, &cwd).await,
        Some(Cmd::Approvals { cmd }) => return remote::approvals(cmd).await,
        Some(Cmd::Trust { show, revoke }) => return commands::trust(&dirs, &cwd, *show, *revoke),
        Some(Cmd::Tickets { cmd }) => return tickets::run(cmd, &cwd).await,
        Some(Cmd::Questions { cmd }) => return remote::questions(cmd).await,
        Some(Cmd::Replay { session }) => {
            let path = setup::find_session(&dirs, &cwd, session)?;
            let mut a = args_for_replay(&args);
            a.resume = Some(path.display().to_string());
            let built = setup::build(&a, dirs.clone(), cwd.clone(), true).await?;
            return run_tui(built, dirs, cwd, true, &a).await;
        }
        None => {}
    }

    if let Some(id) = args.attach.clone() {
        return attach(&args, dirs, cwd, &id).await;
    }
    if let Some(task) = args.print.clone() {
        let built = setup::build(&args, dirs, cwd, false).await?;
        return headless::run(built, task, args.output).await;
    }
    let built = setup::build(&args, dirs.clone(), cwd.clone(), true).await?;
    run_tui(built, dirs, cwd, false, &args).await
}

/// `pigeon --attach [AGENT]`: the TUI on an agent in pigeond.
async fn attach(
    args: &Args,
    dirs: pigeon_config::Dirs,
    cwd: std::path::PathBuf,
    id: &str,
) -> Result<i32> {
    use pigeon_protocol::{AgentInfo, AgentStatus, History, methods};
    use serde_json::json;
    let client = std::sync::Arc::new(
        pigeon_client::Client::connect_or_start(&pigeon_protocol::default_endpoint()).await?,
    );
    let (info, history) = if id.is_empty() {
        (None, Vec::new())
    } else {
        let full = remote::resolve_agent(&client, id).await?;
        let agents: Vec<AgentInfo> = client.call(methods::AGENTS_LIST, json!({})).await?;
        let info = agents
            .into_iter()
            .find(|a| a.id == full)
            .ok_or_else(|| anyhow::anyhow!("session {full} went away"))?;
        let h: History = client
            .call(methods::AGENTS_HISTORY, json!({"agent_id": full}))
            .await?;
        (Some(info), h.messages)
    };
    let project = info
        .as_ref()
        .map(|i| std::path::PathBuf::from(&i.project))
        .unwrap_or(cwd);
    let label = info
        .as_ref()
        .map(|i| i.model.clone())
        .or(args.model.clone())
        .unwrap_or_else(|| "default model (pigeond)".into());
    let mode = info.as_ref().map(|i| i.mode.clone()).or(args.mode.clone());
    let built = setup::placeholder(&dirs, &project, &label, history, mode.as_deref())?;
    let remote = pigeon_tui::Remote {
        client,
        agent_id: std::sync::Arc::new(std::sync::Mutex::new(info.as_ref().map(|i| i.id.clone()))),
        project: project.display().to_string(),
        model: args.model.clone(),
        mode: args.mode.clone(),
        tx: built.tx,
    };
    let init = pigeon_tui::TuiInit {
        agent: built.agent,
        events: built.events,
        runtime: built.runtime,
        needs_model: false,
        resumed: info.is_some(),
        open_resume_picker: false,
        read_only: false,
        cwd: project,
        dirs,
        remote: Some(remote),
        remote_busy: info
            .as_ref()
            .is_some_and(|i| matches!(i.status, AgentStatus::Running | AgentStatus::Waiting)),
        todos: info.as_ref().map(|i| i.todos.clone()).unwrap_or_default(),
        mcp: None,
    };
    pigeon_tui::run(init).await?;
    Ok(0)
}

fn args_for_replay(a: &Args) -> Args {
    Args {
        print: None,
        output: a.output,
        model: a.model.clone(),
        mode: Some("plan".into()),
        effort: None,
        continue_: false,
        resume: None,
        attach: None,
        max_turns: None,
        step: false,
        debug_http: false,
        log_level: a.log_level.clone(),
        record: None,
        replay: None,
        command: None,
    }
}

async fn run_tui(
    built: setup::Built,
    dirs: pigeon_config::Dirs,
    cwd: std::path::PathBuf,
    read_only: bool,
    args: &Args,
) -> Result<i32> {
    let open_resume_picker = matches!(args.resume.as_deref(), Some(""));
    let init = pigeon_tui::TuiInit {
        agent: built.agent,
        events: built.events,
        runtime: built.runtime,
        needs_model: built.needs_model,
        resumed: built.resumed,
        open_resume_picker,
        read_only,
        cwd,
        dirs,
        remote: None,
        remote_busy: false,
        todos: Vec::new(),
        mcp: built.mcp,
    };
    pigeon_tui::run(init).await?;
    Ok(0)
}
