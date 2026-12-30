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
    render_after(name, w, h, build, |_, _| {});
}

/// Like `render`, with something done to the window before the picture.
fn render_after(
    name: &str,
    w: f32,
    h: f32,
    build: impl FnOnce(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static,
    act: impl FnOnce(&mut gpui::Window, &mut gpui::App) + 'static,
) {
    render_steps(name, w, h, build, vec![Box::new(act)]);
}

type Step = Box<dyn FnOnce(&mut gpui::Window, &mut gpui::App)>;

/// Several steps, with time for each to take effect before the next.
fn render_steps(
    name: &str,
    w: f32,
    h: f32,
    build: impl FnOnce(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static,
    steps: Vec<Step>,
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
    for step in steps {
        cx.update_window(win.into(), |_, window, cx| step(window, cx))
            .unwrap();
        for _ in 0..4 {
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(60));
            // Menus fade in: let their animation finish.
            cx.advance_clock(std::time::Duration::from_millis(300));
            let _ = cx.update_window(win.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                window.simulate_next_frame(cx);
            });
        }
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
        view.update(cx, |v, cx| {
            v.composer()
                .update(cx, |b, _| b.set_attachments(vec![c.clone()]))
        });
        view.into()
    });
}

#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_shell_sessions() {
    render("shell-sessions", 1280.0, 800.0, |window, cx| {
        let store = cx.new(|_| {
            let mut s = Store::offline();
            let mut a = agent("a1", "Fix the checkout button", Some("controlling"));
            a.project = "/home/user/work/shop".into();
            let mut b = agent("a2", "Upgrade payment SDK", None);
            b.project = "/home/user/work/shop".into();
            b.status = pigeon_protocol::AgentStatus::Waiting;
            let mut c = agent("a3", "Explain the parser", None);
            c.project = "/home/user/work/pigeon".into();
            c.status = pigeon_protocol::AgentStatus::Done;
            s.agents = vec![a, b, c];
            let sess = |id: &str, project: &str, title: &str| -> pigeon_protocol::SessionSummary {
                serde_json::from_value(json!({"id": id, "project": project, "path": format!("/tmp/{id}.jsonl"), "title": title, "turns": 3, "model": "x", "modified": "2026-11-27T10:00:00Z"})).unwrap()
            };
            s.sessions = vec![
                sess("s1", "/home/user/work/shop", "Add order export"),
                sess("s2", "/home/user/work/shop", "Migrate to Postgres 17"),
                sess("s3", "/home/user/work/trademe", "Backtest the XAUUSD strategy"),
            ];
            s
        });
        let shell = cx.new(|cx| crate::views::shell::Shell::with_store(store, window, cx));
        if std::env::var("SNAP_HOME").is_err() {
            shell.update(cx, |s, cx| s.open_agent("a1".into(), window, cx));
        }
        shell.into()
    });
}

