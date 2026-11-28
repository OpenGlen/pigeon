mod args;
mod commands;
mod headless;
mod logging;
mod remote;
mod setup;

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
        Some(Cmd::Sessions) => return commands::sessions(&dirs, &cwd).map(|_| 0),
        Some(Cmd::Inspect { session }) => {
            return commands::inspect(&dirs, &cwd, session).map(|_| 0);
        }
        Some(Cmd::Daemon { cmd }) => return remote::daemon(cmd, &dirs).await,
        Some(Cmd::Agents { cmd }) => return remote::agents(cmd).await,
        Some(Cmd::Approvals { cmd }) => return remote::approvals(cmd).await,
        Some(Cmd::Replay { session }) => {
            let path = setup::find_session(&dirs, &cwd, session)?;
            let mut a = args_for_replay(&args);
            a.resume = Some(path.display().to_string());
            let built = setup::build(&a, dirs.clone(), cwd.clone(), true).await?;
            return run_tui(built, dirs, cwd, true, &a).await;
        }
        None => {}
    }

    if let Some(task) = args.print.clone() {
        let built = setup::build(&args, dirs, cwd, false).await?;
        return headless::run(built, task, args.output).await;
    }
    let built = setup::build(&args, dirs.clone(), cwd.clone(), true).await?;
    run_tui(built, dirs, cwd, false, &args).await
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
    };
    pigeon_tui::run(init).await?;
    Ok(0)
}
