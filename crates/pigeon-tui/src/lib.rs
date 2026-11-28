//! Pigeon's terminal UI (work in progress).

use std::path::PathBuf;
use std::sync::Arc;

use pigeon_core::{Agent, AgentEvent};
use tokio::sync::mpsc;

pub struct TuiInit {
    pub agent: Agent,
    pub events: mpsc::UnboundedReceiver<AgentEvent>,
    pub runtime: Arc<pigeon_config::Runtime>,
    pub needs_model: bool,
    pub resumed: bool,
    pub open_resume_picker: bool,
    pub read_only: bool,
    pub cwd: PathBuf,
    pub dirs: pigeon_config::Dirs,
}

pub async fn run(_init: TuiInit) -> anyhow::Result<()> {
    anyhow::bail!("the TUI is not built yet; use -p")
}