#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_subagent_panel() {
    use crate::state::timeline::{ToolEntry, ToolState};
    render("subagent-panel", 1280.0, 800.0, |window, cx| {
        let step = |id: &str, name: &str, summary: &str, state: ToolState| ToolEntry {
            id: id.into(),
            name: name.into(),
            summary: summary.into(),
            state,
            result: Some("ok".into()),
            output: String::new(),
            preview: None,
            ms: Some(120),
            children: vec![],
        };
        let mut task = step(
            "t1",
            "task",
            "explore · Check the payment form styles",
            ToolState::Running,
        );
        task.children = vec![
            step("c1", "grep", "\"pay-button\" in src/", ToolState::Done),
            step(
                "c2",
                "read_file",
                "src/checkout/PayForm.tsx",
                ToolState::Done,
            ),
            step(
                "c3",
                "read_file",
                "src/styles/checkout.css",
                ToolState::Running,
            ),
        ];
        let mut done = step(
            "t2",
            "task",
            "explore · Find where the checkout layout is defined",
            ToolState::Done,
        );
        done.children = vec![step("d1", "glob", "src/**/*.tsx", ToolState::Done)];
        let store = cx.new(|_| {
            let mut s = Store::offline();
            s.agents.push(agent("a1", "Fix the checkout button", None));
            let mut tl = Timeline::default();
            tl.loaded = true;
            tl.items.push(Item::User(
                "The pay button is cut off on mobile. Find the cause and fix it.".into(),
            ));
            tl.items.push(Item::Tool(done));
            tl.items.push(Item::Tool(task));
            s.timelines.insert("a1".into(), tl);
            s
        });
        let view = cx.new(|cx| crate::views::agent::AgentView::new(store, "a1".into(), window, cx));
        view.update(cx, |v, cx| {
            v.open_sub_panel("t1");
            if std::env::var("SNAP_MODE").is_ok() {
                v.composer().update(cx, |b, _| b.open_mode_menu());
            }
        });
        view.into()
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

#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_settings_usage() {
    render("settings-usage", 1280.0, 800.0, |window, cx| {
        let store = cx.new(|_| {
            let mut s = Store::offline();
            s.summary.model_calls_today = 7;
            s.summary.tool_calls_today = 2;
            s.summary.tokens_today = 46_000;
            s.usage_by_day = vec![
                row("2026-11-27", 38_000, 9_000),
                row("2026-11-28", 46_000, 20_000),
            ];
            s.usage_by_model = vec![row("dashscope:qwen-plus", 84_000, 1_000)];
            s
        });
        let v = cx.new(|cx| crate::views::settings::SettingsView::new(store, window, cx));
        v.update(cx, |v, cx| {
            v.show(crate::views::settings::Section::Usage, cx)
        });
        v.into()
    });
}

fn click(window: &mut gpui::Window, cx: &mut gpui::App, x: f32, y: f32) {
    let position = gpui::point(gpui::px(x), gpui::px(y));
    window.dispatch_event(
        gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
            position,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
    window.dispatch_event(
        gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
            position,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
}

#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_settings_defaults() {
    let build = |mode: &'static str, model: &'static str, search: &'static str| {
        move |window: &mut gpui::Window, cx: &mut gpui::App| -> gpui::AnyView {
            let store = cx.new(|_| {
                let mut s = Store::offline();
                s.settings = Some(pigeon_protocol::GlobalSettings {
                    model: Some(model.into()),
                    mode: Some(mode.into()),
                    searxng_url: (!search.is_empty()).then(|| search.into()),
                    ..Default::default()
                });
                s.providers = serde_json::from_value(json!([
                    {"name": "dashscope", "label": "Alibaba DashScope", "key": "env", "needs_key": true, "base_url": "x", "error": null,
                     "models": ["qwen-plus", "qwen3.8-omni-flash", "qwen3-vl-plus", "qwen3-vl-plus-2025-12-19"]},
                    {"name": "anthropic", "label": "Anthropic", "key": "env", "needs_key": true, "base_url": "x", "error": null,
                     "models": ["claude-opus-5-5", "claude-sonnet-5-5"]},
                    {"name": "ollama", "label": "Ollama", "key": null, "needs_key": false, "base_url": "x", "error": null,
                     "models": ["gemma4:e2b", "llava:latest"]}
                ]))
                .unwrap();
                s
            });
            let v = cx.new(|cx| crate::views::settings::SettingsView::new(store, window, cx));
            v.update(cx, |v, cx| {
                v.show(crate::views::settings::Section::Defaults, cx)
            });
            v.into()
        }
    };
    let usual = || build("default", "dashscope:qwen3.8-omni-flash", "");
    render("settings-defaults", 1280.0, 800.0, usual());
    render(
        "settings-defaults-custom",
        1280.0,
        800.0,
        build("bypass", "lab:my-model", "http://box.lan:8080/"),
    );
    let at = |y: f32| move |w: &mut gpui::Window, cx: &mut gpui::App| click(w, cx, 900.0, y);
    render_after(
        "settings-defaults-models",
        1280.0,
        800.0,
        usual(),
        at(105.0),
    );
    render_after("settings-defaults-modes", 1280.0, 800.0, usual(), at(180.0));
    render_after(
        "settings-defaults-search",
        1280.0,
        800.0,
        usual(),
        |w, cx| {
            click(w, cx, 900.0, 105.0);
            type_keys(w, cx, "vl");
        },
    );
    render_after("settings-defaults-url", 1280.0, 800.0, usual(), |w, cx| {
        click(w, cx, 900.0, 255.0);
        type_keys(w, cx, "http://box:1");
    });
}

fn type_keys(window: &mut gpui::Window, cx: &mut gpui::App, text: &str) {
    for c in text.chars() {
        window.dispatch_keystroke(
            gpui::Keystroke {
                key: c.to_string(),
                key_char: Some(c.to_string()),
                ..Default::default()
            },
            cx,
        );
    }
}

/// Choosing a mode saves it; when the save fails (no service here) the dropdown
/// goes back to what's saved.
#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_settings_pick() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
    let (put, get) = (seen.clone(), seen.clone());
    render_steps(
        "settings-defaults-pick",
        1280.0,
        800.0,
        move |window, cx| {
            let store = cx.new(|_| {
                let mut s = Store::offline();
                s.settings = Some(Default::default());
                s
            });
            let st = store.clone();
            let v = cx.new(|cx| crate::views::settings::SettingsView::new(st, window, cx));
            v.update(cx, |v, cx| {
                assert_eq!(
                    v.shown(cx).map(|s| s.map(|s| s.to_string())),
                    ["", "default", ""].map(|s| Some(s.to_string()))
                );
                v.show(crate::views::settings::Section::Defaults, cx)
            });
            *put.borrow_mut() = Some((store, v.clone()));
            v.into()
        },
        vec![
            Box::new(|w, cx| click(w, cx, 900.0, 180.0)),
            Box::new(|w, cx| type_keys(w, cx, "plan")),
            Box::new(|w, cx| {
                w.dispatch_keystroke(gpui::Keystroke::parse("enter").unwrap(), cx);
            }),
            Box::new(move |_, cx| {
                let g = get.borrow();
                let (store, view) = g.as_ref().unwrap();
                let (store, view): (
                    &gpui::Entity<Store>,
                    &gpui::Entity<crate::views::settings::SettingsView>,
                ) = (store, view);
                assert_eq!(store.read(cx).settings_rev, 1, "one save was tried");
                assert_eq!(
                    view.read(cx).shown(cx)[1].as_deref(),
                    Some("default"),
                    "back to what's saved"
                );
            }),
        ],
    );
    // Entities must go before the app does.
    seen.borrow_mut().take();
}

