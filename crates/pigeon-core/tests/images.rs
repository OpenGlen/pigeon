//! Images in the agent loop: attached by the user, returned by tools,
//! pruned from old requests, refused for models without vision.

use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use pigeon_core::testing::MockProvider;
use pigeon_core::{
    Agent, AgentConfig, AgentEvent, Block, ExecOutput, ExecSpec, Executor, ImageRef, Message, Mode,
    PermissionState, Role, Tool, ToolCtx, ToolKind, ToolOutput, ToolRegistry, ToolSpec,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn img(n: u32) -> ImageRef {
    ImageRef {
        media_type: "image/png".into(),
        path: format!("/tmp/i{n}.png").into(),
        width: 100,
        height: 100,
    }
}

struct NullExec;
#[async_trait]
impl Executor for NullExec {
    fn name(&self) -> &str {
        "null"
    }
    async fn run(&self, _: ExecSpec, _: CancellationToken) -> anyhow::Result<ExecOutput> {
        Ok(ExecOutput::default())
    }
    async fn read(&self, _: &Path) -> std::io::Result<Vec<u8>> {
        Ok(vec![])
    }
    async fn write(&self, _: &Path, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }
    async fn exists(&self, _: &Path) -> bool {
        false
    }
}

struct Shot;
#[async_trait]
impl Tool for Shot {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "shot".into(),
            description: "".into(),
            schema: json!({"type": "object"}),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, _: &Value) -> String {
        String::new()
    }
    async fn call(&self, _: Value, _: &ToolCtx) -> ToolOutput {
        let mut o = ToolOutput::ok("took a screenshot");
        o.images = vec![img(9)];
        o
    }
}

fn agent(
    provider: Arc<MockProvider>,
    vision: bool,
) -> (Agent, tokio::sync::mpsc::UnboundedReceiver<AgentEvent>) {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(Shot));
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Bypass, &[], &[])));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let ctx = ToolCtx::new(std::env::temp_dir(), Arc::new(NullExec));
    let config = AgentConfig {
        vision,
        model_label: "test:model".into(),
        ..Default::default()
    };
    (Agent::new(provider, tools, perms, ctx, config, tx), rx)
}

#[tokio::test]
async fn images_reach_the_model() {
    let p = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call("a", "shot", json!({})),
        MockProvider::text("ok"),
    ]));
    let (mut a, _rx) = agent(p.clone(), true);
    a.run_with_images("look".into(), vec![img(1)], CancellationToken::new())
        .await;
    let reqs = p.requests.lock().unwrap();
    assert!(matches!(&reqs[0].messages[0].content[1], Block::Image(i) if i == &img(1)));
    let last = reqs[1].messages.last().unwrap();
    assert!(
        matches!(&last.content[0], Block::ToolResult { images, .. } if images == &vec![img(9)])
    );
}

#[tokio::test]
async fn no_vision_refuses() {
    let p = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call("a", "shot", json!({})),
        MockProvider::text("ok"),
    ]));
    let (mut a, mut rx) = agent(p.clone(), false);
    a.run_with_images("look".into(), vec![img(1)], CancellationToken::new())
        .await;
    assert!(p.requests.lock().unwrap().is_empty(), "nothing sent");
    let mut err = None;
    while let Ok(e) = rx.try_recv() {
        if let AgentEvent::Error(m) = e {
            err = Some(m);
        }
    }
    assert!(err.unwrap().contains("test:model can't read images"));
    // A tool's images are replaced by a note.
    a.run("go".into(), CancellationToken::new()).await;
    let reqs = p.requests.lock().unwrap();
    match &reqs[1].messages.last().unwrap().content[0] {
        Block::ToolResult { images, output, .. } => {
            assert!(images.is_empty());
            assert!(output.contains("1 image(s) not shown"), "{output}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn prune_keeps_newest() {
    let mut msgs = vec![
        Message {
            role: Role::User,
            content: vec![Block::Image(img(1)), Block::Image(img(2))],
        },
        Message {
            role: Role::User,
            content: vec![Block::ToolResult {
                id: "x".into(),
                output: "o".into(),
                is_error: false,
                images: vec![img(3), img(4)],
            }],
        },
    ];
    pigeon_core::agent::prune_images(&mut msgs, 3);
    assert!(matches!(&msgs[0].content[0], Block::Text { text } if text.contains("/tmp/i1.png")));
    assert!(matches!(&msgs[0].content[1], Block::Image(_)));
    pigeon_core::agent::prune_images(&mut msgs, 1);
    match &msgs[1].content[0] {
        Block::ToolResult { images, output, .. } => {
            assert_eq!(images, &vec![img(4)]);
            assert!(output.contains("/tmp/i3.png"));
        }
        _ => panic!(),
    }
}

#[test]
fn old_sessions_still_parse() {
    let old = r#"{"type":"tool_result","id":"a","output":"x","is_error":false}"#;
    let b: Block = serde_json::from_str(old).unwrap();
    assert!(matches!(b, Block::ToolResult { images, .. } if images.is_empty()));
    let new = serde_json::to_string(&Block::Image(img(1))).unwrap();
    assert!(new.starts_with(r#"{"type":"image","#), "{new}");
    assert_eq!(
        serde_json::from_str::<Block>(&new).unwrap(),
        Block::Image(img(1))
    );
    // Without images, a result serializes exactly as before.
    let r = Block::ToolResult {
        id: "a".into(),
        output: "x".into(),
        is_error: false,
        images: vec![],
    };
    assert_eq!(serde_json::to_string(&r).unwrap(), old);
}

#[test]
fn pruning_moves_in_steps_so_the_cache_survives() {
    let msgs = |n: u32| -> Vec<Message> {
        (1..=n)
            .map(|i| Message {
                role: Role::User,
                content: vec![Block::Image(img(i))],
            })
            .collect()
    };
    let mut five = msgs(5);
    let mut six = msgs(6);
    pigeon_core::agent::prune_images(&mut five, 4);
    pigeon_core::agent::prune_images(&mut six, 4);
    // Over the limit by 1 or by 2: the same first two images are removed, so
    // the start of the conversation is identical in both requests.
    for m in [&five, &six] {
        assert!(matches!(&m[0].content[0], Block::Text { .. }));
        assert!(matches!(&m[1].content[0], Block::Text { .. }));
        assert!(matches!(&m[2].content[0], Block::Image(_)));
    }
    assert_eq!(five[..2], six[..2]);
    let mut four = msgs(4);
    pigeon_core::agent::prune_images(&mut four, 4);
    assert!(four.iter().all(|m| matches!(m.content[0], Block::Image(_))));
}
