//! From `submit_plan` (or the plan sub-agent) to a plan waiting for approval.

use std::sync::{Arc, Mutex};

use pigeon_core::session::{SessionWriter, load_plan};
use pigeon_core::testing::MockProvider;
use pigeon_core::{
    Agent, AgentConfig, AgentEvent, Event, Mode, PermissionState, ToolCtx, ToolRegistry,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct Run {
    agent: Agent,
    rx: mpsc::UnboundedReceiver<AgentEvent>,
    provider: Arc<MockProvider>,
    dir: tempfile::TempDir,
}

fn setup(mode: Mode, responses: Vec<Vec<Event>>, tools: Option<ToolRegistry>) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::new(responses));
    let mut t = tools.unwrap_or_default();
    t.register(Arc::new(pigeon_tools::plan::SubmitPlan));
    t.register(Arc::new(pigeon_tools::todo::TodoWrite));
    t.register(Arc::new(pigeon_tools::fs::WriteFile));
    let perms = Arc::new(Mutex::new(PermissionState::new(mode, &[], &[])));
    let ctx = ToolCtx::new(
        dir.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    let (tx, rx) = mpsc::unbounded_channel();
    let mut agent = Agent::new(provider.clone(), t, perms, ctx, AgentConfig::default(), tx);
    agent.set_session(SessionWriter::create(&dir.path().join("s"), dir.path(), "mock:m").unwrap());
    Run {
        agent,
        rx,
        provider,
        dir,
    }
}

impl Run {
    async fn go(&mut self) -> Vec<pigeon_core::plan::PlanDraft> {
        self.agent
            .run("plan it".into(), CancellationToken::new())
            .await;
        let mut plans = Vec::new();
        while let Ok(e) = self.rx.try_recv() {
            if let AgentEvent::Plan(p) = e {
                plans.push(*p);
            }
        }
        plans
    }
    fn offered_tools(&self) -> Vec<String> {
        self.provider.requests.lock().unwrap()[0]
            .tools
            .iter()
            .map(|t| t.name.clone())
            .collect()
    }
}

fn plan(title: &str) -> Value {
    json!({"title": title, "plan": "the whole plan", "steps": [
        {"key": "a", "title": "A", "files": ["a.txt"], "depends_on": []},
        {"key": "b", "title": "B", "files": ["b.txt"], "depends_on": ["a"], "blockers": ["a key"]}
    ]})
}

#[tokio::test]
async fn plan_mode_hands_over_a_plan() {
    let mut r = setup(
        Mode::Plan,
        vec![
            MockProvider::tool_call("p1", "submit_plan", plan("First")),
            MockProvider::text("done"),
            MockProvider::tool_calls(&[
                ("p2", "submit_plan", plan("Second")),
                ("p3", "submit_plan", plan("Third")),
            ]),
            MockProvider::text("done"),
        ],
        None,
    );
    let plans = r.go().await;
    assert!(r.offered_tools().contains(&"submit_plan".to_string()));
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].steps.len(), 3, "a check was added");
    assert_eq!(plans[0].steps[1].blockers, ["a key"]);
    // The last call of a turn counts, and it's the next revision.
    let more = r.go().await;
    assert_eq!(more.len(), 1);
    assert_eq!((more[0].title.as_str(), more[0].revision), ("Third", 2));
    assert_eq!(more[0].id, plans[0].id);
    // It survives in the session file until it's approved.
    let path = r.agent.session_path().unwrap().to_path_buf();
    assert_eq!(load_plan(&path).as_ref(), Some(&more[0]));
    r.agent.plan_approved(&more[0].id);
    assert_eq!(load_plan(&path), None);
    drop(r.dir);
}

#[tokio::test]
async fn a_bad_plan_goes_back_to_the_model() {
    let mut bad = plan("Bad");
    bad["steps"][0]["depends_on"] = json!(["b"]);
    let mut r = setup(
        Mode::Plan,
        vec![
            MockProvider::tool_call("p1", "submit_plan", bad),
            MockProvider::tool_call("p2", "submit_plan", plan("Good")),
            MockProvider::text("done"),
        ],
        None,
    );
    let plans = r.go().await;
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].title, "Good");
}

#[tokio::test]
async fn todo_write_in_plan_mode_is_a_plan() {
    let items = json!({"items": [
        {"content": "One", "status": "pending", "subtasks": [{"content": "x", "status": "pending"}]},
        {"content": "Two", "status": "pending"}]});
    for (mode, n) in [(Mode::Plan, 1), (Mode::Default, 0)] {
        let mut r = setup(
            mode,
            vec![
                MockProvider::tool_call("t", "todo_write", items.clone()),
                MockProvider::text("ok"),
            ],
            None,
        );
        let plans = r.go().await;
        assert_eq!(plans.len(), n, "{mode:?}");
        if let Some(p) = plans.first() {
            assert!(p.from_checklist);
            assert_eq!(p.steps[0].substeps[0].title, "x");
        }
    }
}

#[tokio::test]
async fn outside_plan_mode_the_tool_is_hidden_and_refuses() {
    let mut r = setup(
        Mode::Default,
        vec![
            MockProvider::tool_call("p1", "submit_plan", plan("X")),
            MockProvider::text("done"),
        ],
        None,
    );
    assert!(r.go().await.is_empty());
    assert!(!r.offered_tools().contains(&"submit_plan".to_string()));
}

fn with_plan_agent(answers: Vec<Vec<Event>>, agent: &str, parent: Vec<Vec<Event>>) -> Run {
    let child = Arc::new(MockProvider::new(answers));
    let mut tools = ToolRegistry::new();
    let mut defs = pigeon_config::subagents::builtins();
    for d in &mut defs {
        d.model = Some("mock:child".into());
    }
    pigeon_tools::add_subagents(&mut tools, defs);
    let mut responses = vec![MockProvider::tool_call(
        "t1",
        "task",
        json!({"agent": agent, "description": "plan it", "prompt": "plan"}),
    )];
    responses.extend(parent);
    let mut r = setup(Mode::Bypass, responses, Some(tools));
    r.agent.model_resolver = Some(Arc::new(move |m: &str| {
        Ok((
            child.clone() as Arc<dyn pigeon_core::Provider>,
            m.into(),
            m.into(),
        ))
    }));
    r
}

#[tokio::test]
async fn the_plan_sub_agent_hands_over_its_plan() {
    let submit = || {
        vec![
            MockProvider::tool_call("c1", "submit_plan", plan("From the child")),
            MockProvider::text("- [ ] A\n- [ ] B"),
        ]
    };
    let mut r = with_plan_agent(submit(), "plan", vec![MockProvider::text("ok")]);
    let plans = r.go().await;
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].title, "From the child");
    assert_eq!(plans[0].steps[1].depends_on, ["a"]);
    // A checklist alone works too, one step after another.
    let mut r = with_plan_agent(
        vec![MockProvider::text("- [ ] A\n- [ ] B")],
        "plan",
        vec![MockProvider::text("ok")],
    );
    let plans = r.go().await;
    assert!(plans[0].from_checklist);
    // Other sub-agents don't make plans.
    let mut r = with_plan_agent(submit(), "explore", vec![MockProvider::text("ok")]);
    assert!(r.go().await.is_empty());
    // When the agent goes on to do the work there's nothing to approve.
    let mut r = with_plan_agent(
        submit(),
        "plan",
        vec![
            MockProvider::tool_call("w", "write_file", json!({"path": "a.txt", "content": "x"})),
            MockProvider::text("did it"),
        ],
    );
    assert!(r.go().await.is_empty());
}