#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_model_picker() {
    for (name, model) in [
        ("model-picker", "ollama:gemma4:e2b"),
        ("model-picker-scrolled", "dashscope:qwen-model-70"),
        ("model-picker-unlisted", "lab:my-model"),
    ] {
        render(name, 1280.0, 800.0, move |window, cx| {
            let store = cx.new(|_| {
                let mut s = Store::offline();
                let mut a = agent("a1", "Review the site", None);
                a.model = model.into();
                s.agents = vec![a];
                let many: Vec<String> = (0..80).map(|i| format!("qwen-model-{i}")).collect();
                s.providers = serde_json::from_value(json!([
                    {"name": "ollama", "label": "Ollama", "key": null, "needs_key": false, "base_url": "x", "error": null,
                     "models": ["spark-x2.6-4b-abliterated:q4_k_m", "hf.co/FrostWolfAI/Spark-X2.6-4B-abliterated-GGUF:Q4_K_M",
                                "SparkLLM/Spark-X2.6-4B:q4_k_m", "lfm3-omni:latest", "gemma4:e4b", "gemma4:e2b", "glm-ocr:latest"]},
                    {"name": "dashscope", "label": "Alibaba DashScope", "key": "env", "needs_key": true, "base_url": "x", "error": null, "models": many}
                ]))
                .unwrap();
                s
            });
            let v = cx.new(|cx| crate::views::shell::Shell::with_store(store, window, cx));
            v.update(cx, |v, cx| {
                v.open_agent("a1".into(), window, cx);
                v.open_model_picker(window, cx);
            });
            v.into()
        });
    }
}

