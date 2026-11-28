//! pigeond: runs Pigeon agents in the background.

use std::path::PathBuf;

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
                println!(
                    "pigeond: runs Pigeon agents in the background.\n\nUsage: pigeond [--socket PATH]\n\nStarted automatically by Pigeon Desktop and `pigeon daemon start`.\nSet PIGEON_SOCKET to change the socket path; [daemon] idle_minutes in config.toml sets the idle exit."
                );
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
    pigeon_daemon::run_foreground(endpoint).await
}
