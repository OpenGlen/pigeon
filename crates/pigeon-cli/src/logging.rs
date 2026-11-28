use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

const DEFAULT: &str = "warn,pigeon_core=info,pigeon_providers=info,pigeon_tools=info,pigeon_config=info,pigeon_tui=info,pigeon=info";

/// Log to `<dir>/pigeon.log.YYYY-MM-DD`, never to the terminal.
pub fn init(dir: &Path, level: Option<&str>) -> Option<WorkerGuard> {
    std::fs::create_dir_all(dir).ok()?;
    let appender = tracing_appender::rolling::daily(dir, "pigeon.log");
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let filter = match level {
        Some(l) if !l.contains('=') && !l.contains(',') => EnvFilter::new(format!(
            "warn,pigeon_core={l},pigeon_providers={l},pigeon_tools={l},pigeon_config={l},pigeon_tui={l},pigeon={l}"
        )),
        Some(l) => EnvFilter::try_new(l).unwrap_or_else(|_| EnvFilter::new(DEFAULT)),
        None => EnvFilter::new(DEFAULT),
    };
    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .with_target(true);
    let registry = tracing_subscriber::registry().with(filter).with(file_layer);
    #[cfg(feature = "tokio-console")]
    let registry = registry.with(console_subscriber::spawn());
    let _ = registry.try_init();
    Some(guard)
}