fn plan_draft() -> pigeon_core::plan::PlanDraft {
    pigeon_core::plan::PlanDraft::from_input(&json!({"title": "Add dark mode", "plan": "# Dark mode\n\nThe complete plan.", "steps": [
        {"key": "tokens", "title": "Theme tokens", "details": "Add dark values", "files": ["src/tokens.rs"], "depends_on": [],
         "substeps": [{"title": "tokens.rs: add dark values"}, {"title": "test: contrast"}]},
        {"key": "toggle", "title": "Settings toggle", "files": ["src/settings.rs"], "depends_on": ["tokens"], "substeps": []},
        {"key": "logo", "title": "Logo variant", "files": ["assets/logo.svg"], "depends_on": [], "substeps": [], "blockers": ["the dark logo file"]}
    ]}))
    .unwrap()
    .following(None)
}

#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_plan_card() {
    render("plan-card", 1280.0, 800.0, |window, cx| {
        let store = cx.new(|_| {
            let mut s = Store::offline();
            let mut a = agent("a1", "Add dark mode", None);
            a.status = pigeon_protocol::AgentStatus::Done;
            a.plan = Some(plan_draft());
            a.untrusted = vec![
                "allow without asking: shell".into(),
                "MCP server helper: npx some-server".into(),
            ];
            a.fingerprint = Some("f".into());
            s.agents.push(a);
            let mut tl = Timeline::default();
            tl.loaded = true;
            tl.items.push(Item::User("Plan a dark mode".into()));
            tl.items.push(Item::Assistant("Here is the plan.".into()));
            s.timelines.insert("a1".into(), tl);
            s
        });
        let view = cx.new(|cx| crate::views::agent::AgentView::new(store, "a1".into(), window, cx));
        view.into()
    });
}

fn board_tickets() -> Vec<pigeon_protocol::tickets::Ticket> {
    use pigeon_protocol::tickets::TicketStatus;
    let db = pigeon_tickets::Tickets::in_memory().unwrap();
    let root = db.create("/home/user/work/shop", &plan_draft()).unwrap();
    let mut second = plan_draft();
    second.title = "Faster checkout".into();
    let second = db
        .create("/home/user/work/shop", &second.following(None))
        .unwrap();
    let t = db.tree(second).unwrap();
    db.set_status(t[1].id, TicketStatus::Done).unwrap();
    let mut all = db.list(None).unwrap();
    // As if sessions worked on it.
    let t = db.tree(root).unwrap();
    for k in &mut all {
        if k.id == t[1].id {
            k.status = TicketStatus::Running;
            k.lane = pigeon_protocol::tickets::Lane::InProgress;
        }
        if k.root == second && k.title == "Settings toggle" {
            k.status = TicketStatus::NeedsYou;
            k.lane = pigeon_protocol::tickets::Lane::NeedsYou;
            k.note = "It ran out of turns".into();
        }
    }
    all
}

#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_board() {
    let tickets = board_tickets();
    let find = |title: &str| tickets.iter().find(|t| t.title == title).unwrap().id;
    for (name, open) in [
        ("board", None),
        ("board-step", Some(find("Logo variant"))),
        ("board-plan", Some(find("Add dark mode"))),
    ] {
        let tickets = tickets.clone();
        render(name, 1280.0, 800.0, move |window, cx| {
            let store = cx.new(|_| {
                let mut s = Store::offline();
                let mut a = agent("a1", "Add dark mode", None);
                a.status = pigeon_protocol::AgentStatus::Done;
                s.agents.push(a);
                s.tickets = tickets;
                s
            });
            let shell = cx.new(|cx| crate::views::shell::Shell::with_store(store, window, cx));
            shell.update(cx, |s, cx| {
                s.open_agent("a1".into(), window, cx);
                s.open_board(open, window, cx);
                // No service here to read them from.
                s.store().update(cx, |s, _| s.toast = None);
            });
            shell.into()
        });
    }
}

