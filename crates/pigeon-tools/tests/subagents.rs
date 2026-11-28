//! The task tool: sub-agents run inside the parent, in parallel, with their own models.

use std::sync::{Arc, Mutex};

use pigeon_core::session::SessionWriter;
use pigeon_core::skills::{Source, SubAgentDef};
use pigeon_core::testing::MockProvider;
use pigeon_core::{
    Agent, AgentConfig, AgentEvent, Block, Mode, PermissionReply, PermissionState, Provider,
    ToolCtx, ToolRegistry,
};
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn def(name: &str, tools: &[&str], model: &str) -> SubAgentDef {
    SubAgentDef {
        name: name.into(),
        description: format!("{name} agent"),
        tools: Some(tools.iter().map(|s| s.to_string()).collect()),
        model: Some(model.into()),
        prompt: format!("You are {name}."),
        source: Source::BuiltIn,
        path: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_sub_agents_in_one_turn() {
    let t = tempfile::tempdir().unwrap();
    let project = t.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("a.txt"), "hello\n").unwrap();

    let explore = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call("e1", "read_file", json!({"path": "a.txt"})),
        MockProvider::text("a.txt says hello"),
    ]));
    let writer = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call(
            "w1",
            "write_file",
            json!({"path": "b.txt", "content": "x\n"}),
        ),
        MockProvider::text("wrote b.txt"),
    ]));
    let explore_requests = explore.requests.clone();
    let (e2, w2) = (explore.clone(), writer.clone());
    let resolver: pigeon_core::ModelResolver = Arc::new(move |m: &str| {
        let p: Arc<dyn Provider> = match m {
            "mock:explore" => e2.clone(),
            "mock:writer" => w2.clone(),
            other => anyhow::bail!("unknown model {other}"),
        };
        Ok((p, m.to_string(), m.to_string()))
    });

    let parent = Arc::new(MockProvider::new(vec![
        MockProvider::tool_calls(&[
            (
                "t1",
                "task",
                json!({"agent": "explore", "description": "read a", "prompt": "What does a.txt say?"}),
            ),
            (
                "t2",
                "task",
                json!({"agent": "writer", "description": "write b", "prompt": "Create b.txt"}),
            ),
        ]),
        MockProvider::text("all done"),
    ]));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(pigeon_tools::fs::ReadFile));
    tools.register(Arc::new(pigeon_tools::fs::WriteFile));
    pigeon_tools::add_subagents(
        &mut tools,
        vec![
            def("explore", &["read_file"], "mock:explore"),
            def("writer", &["read_file", "write_file"], "mock:writer"),
        ],
    );
    let ctx = ToolCtx::new(project.clone(), Arc::new(pigeon_tools::HostExecutor::new()));
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Default, &[], &[])));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut agent = Agent::new(parent, tools, perms, ctx, AgentConfig::default(), tx);
    agent.model_resolver = Some(resolver);
    let w = SessionWriter::create(&t.path().join("sessions"), &project, "mock:parent").unwrap();
    let session = w.path.clone();
    agent.set_session(w);

    // The "UI": answers prompts and collects what it saw.
    let ui = tokio::spawn(async move {
        let (mut asked, mut nested) = (Vec::new(), Vec::new());
        while let Some(e) = rx.recv().await {
            match e {
                AgentEvent::PermissionRequest(a) => {
                    asked.push(a.summary.clone());
                    a.reply(PermissionReply::AllowOnce);
                }
                AgentEvent::SubAgent {
                    call_id,
                    agent,
                    event,
                    ..
                } => {
                    if let AgentEvent::ToolCallStarted { name, .. } = *event {
                        nested.push(format!("{call_id}:{agent}:{name}"));
                    }
                }
                AgentEvent::TurnFinished { .. } => break,
                _ => {}
            }
        }
        (asked, nested)
    });
    agent.run("go".into(), CancellationToken::new()).await;
    let (asked, mut nested) = ui.await.unwrap();

    let results: Vec<(String, String)> = agent
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            Block::ToolResult { id, output, .. } => Some((id.clone(), output.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        vec![
            ("t1".into(), "a.txt says hello".into()),
            ("t2".into(), "wrote b.txt".into())
        ]
    );
    nested.sort();
    assert_eq!(nested, vec!["t1:explore:read_file", "t2:writer:write_file"]);
    assert_eq!(asked.len(), 1);
    assert!(asked[0].starts_with("[writer] "), "{asked:?}");
    assert_eq!(
        std::fs::read_to_string(project.join("b.txt")).unwrap(),
        "x\n"
    );
    // The child only had its own tools (no task), and its own system prompt.
    let req = &explore_requests.lock().unwrap()[0];
    assert_eq!(
        req.tools
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        vec!["read_file"]
    );
    assert!(req.system.contains("You are explore."));
    // Child transcripts next to the parent's session.
    let tasks = session.with_extension("").join("tasks");
    assert_eq!(std::fs::read_dir(tasks).unwrap().count(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_model_falls_back_to_parent() {
    let t = tempfile::tempdir().unwrap();
    let parent = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call(
            "t1",
            "task",
            json!({"agent": "x", "description": "d", "prompt": "p"}),
        ),
        MockProvider::text("child answer"),
        MockProvider::text("parent done"),
    ]));
    let mut tools = ToolRegistry::new();
    pigeon_tools::add_subagents(&mut tools, vec![def("x", &[], "nope:model")]);
    let ctx = ToolCtx::new(
        t.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Default, &[], &[])));
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut agent = Agent::new(parent, tools, perms, ctx, AgentConfig::default(), tx);
    agent.model_resolver = Some(Arc::new(|m: &str| anyhow::bail!("no provider for {m}")));
    agent.run("go".into(), CancellationToken::new()).await;
    let out = agent
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .find_map(|b| match b {
            Block::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        out.starts_with("Note: nope:model was not available") && out.ends_with("child answer"),
        "{out}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_the_parent_stops_the_child() {
    let t = tempfile::tempdir().unwrap();
    let shared = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call(
            "t1",
            "task",
            json!({"agent": "x", "description": "d", "prompt": "write"}),
        ),
        MockProvider::tool_call("w1", "write_file", json!({"path": "c.txt", "content": "c"})),
        MockProvider::text("never"),
    ]));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(pigeon_tools::fs::WriteFile));
    let mut d = def("x", &["write_file"], "unused");
    d.model = None;
    pigeon_tools::add_subagents(&mut tools, vec![d]);
    let ctx = ToolCtx::new(
        t.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Default, &[], &[])));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut agent = Agent::new(shared, tools, perms, ctx, AgentConfig::default(), tx);
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    // Cancel as soon as the child asks (and never answer).
    let ui = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Some(e) = rx.recv().await {
            if let AgentEvent::PermissionRequest(a) = e {
                held.push(a);
                c2.cancel();
            }
        }
        held.len()
    });
    let stop = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        agent.run("go".into(), cancel),
    )
    .await
    .expect("cancel stops parent and child");
    assert_eq!(stop, pigeon_core::StopReason::Cancelled);
    assert!(!t.path().join("c.txt").exists());
    drop(agent);
    assert_eq!(ui.await.unwrap(), 1);
}
