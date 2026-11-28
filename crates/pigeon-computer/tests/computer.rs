//! The `computer` tool against the fake desktop.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use pigeon_computer::fake::{FakeDesktop, Input};
use pigeon_computer::{ComputerTool, Desktop, Dir, Key, MouseButton, Opener, Options};
use pigeon_core::testing::MockProvider;
use pigeon_core::{
    Agent, AgentConfig, AgentEvent, Block, Mode, PermissionReply, PermissionState, Tool, ToolCtx,
    ToolKind, ToolRegistry,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn setup(w: u32, h: u32) -> (Arc<FakeDesktop>, ComputerTool, ToolCtx, tempfile::TempDir) {
    let fake = Arc::new(FakeDesktop::new(w, h));
    let f = fake.clone();
    let open: Opener = Arc::new(move || Ok(f.clone() as Arc<dyn Desktop>));
    let tool = ComputerTool::new(
        open,
        Options {
            screenshot_after_action: true,
            settle: Duration::from_millis(1),
        },
    );
    let t = tempfile::tempdir().unwrap();
    let mut ctx = ToolCtx::new(
        t.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    ctx.images = Arc::new(pigeon_core::ImageStore::new(t.path().join("img")));
    (fake, tool, ctx, t)
}

#[tokio::test(flavor = "multi_thread")]
async fn screenshots_and_coordinates() {
    let (fake, tool, ctx, _t) = setup(3000, 2000);
    let o = tool.call(json!({"action": "screenshot"}), &ctx).await;
    assert!(!o.is_error, "{}", o.content);
    let img = &o.images[0];
    assert!(
        img.width <= 1568 && img.height < 1100,
        "{}x{}",
        img.width,
        img.height
    );
    assert!(o.content.contains("screen 3000×2000"));
    // A click maps back to screen pixels and returns a fresh screenshot.
    let o = tool
        .call(
            json!({"action": "left_click", "coordinate": [img.width / 2, img.height / 2]}),
            &ctx,
        )
        .await;
    assert!(!o.is_error, "{}", o.content);
    assert!(o.content.starts_with("Clicked."));
    assert_eq!(o.images.len(), 1);
    let ev = fake.take();
    assert!(
        matches!(ev[0], Input::Move(x, y) if (x - 1500).abs() <= 2 && (y - 1000).abs() <= 2),
        "{ev:?}"
    );
    assert_eq!(ev[1], Input::Button(MouseButton::Left, Dir::Click));
    // Coordinates are clamped to the screen.
    tool.call(
        json!({"action": "mouse_move", "coordinate": [99999, 5]}),
        &ctx,
    )
    .await;
    assert!(matches!(fake.take()[0], Input::Move(2999, _)));
    // Zoom returns the region at full resolution.
    let o = tool
        .call(json!({"action": "zoom", "region": [0, 0, 100, 50]}), &ctx)
        .await;
    assert!(!o.is_error, "{}", o.content);
    assert!(o.images[0].width > 150, "{}", o.images[0].width);
}

#[tokio::test(flavor = "multi_thread")]
async fn keys_text_scroll_drag() {
    let (fake, tool, ctx, _t) = setup(800, 600);
    tool.call(json!({"action": "screenshot"}), &ctx).await;
    let o = tool
        .call(json!({"action": "key", "text": "ctrl+s"}), &ctx)
        .await;
    assert!(!o.is_error, "{}", o.content);
    assert_eq!(
        fake.take(),
        vec![
            Input::Key(Key::Ctrl, Dir::Press),
            Input::Key(Key::Char('s'), Dir::Click),
            Input::Key(Key::Ctrl, Dir::Release)
        ]
    );
    tool.call(json!({"action": "type", "text": "hello"}), &ctx)
        .await;
    assert_eq!(fake.take(), vec![Input::Text("hello".into())]);
    tool.call(
        json!({"action": "scroll", "coordinate": [10, 10], "direction": "up", "amount": 2}),
        &ctx,
    )
    .await;
    assert_eq!(fake.take(), vec![Input::Move(10, 10), Input::Scroll(0, -2)]);
    tool.call(
        json!({"action": "left_click", "coordinate": [5, 5], "modifiers": "shift"}),
        &ctx,
    )
    .await;
    assert_eq!(
        fake.take(),
        vec![
            Input::Move(5, 5),
            Input::Key(Key::Shift, Dir::Press),
            Input::Button(MouseButton::Left, Dir::Click),
            Input::Key(Key::Shift, Dir::Release)
        ]
    );
    tool.call(
        json!({"action": "left_click_drag", "start_coordinate": [0, 0], "coordinate": [100, 0]}),
        &ctx,
    )
    .await;
    let ev = fake.take();
    assert!(ev.contains(&Input::Button(MouseButton::Left, Dir::Press)));
    assert_eq!(
        ev.last(),
        Some(&Input::Button(MouseButton::Left, Dir::Release))
    );
    assert!(ev.contains(&Input::Move(100, 0)));
    let o = tool
        .call(json!({"action": "key", "text": "hyperspace"}), &ctx)
        .await;
    assert!(o.is_error && o.content.contains("unknown key"));
    let o = tool
        .call(json!({"action": "left_click", "coordinate": [-1, 2]}), &ctx)
        .await;
    assert!(o.is_error);
}

#[tokio::test(flavor = "multi_thread")]
async fn user_takeover_stops_control() {
    let (fake, tool, ctx, _t) = setup(800, 600);
    tool.call(
        json!({"action": "left_click", "coordinate": [10, 10]}),
        &ctx,
    )
    .await;
    fake.take();
    fake.user_moves(400, 300);
    let o = tool
        .call(
            json!({"action": "left_click", "coordinate": [20, 20]}),
            &ctx,
        )
        .await;
    assert!(
        o.is_error && o.content.contains("The user moved the mouse"),
        "{}",
        o.content
    );
    assert_eq!(fake.take(), vec![Input::ReleaseAll], "nothing was clicked");
    // After that, the next action is allowed again (and asked for by the permission layer).
    let o = tool
        .call(
            json!({"action": "left_click", "coordinate": [20, 20]}),
            &ctx,
        )
        .await;
    assert!(!o.is_error, "{}", o.content);
}

#[tokio::test(flavor = "multi_thread")]
async fn kinds_and_main_agent_only() {
    let (_fake, tool, _ctx, _t) = setup(800, 600);
    assert_eq!(
        tool.kind_for(&json!({"action": "screenshot"})),
        ToolKind::Observe
    );
    assert_eq!(tool.kind_for(&json!({"action": "zoom"})), ToolKind::Observe);
    assert_eq!(
        tool.kind_for(&json!({"action": "left_click"})),
        ToolKind::Control
    );
    assert_eq!(tool.kind_for(&json!({"action": "type"})), ToolKind::Control);
}

/// The permission table through a real agent loop.
async fn run_mode(mode: Mode, answer: PermissionReply) -> (Vec<String>, Vec<bool>) {
    let (a, e, _) = run_mode_full(mode, answer).await;
    (a, e)
}

async fn run_mode_full(
    mode: Mode,
    answer: PermissionReply,
) -> (Vec<String>, Vec<bool>, Vec<String>) {
    let (_fake, tool, ctx, _t) = setup(800, 600);
    let provider = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call("a", "computer", json!({"action": "screenshot"})),
        MockProvider::tool_call(
            "b",
            "computer",
            json!({"action": "left_click", "coordinate": [1, 1]}),
        ),
        MockProvider::tool_call(
            "c",
            "computer",
            json!({"action": "left_click", "coordinate": [2, 2]}),
        ),
        MockProvider::text("done"),
    ]));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(tool));
    let perms = Arc::new(Mutex::new(PermissionState::new(mode, &[], &[])));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut agent = Agent::new(provider, tools, perms, ctx, AgentConfig::default(), tx);
    let ui = tokio::spawn(async move {
        let mut asked = Vec::new();
        let mut states = Vec::new();
        while let Some(e) = rx.recv().await {
            match e {
                AgentEvent::Computer(c) => states.push(c.state),
                AgentEvent::PermissionRequest(a) => {
                    asked.push(format!("{:?}", a.kind));
                    a.reply(answer.clone());
                }
                AgentEvent::TurnFinished { .. } => break,
                _ => {}
            }
        }
        (asked, states)
    });
    agent.run("go".into(), CancellationToken::new()).await;
    let (asked, states) = ui.await.unwrap();
    let errs = agent
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            Block::ToolResult { is_error, .. } => Some(*is_error),
            _ => None,
        })
        .collect();
    (asked, errs, states)
}

