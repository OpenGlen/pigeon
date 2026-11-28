//! Token budgets stop the agent before the next model call.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use pigeon_core::budget::{Budget, UsageSink, weighted};
use pigeon_core::testing::MockProvider;
use pigeon_core::{
    Agent, AgentConfig, AgentEvent, Event, ExecOutput, ExecSpec, Executor, Mode, PermissionState,
    StopReason, ToolCtx, ToolRegistry, Usage,
};
use serde_json::json;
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

/// A response that reports usage, then calls a missing tool so the loop continues.
fn step(input: u64) -> Vec<Event> {
    let mut v = vec![Event::Usage {
        usage: Usage {
            input,
            output: 100,
            cache_read: 0,
            cache_write: 0,
        },
    }];
    v.extend(MockProvider::tool_call("c", "nothing", json!({})));
    v
}

struct Counter(AtomicU64);
impl UsageSink for Counter {
    fn record(&self, _: &str, _: &str, u: &Usage) -> u64 {
        self.0.fetch_add(weighted(u), Ordering::SeqCst) + weighted(u)
    }
    fn today(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn agent(
    p: Arc<MockProvider>,
    budget: Budget,
) -> (Agent, tokio::sync::mpsc::UnboundedReceiver<AgentEvent>) {
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Bypass, &[], &[])));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let ctx = ToolCtx::new(std::env::temp_dir(), Arc::new(NullExec));
    let config = AgentConfig {
        budget,
        ..Default::default()
    };
    (
        Agent::new(p, ToolRegistry::new(), perms, ctx, config, tx),
        rx,
    )
}

fn texts(rx: &mut tokio::sync::mpsc::UnboundedReceiver<AgentEvent>) -> (Vec<String>, Vec<String>) {
    let (mut w, mut e) = (vec![], vec![]);
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AgentEvent::Warning(m) => w.push(m),
            AgentEvent::Error(m) => e.push(m),
            _ => {}
        }
    }
    (w, e)
}

#[tokio::test]
async fn per_agent_budget_stops_with_a_warning_first() {
    let p = Arc::new(MockProvider::new(vec![
        step(700),
        step(200),
        step(900),
        step(10),
    ]));
    let (mut a, mut rx) = agent(
        p.clone(),
        Budget {
            per_agent: Some(1000),
            daily: None,
        },
    );
    let stop = a.run("go".into(), CancellationToken::new()).await;
    assert_eq!(stop, StopReason::Other("budget".into()));
    // 800 after the 1st call (80% warning), 1100 after the 2nd: stop before the 3rd.
    assert_eq!(p.requests.lock().unwrap().len(), 2);
    let (w, e) = texts(&mut rx);
    assert!(
        w.iter().any(|m| m.contains("800 of its 1k token budget")),
        "{w:?}"
    );
    assert!(
        e[0].contains("Token budget reached: this session used 1k of its 1k tokens"),
        "{e:?}"
    );
    // Raised for the session, it continues.
    a.config.budget.per_agent = Some(10_000);
    a.run("more".into(), CancellationToken::new()).await;
    assert!(p.requests.lock().unwrap().len() > 2);
}

#[tokio::test]
async fn daily_budget_counts_every_agent() {
    let sink = Arc::new(Counter(AtomicU64::new(4_950)));
    let p = Arc::new(MockProvider::new(vec![step(10), step(10)]));
    let (mut a, mut rx) = agent(
        p.clone(),
        Budget {
            per_agent: None,
            daily: Some(5_000),
        },
    );
    a.usage_sink = Some(sink.clone());
    a.run("go".into(), CancellationToken::new()).await;
    assert_eq!(
        p.requests.lock().unwrap().len(),
        1,
        "another agent already used most of today's"
    );
    assert_eq!(sink.today(), 5_060);
    assert!(texts(&mut rx).1[0].contains("Daily token budget reached"));
}
