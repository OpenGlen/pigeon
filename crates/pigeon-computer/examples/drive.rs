//! Drive the real desktop from the command line (manual checks):
//! `cargo run -p pigeon-computer --example drive -- <dir> '<json action>'...`
//! Takes a screenshot first (coordinates are its pixels), runs the actions,
//! and saves a final screenshot as <dir>/last.png.

use std::sync::Arc;
use std::time::Duration;

use pigeon_computer::{ComputerTool, Opener, Options};
use pigeon_core::{Tool, ToolCtx};

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = std::path::PathBuf::from(&args[0]);
    let mut ctx = ToolCtx::new(dir.clone(), Arc::new(pigeon_tools::HostExecutor::new()));
    ctx.images = Arc::new(pigeon_core::ImageStore::new(dir.join("store")));
    let open: Opener = Arc::new(pigeon_computer::open_desktop);
    let tool = ComputerTool::new(
        open,
        Options {
            screenshot_after_action: false,
            settle: Duration::from_millis(0),
        },
    );
    let first = tool
        .call(serde_json::json!({"action": "screenshot"}), &ctx)
        .await;
    if first.is_error {
        println!("screenshot failed: {}", first.content);
        return;
    }
    for a in &args[1..] {
        let v: serde_json::Value = serde_json::from_str(a).expect("json action");
        let o = tool.call(v, &ctx).await;
        println!("{a}: error={} {}", o.is_error, o.content);
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    let last = tool
        .call(serde_json::json!({"action": "screenshot"}), &ctx)
        .await;
    if let Some(i) = last.images.first() {
        let _ = std::fs::copy(&i.path, dir.join("last.png"));
        println!("saved {}", dir.join("last.png").display());
    }
    let _ = std::fs::remove_dir_all(dir.join("store"));
}