/// The shop session of the design pictures.
fn design_store() -> Store {
    use crate::state::timeline::{ToolEntry, ToolState};
    let mut s = Store::offline();
    let mut a = agent("a1", "Fix the checkout button", None);
    a.mode = "auto".into();
    a.todos = serde_json::from_value(json!([
        {"content": "Find the cause", "status": "done"},
        {"content": "Fix the layout", "status": "done"},
        {"content": "Run the tests", "status": "in_progress"}
    ]))
    .unwrap();
    let mut b = agent("a2", "Explain the parser", None);
    b.project = "/home/user/work/pigeon".into();
    s.agents = vec![a, b];
    let sess = |id: &str, project: &str, title: &str| -> pigeon_protocol::SessionSummary {
        serde_json::from_value(json!({"id": id, "project": project, "path": format!("/tmp/{id}.jsonl"), "title": title, "turns": 3, "model": "x", "modified": "2026-11-27T10:00:00Z"})).unwrap()
    };
    s.sessions = vec![
        sess("s2", "/home/user/work/shop", "Upgrade the payment SDK"),
        sess("s3", "/home/user/work/shop", "Add order export"),
        sess("s4", "/home/user/work/pigeon", "Release notes for 0.1.0"),
    ];
    s.settings = Some(pigeon_protocol::GlobalSettings {
        model: Some("anthropic:claude-opus-5-5".into()),
        mode: Some("auto".into()),
        ..Default::default()
    });
    let skill = |name: &str, about: &str, on: bool| -> pigeon_core::skills::SkillEntry {
        serde_json::from_value(json!({"name": name, "description": about, "path": format!("/s/{name}/SKILL.md"), "dir": format!("/s/{name}"), "source": "pigeon_global", "enabled": on})).unwrap()
    };
    s.skills = vec![
        skill("code-review", "Review the current change for bugs", true),
        skill(
            "release-notes",
            "Write release notes from the git history",
            true,
        ),
        skill("old-deploy", "Deploy to the old server", false),
    ];
    let step = |id: &str, name: &str, summary: &str, state, result: &str| ToolEntry {
        id: id.into(),
        name: name.into(),
        summary: summary.into(),
        state,
        result: (!result.is_empty()).then(|| result.into()),
        output: String::new(),
        preview: None,
        ms: Some(120),
        children: vec![],
    };
    let mut explore = step(
        "t1",
        "task",
        "explore · Find where the checkout layout is defined",
        ToolState::Done,
        "ok",
    );
    explore.children = (0..6)
        .map(|i| {
            step(
                &format!("c{i}"),
                "grep",
                "\"pay-row\" in src/",
                ToolState::Done,
                "3 matches",
            )
        })
        .collect();
    let mut edit = step(
        "t3",
        "edit_file",
        "src/styles/checkout.css",
        ToolState::Done,
        "+2 −1",
    );
    edit.preview = Some(pigeon_core::Preview::Diff {
        path: "src/styles/checkout.css".into(),
        unified: "--- a\n+++ b\n@@ -41,4 +41,5 @@\n .pay-row {\n   display: flex;\n-  width: 420px;\n+  flex-wrap: wrap;\n+  gap: 12px;\n }\n".into(),
        added: 2,
        removed: 1,
    });
    let mut tl = Timeline::default();
    tl.loaded = true;
    tl.items = vec![
        Item::User("The pay button is cut off on mobile. Fix it and run the tests.".into()),
        Item::Tool(explore),
        Item::Tool(step(
            "t2",
            "read_file",
            "src/checkout/PayForm.tsx",
            ToolState::Done,
            "212 lines",
        )),
        Item::Assistant("The pay row has a fixed width of 420 px, so it runs off a 375 px screen. I'll let it wrap instead.".into()),
        Item::Tool(edit),
        Item::Tool(step("t4", "shell", "npm test", ToolState::Running, "")),
    ];
    s.timelines.insert("a1".into(), tl);
    s
}