#[tokio::test(flavor = "multi_thread")]
async fn permission_modes() {
    // default: everything asks (allow once each time).
    let (asked, errs) = run_mode(Mode::Default, PermissionReply::AllowOnce).await;
    assert_eq!(asked, vec!["Observe", "Control", "Control"]);
    assert_eq!(errs, vec![false, false, false]);
    // default with "allow for this session": asked once per kind.
    let (asked, _) = run_mode(Mode::Default, PermissionReply::AllowSession).await;
    assert_eq!(asked, vec!["Observe", "Control"]);
    // accept-edits: screenshots free, input asked once.
    let (asked, errs) = run_mode(Mode::AcceptEdits, PermissionReply::AllowOnce).await;
    assert_eq!(asked, vec!["Control"]);
    assert_eq!(errs, vec![false, false, false]);
    // plan: input refused without asking.
    let (asked, errs) = run_mode(Mode::Plan, PermissionReply::AllowOnce).await;
    assert!(asked.is_empty());
    assert_eq!(errs, vec![false, true, true]);
    // The UIs hear what's going on.
    let (_, _, states) = run_mode_full(Mode::Bypass, PermissionReply::AllowOnce).await;
    assert_eq!(
        states,
        vec![
            "observing",
            "observing",
            "controlling",
            "controlling",
            "controlling",
            "controlling"
        ]
    );
    // bypass: nothing asks.
    let (asked, errs) = run_mode(Mode::Bypass, PermissionReply::AllowOnce).await;
    assert!(asked.is_empty());
    assert_eq!(errs, vec![false, false, false]);
}
