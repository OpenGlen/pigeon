//! Manual live check of the real backend: one screenshot, then pointer moves.
//! `cargo run -p pigeon-computer --example live -- <image dir>`

use std::sync::Arc;
use std::time::Duration;

use pigeon_computer::{ComputerTool, Opener, Options};
use pigeon_core::{Tool, ToolCtx};
use serde_json::json;

#[tokio::main]
async fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("image dir"));
    let mut ctx = ToolCtx::new(dir.clone(), Arc::new(pigeon_tools::HostExecutor::new()));
    ctx.images = Arc::new(pigeon_core::ImageStore::new(dir.clone()));
    let open: Opener = Arc::new(pigeon_computer::open_desktop);
    let tool = ComputerTool::new(
        open,
        Options {
            screenshot_after_action: false,
            settle: Duration::from_millis(0),
        },
    );
    let o = tool.call(json!({"action": "screenshot"}), &ctx).await;
    println!("screenshot: error={} {}", o.is_error, o.content);
    for i in &o.images {
        println!("  saved {} ({}x{})", i.path.display(), i.width, i.height);
    }
    if o.is_error {
        return;
    }
    let (w, h) = (o.images[0].width as f64, o.images[0].height as f64);
    for (x, y) in [(w / 2.0, h / 2.0), (w * 0.6, h * 0.6)] {
        let r = tool
            .call(json!({"action": "mouse_move", "coordinate": [x, y]}), &ctx)
            .await;
        println!(
            "mouse_move {x:.0},{y:.0}: error={} {}",
            r.is_error, r.content
        );
        tokio::time::sleep(Duration::from_millis(800)).await;
    }
}
