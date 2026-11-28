//! Compaction in the agent loop: automatic near the limit, by hand, after a
//! context-length error, and replayed from the session file.

use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use pigeon_core::compact::{CompactSettings, SUMMARY_PROMPT};
use pigeon_core::session::{SessionWriter, load_messages};
use pigeon_core::testing::MockProvider;
use pigeon_core::{
    Agent, AgentConfig, AgentEvent, ExecOutput, ExecSpec, Executor, Message, Mode, PermissionState,
    ToolCtx, ToolRegistry,
};
use tokio_util::sync::CancellationToken;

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

const SUMMARY: &str =
    "1. The user asked for three things. 2. Decided X. 3. Changed a.rs. 4. None. 5. Next: finish.";

fn agent(
    p: Arc<MockProvider>,
    window: u64,
) -> (Agent, tokio::sync::mpsc::UnboundedReceiver<AgentEvent>) {
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Bypass, &[], &[])));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let ctx = ToolCtx::new(std::env::temp_dir(), Arc::new(NullExec));
    let config = AgentConfig {
        context_window: window,
        compaction: CompactSettings {
            auto: true,
            threshold: 0.5,
            keep_recent_turns: 1,
        },
        ..Default::default()
    };
    let mut a = Agent::new(p, ToolRegistry::new(), perms, ctx, config, tx);
    // Three earlier turns of about 1000 tokens each.
    for i in 0..3 {
        a.messages.push(Message::user_text(format!(
            "question {i} {}",
            "x".repeat(4000)
        )));
        a.messages
            .push(Message::assistant(vec![pigeon_core::Block::Text {
                text: format!("answer {i}"),
            }]));
    }
    (a, rx)
}

fn compacted(rx: &mut tokio::sync::mpsc::UnboundedReceiver<AgentEvent>) -> Vec<(u64, u64, bool)> {
    let mut v = Vec::new();
    while let Ok(e) = rx.try_recv() {
        if let AgentEvent::Compacted {
            before,
            after,
            auto,
        } = e
        {
            v.push((before, after, auto));
        }
    }
    v
}

#[tokio::test]
async fn compacts_automatically_near_the_limit() {
    let p = Arc::new(MockProvider::new(vec![
        MockProvider::text(SUMMARY),
        MockProvider::text("final"),
    ]));
    let (mut a, mut rx) = agent(p.clone(), 4000);
    let t = tempfile::tempdir().unwrap();
    a.set_session(SessionWriter::create(t.path(), t.path(), "mock:m").unwrap());
    a.run("next".into(), CancellationToken::new()).await;
    let reqs = p.requests.lock().unwrap();
    // 1st request: the old turns plus the summary instructions (no streaming to the UI).
    assert!(
        reqs[0]
            .messages
            .last()
            .unwrap()
            .text()
            .contains(&SUMMARY_PROMPT[..40])
    );
    assert_eq!(
        reqs[0].messages.len(),
        7,
        "the six older messages plus the instructions"
    );
    // 2nd request: summary in front of the kept turn.
    let first = reqs[1].messages[0].text();
    assert!(
        first.starts_with("[Summary of the earlier conversation") && first.contains(SUMMARY),
        "{first}"
    );
    assert!(first.ends_with("next"), "the current request is kept");
    assert_eq!(a.messages.len(), 2);
    let c = compacted(&mut rx);
    assert_eq!(c.len(), 1);
    assert!(c[0].2 && c[0].1 < c[0].0 / 4, "{c:?}");
    // The session file replays to the compacted conversation.
    let path = a.session_path().unwrap().to_path_buf();
    let (msgs, _) = load_messages(&path).unwrap();
    assert_eq!(msgs.len(), 2);
    assert!(msgs[0].text().contains(SUMMARY));
}

#[tokio::test]
async fn compact_by_hand_with_instructions() {
    let p = Arc::new(MockProvider::new(vec![MockProvider::text(SUMMARY)]));
    let (mut a, mut rx) = agent(p.clone(), 1_000_000);
    let (before, after) = a
        .compact(
            Some("keep the error messages"),
            false,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(after < before);
    assert!(
        p.requests.lock().unwrap()[0]
            .messages
            .last()
            .unwrap()
            .text()
            .contains("Also, from the user: keep the error messages")
    );
    assert!(!compacted(&mut rx)[0].2);
    // Not enough to compact.
    let p2 = Arc::new(MockProvider::new(vec![]));
    let (mut b, _) = agent(p2, 1_000_000);
    b.messages.truncate(2);
    assert!(
        b.compact(None, false, &CancellationToken::new())
            .await
            .unwrap_err()
            .to_string()
            .contains("nothing to compact")
    );
}

#[tokio::test]
async fn compacts_and_retries_after_a_context_error() {
    let p = Arc::new(MockProvider::new(vec![
        MockProvider::context_error(),
        MockProvider::text(SUMMARY),
        MockProvider::text("final"),
    ]));
    let (mut a, mut rx) = agent(p.clone(), 1_000_000);
    a.run("next".into(), CancellationToken::new()).await;
    assert_eq!(p.requests.lock().unwrap().len(), 3);
    assert_eq!(a.messages.last().unwrap().text(), "final");
    assert_eq!(compacted(&mut rx).len(), 1);
}

#[tokio::test]
async fn no_compaction_when_off_or_far_from_the_limit() {
    let p = Arc::new(MockProvider::new(vec![MockProvider::text("final")]));
    let (mut a, mut rx) = agent(p.clone(), 1_000_000);
    a.run("next".into(), CancellationToken::new()).await;
    assert_eq!(p.requests.lock().unwrap().len(), 1);
    assert!(compacted(&mut rx).is_empty());
    let p = Arc::new(MockProvider::new(vec![MockProvider::text("final")]));
    let (mut a, _) = agent(p.clone(), 4000);
    a.config.compaction.auto = false;
    a.run("next".into(), CancellationToken::new()).await;
    assert_eq!(p.requests.lock().unwrap().len(), 1);
}