fn approval(
    tool: &str,
    summary: &str,
    preview: serde_json::Value,
) -> pigeon_protocol::ApprovalInfo {
    serde_json::from_value(json!({
        "id": "p1", "agent_id": "a1", "agent_title": "Fix the checkout button", "project": "/home/user/work/shop",
        "created": "2026-11-28T10:05:00Z",
        "request": {"call_id": "t4", "subject": summary, "tool": tool, "kind": "execute", "summary": summary, "preview": preview,
                    "reason": "it deploys to production", "outside_project": false}
    }))
    .expect("sample ApprovalInfo")
}

fn ask(s: &mut Store) {
    s.agents[0].status = pigeon_protocol::AgentStatus::Waiting;
    s.approvals = vec![approval(
        "shell",
        "./deploy.sh production",
        json!({"type": "command", "command": "./deploy.sh production", "cwd": "/home/user/work/shop"}),
    )];
}

type ShellSlot = std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<crate::views::shell::Shell>>>>;

/// The screens of the design: a session, the permission prompt, the side
/// panel, the start screen and the skills list. `SNAP_THEME` picks a theme.
#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_design() {
    for name in ["main", "approval", "panel", "start", "skills"] {
        render_after(
            &format!("design-{name}"),
            1280.0,
            800.0,
            move |window, cx| {
                if let Ok(t) = std::env::var("SNAP_THEME") {
                    crate::theme::set_theme(&t, cx);
                }
                let store = cx.new(|_| {
                    let mut s = design_store();
                    if name == "approval" {
                        ask(&mut s);
                    }
                    s
                });
                let shell = cx.new(|cx| crate::views::shell::Shell::with_store(store, window, cx));
                shell.update(cx, |s, cx| match name {
                    "start" => s.open_start("/home/user/work/shop", window, cx),
                    _ => {
                        s.open_agent("a1".into(), window, cx);
                        if name == "panel" {
                            s.agent_view().update(cx, |a, _| a.open_changes());
                        }
                        if name == "skills" {
                            s.pick_skill(window, cx);
                        }
                    }
                });
                shell.into()
            },
            |_, _| {},
        );
    }
}

/// The prompt's keys: not while a message is being written, not in its first
/// moments, and then they answer.
#[test]
#[ignore = "renders with the GPU; run with --ignored"]
fn snapshot_prompt_keys() {
    let slot: ShellSlot = Default::default();
    let key = |k: &'static str| -> Step {
        Box::new(move |w, cx| {
            w.dispatch_keystroke(gpui::Keystroke::parse(k).unwrap(), cx);
        })
    };
    let with = |slot: &ShellSlot,
                f: fn(
        &mut crate::views::shell::Shell,
        &mut gpui::Window,
        &mut gpui::Context<crate::views::shell::Shell>,
    )|
     -> Step {
        let slot = slot.clone();
        Box::new(move |w, cx| {
            let shell = slot.borrow().clone().unwrap();
            shell.update(cx, |s, cx| f(s, w, cx));
        })
    };
    let put = slot.clone();
    render_steps(
        "prompt-keys",
        1280.0,
        800.0,
        move |window, cx| {
            crate::views::shell::bind_keys(cx);
            let store = cx.new(|_| design_store());
            let shell = cx.new(|cx| crate::views::shell::Shell::with_store(store, window, cx));
            shell.update(cx, |s, cx| s.open_agent("a1".into(), window, cx));
            *put.borrow_mut() = Some(shell.clone());
            shell.into()
        },
        vec![
            // A half-written message keeps the keys to itself.
            Box::new(|w, cx| type_keys(w, cx, "ad")),
            with(&slot, |s, _, cx| {
                s.store().update(cx, |s, cx| {
                    ask(s);
                    cx.notify();
                })
            }),
            with(&slot, |s, _, cx| {
                s.agent_view().update(cx, |a, _| a.age_prompt())
            }),
            key("a"),
            key("enter"),
            with(&slot, |s, _, cx| {
                assert_eq!(
                    s.store().read(cx).answers_tried,
                    [],
                    "typing answers nothing"
                );
                s.store().update(cx, |s, cx| {
                    s.approvals.clear();
                    cx.notify();
                });
            }),
            with(&slot, |s, w, cx| {
                s.agent_view().update(cx, |a, cx| {
                    assert_eq!(
                        a.composer().read(cx).text(cx),
                        "ad",
                        "the message is still there"
                    );
                    a.set_composer("", w, cx);
                });
            }),
            // An empty box: the prompt takes the keys, after a moment.
            with(&slot, |s, _, cx| {
                s.store().update(cx, |s, cx| {
                    ask(s);
                    cx.notify();
                })
            }),
            with(&slot, |s, w, cx| {
                s.agent_view().update(cx, |a, _| a.fresh_prompt());
                w.dispatch_keystroke(gpui::Keystroke::parse("a").unwrap(), cx);
                assert_eq!(s.store().read(cx).answers_tried, [], "too soon");
            }),
            with(&slot, |s, _, cx| {
                s.agent_view().update(cx, |a, _| a.age_prompt())
            }),
            key("escape"),
            key("enter"),
            key("a"),
            with(&slot, |s, _, cx| {
                use pigeon_protocol::Answer;
                assert_eq!(
                    s.store().read(cx).answers_tried,
                    [Answer::Deny, Answer::AllowOnce, Answer::AllowProject]
                );
            }),
        ],
    );
    slot.borrow_mut().take();
}

