//! pigeond: runs Pigeon agents in the background.

use std::path::PathBuf;
use std::time::Duration;

use pigeon_daemon::{Daemon, Options, server};

fn main() {
    let mut endpoint: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--socket" => endpoint = args.next().map(PathBuf::from),
            "--version" | "-V" => {
                println!("pigeond {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                println!("pigeond: runs Pigeon agents in the background.\n\nUsage: pigeond [--socket PATH]\n\nStarted automatically by Pigeon Desktop and `pigeon daemon start`.\nSet PIGEON_SOCKET to change the socket path; [daemon] idle_minutes in config.toml sets the idle exit.");
                return;
            }
            other => {
                eprintln!("pigeond: unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let code = match run(endpoint) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("pigeond: {e:#}");
            tracing::error!("{e:#}");
            1
        }
    };
    std::process::exit(code);
}

#[tokio::main]
async fn run(endpoint: Option<PathBuf>) -> anyhow::Result<()> {
    let dirs = pigeon_config::Dirs::detect()?;
    std::fs::create_dir_all(dirs.logs())?;
    let appender = tracing_appender::rolling::daily(dirs.logs(), "pigeond.log");
    let (writer, _guard) = tracing_appender::non_blocking(appender);
    let filter = tracing_subscriber::EnvFilter::try_from_env("PIGEON_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn,pigeon_daemon=info,pigeon_core=info,pigeon_providers=info,pigeon_tools=info"));
    let _ = tracing_subscriber::fmt().with_writer(writer).with_ansi(false).with_env_filter(filter).try_init();

    let cfg = pigeon_config::load(&dirs, &std::env::current_dir().unwrap_or_else(|_| dirs.data.clone()))
        .map(|l| l.config)
        .unwrap_or_default();
    let idle_minutes = cfg.daemon.idle_minutes.unwrap_or(10);
    let endpoint = endpoint.unwrap_or_else(pigeon_protocol::default_endpoint);
    let d = Daemon::new(Options {
        dirs,
        endpoint,
        idle: (idle_minutes > 0).then(|| Duration::from_secs(idle_minutes * 60)),
        provider_factory: None,
        memory_ledger: false,
    })?;
    tracing::info!(pid = std::process::id(), idle_minutes, "pigeond {} starting", env!("CARGO_PKG_VERSION"));
    if let Some(idle) = d.0.idle_duration() {
        server::spawn_idle_watch(d.clone(), idle);
    }
    let d2 = d.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        d2.0.shutdown.cancel();
    });
    server::serve(d).await?;
    tracing::info!("pigeond stopped");
    Ok(())
}
