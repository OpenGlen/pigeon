//! Offscreen snapshots of desktop screens (no window on screen, no pigeond):
//! `SNAPSHOT_DIR=/some/dir cargo test -p pigeon-gui snapshot -- --ignored`
//! renders PNGs there to look at.

use std::sync::Arc;

use gpui::{AppContext, HeadlessAppContext, size};
use serde_json::json;

use crate::state::Store;
use crate::state::timeline::{Item, Timeline};

fn sample_image(dir: &std::path::Path, name: &str, rgb: [u8; 3]) -> std::path::PathBuf {
    let p = dir.join(name);
    image::RgbImage::from_fn(480, 300, |x, y| {
        if (x / 40 + y / 40) % 2 == 0 {
            image::Rgb(rgb)
        } else {
            image::Rgb([240, 240, 240])
        }
    })
    .save(&p)
    .unwrap();
    p
}

fn agent(id: &str, title: &str, computer: Option<&str>) -> pigeon_protocol::AgentInfo {
    let mut v = json!({
        "id": id, "title": title, "project": "/home/user/work/shop", "model": "anthropic:claude-opus-5-5",
        "mode": "accept-edits", "status": "running", "created": "2026-11-28T10:00:00Z", "updated": "2026-11-28T10:05:00Z",
        "steps": 7, "usage": {"input": 12000, "output": 900, "cache_read": 0, "cache_write": 0},
        "cost": 0.12, "context_tokens": 14000, "session_id": "s1", "queued": 0, "recent": []
    });
    if let Some(state) = computer {
        v["computer"] = json!({"state": state, "backend": "Wayland (portal + uinput)", "action": "left_click 640,412"});
    }
    serde_json::from_value(v).expect("sample AgentInfo")
}

fn render(
    name: &str,
    w: f32,
    h: f32,
    build: impl FnOnce(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static,
) {
    let out = std::path::PathBuf::from(
        std::env::var("SNAPSHOT_DIR")
            .unwrap_or_else(|_| std::env::temp_dir().display().to_string()),
    );
    std::fs::create_dir_all(&out).unwrap();
    let text = Arc::new(gpui_wgpu::CosmicTextSystem::new("Inter"));
    let mut cx = HeadlessAppContext::with_platform(
        text,
        Arc::new(gpui_kit::assets::Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::load_fonts(cx);
        crate::theme::apply(cx);
    });
    let win = cx
        .open_window(size(gpui::px(w), gpui::px(h)), move |window, cx| {
            let view = build(window, cx);
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .expect("open headless window");
    // Images load in the background: let real I/O run, then draw again.
    cx.allow_parking();
    for _ in 0..6 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(150));
        let _ = cx.update_window(win.into(), |_, window, _| window.refresh());
    }
    let img = cx.capture_screenshot(win.into()).expect("render to image");
    let path = out.join(format!("{name}.png"));
    img.save(&path).unwrap();
    println!("snapshot {}", path.display());
}

#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_agent_images_and_banner() {
    let dir = std::env::temp_dir().join("pigeon-snapshot-images");
    std::fs::create_dir_all(&dir).unwrap();
    let a = sample_image(&dir, "checkout-bug.png", [220, 60, 60]);
    let b = sample_image(&dir, "expected.png", [60, 120, 220]);
    let c = sample_image(&dir, "draft.png", [60, 170, 90]);
    render("agent-images-banner", 1240.0, 780.0, move |window, cx| {
        let store = cx.new(|_| {
            let mut s = Store::offline();
            s.agents.push(agent("a1", "Fix the checkout button", Some("controlling")));
            let mut tl = Timeline::default();
            tl.loaded = true;
            tl.items.push(Item::User("The pay button is cut off on mobile. Here is what I see and what it should look like:".into()));
            tl.items.push(Item::Images(vec![a.clone(), b.clone()]));
            tl.items.push(Item::Assistant("I'll open the page in the browser and check the layout.".into()));
            s.timelines.insert("a1".into(), tl);
            s
        });
        let view = cx.new(|cx| crate::views::agent::AgentView::new(store, "a1".into(), window, cx));
        view.update(cx, |v, _| v.set_attachments(vec![c.clone()]));
        view.into()
    });
}

#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_board_badges() {
    render("board-badges", 1240.0, 600.0, |window, cx| {
        let store = cx.new(|_| {
            let mut s = Store::offline();
            s.agents
                .push(agent("a1", "Fix the checkout button", Some("controlling")));
            s.agents.push(agent("a2", "Update the docs", None));
            s
        });
        cx.new(|cx| crate::views::board::BoardView::new(store, window, cx))
            .into()
    });
}

fn row(key: &str, tokens: u64, cached: u64) -> pigeon_config::usage::Row {
    pigeon_config::usage::Row {
        key: key.into(),
        calls: tokens / 3000 + 1,
        usage: pigeon_core::Usage {
            input: tokens - cached / 10,
            output: tokens / 20,
            cache_read: cached,
            cache_write: 0,
        },
        tokens,
    }
}

#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_usage() {
    render("usage", 1240.0, 780.0, |_window, cx| {
        let store = cx.new(|_| {
            let mut s = Store::offline();
            s.usage_by_day = (20..=28)
                .map(|d| {
                    row(
                        &format!("2026-11-{d}"),
                        (d as u64 * 7919) % 90_000 + 5_000,
                        40_000,
                    )
                })
                .collect();
            s.usage_by_project = vec![
                row("/home/user/work/shop", 310_000, 900_000),
                row("/home/user/work/blog", 82_000, 100_000),
            ];
            s.usage_by_model = vec![
                row("anthropic:claude-opus-5-5", 260_000, 800_000),
                row("dashscope:qwen-plus", 132_000, 1_000),
            ];
            s
        });
        cx.new(|cx| crate::views::usage::UsageView::new(store, cx))
            .into()
    });
}

#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_memory() {
    render("memory", 1240.0, 600.0, |window, cx| {
        let store = cx.new(|_| {
            let mut s = Store::offline();
            s.memories = vec![
                json!({"scope": "project", "name": "deploy-day", "kind": "project", "description": "Deploys happen on Thursdays after 5pm", "body": "Deploys happen Thursday 5pm.\n**Why:** the ops rota."}),
                json!({"scope": "global", "name": "british-english", "kind": "user", "description": "Always answer in British English", "body": "Always answer in British English."}),
            ];
            s
        });
        let v = cx.new(|cx| crate::views::skills::SkillsView::new(store, window, cx));
        v.update(cx, |v, _| v.show_memory());
        v.into()
    });
}