/// The whole way with a real service: write a task on the start screen, allow
/// its command with Enter, and see it done. Needs `PIGEON_LIVE=<project folder>`,
/// a running `pigeond` and a model; does nothing without it.
#[test]
#[ignore = "needs a running service and a model; run with PIGEON_LIVE"]
fn live_start_to_done() {
    let Ok(project) = std::env::var("PIGEON_LIVE") else {
        return;
    };
    let made = std::path::Path::new(&project).join("made.txt");
    let slot: ShellSlot = Default::default();
    let put = slot.clone();
    let mut steps: Vec<Step> = vec![Box::new(|w, cx| {
        for c in
            "Use the shell tool once to run exactly: echo hello > made.txt   Then say done.".chars()
        {
            let k = if c == ' ' {
                "space".to_string()
            } else {
                c.to_string()
            };
            w.dispatch_keystroke(
                gpui::Keystroke {
                    key: k,
                    key_char: Some(c.to_string()),
                    ..Default::default()
                },
                cx,
            );
        }
        w.dispatch_keystroke(gpui::Keystroke::parse("enter").unwrap(), cx);
    })];
    // Up to 40 s: press Enter on each prompt once it takes keys.
    for _ in 0..100 {
        let slot = slot.clone();
        steps.push(Box::new(move |w, cx| {
            std::thread::sleep(std::time::Duration::from_millis(150));
            let shell = slot.borrow().clone().unwrap();
            if shell.read(cx).store().read(cx).approvals.is_empty() {
                return;
            }
            w.dispatch_keystroke(gpui::Keystroke::parse("enter").unwrap(), cx);
        }));
    }
    let end = slot.clone();
    steps.push(Box::new(move |_, cx| {
        let shell = end.borrow().clone().unwrap();
        let store = shell.read(cx).store();
        let s = store.read(cx);
        assert_eq!(s.agents.len(), 1, "one session: {:?}", s.toast);
        println!("{:?} {:?}", s.agents[0].title, s.answers_tried);
        assert_eq!(s.agents[0].status, pigeon_protocol::AgentStatus::Done);
        assert!(
            shell.read(cx).start_text(cx).is_empty(),
            "the start box is empty again"
        );
    }));
    render_steps(
        "live",
        1280.0,
        800.0,
        move |window, cx| {
            crate::views::shell::bind_keys(cx);
            let store = cx.new(Store::new);
            let shell = cx.new(|cx| crate::views::shell::Shell::with_store(store, window, cx));
            shell.update(cx, |s, cx| s.open_start(&project, window, cx));
            *put.borrow_mut() = Some(shell.clone());
            shell.into()
        },
        steps,
    );
    slot.borrow_mut().take();
    assert_eq!(std::fs::read_to_string(made).unwrap().trim(), "hello");
}
