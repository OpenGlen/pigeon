//! The agent loop with todo_write: event to the UI, record in the session, restored on resume.

use std::sync::{Arc, Mutex};

use pigeon_core::session::{SessionWriter, load_todos};
use pigeon_core::testing::MockProvider;
use pigeon_core::{
    Agent, AgentConfig, AgentEvent, Mode, PermissionState, TodoStatus, ToolCtx, ToolRegistry,
};
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn todo_list_reaches_ui_and_session() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call(
            "t1",
            "todo_write",
            json!({"items": [{"content": "read code", "status": "done"}, {"content": "fix bug", "status": "in_progress"}, {"content": "run tests", "status": "pending"}]}),
        ),
        MockProvider::text("working on it"),
    ]));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(pigeon_tools::todo::TodoWrite));
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Plan, &[], &[])));
    let ctx = ToolCtx::new(
        dir.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut agent = Agent::new(provider, tools, perms, ctx, AgentConfig::default(), tx);
    let w = SessionWriter::create(&dir.path().join("s"), dir.path(), "mock:m").unwrap();
    let path = w.path.clone();
    agent.set_session(w);
    agent.run("do it".into(), CancellationToken::new()).await;

    let mut todos = None;
    while let Ok(e) = rx.try_recv() {
        if let AgentEvent::Todos(t) = e {
            todos = Some(t);
        }
    }
    let todos = todos.expect("Todos event (allowed in plan mode too)");
    assert_eq!(todos.len(), 3);
    assert_eq!(todos[1].status, TodoStatus::InProgress);
    assert_eq!(load_todos(&path), todos);
}

fn ask_agent(
    interactive: bool,
) -> (
    Agent,
    mpsc::UnboundedReceiver<AgentEvent>,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call(
            "q1",
            "ask_user",
            json!({"question": "Which database?", "options": [{"label": "SQLite"}, {"label": "Postgres"}]}),
        ),
        MockProvider::text("ok"),
    ]));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(pigeon_tools::ask::AskUser));
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Default, &[], &[])));
    let ctx = ToolCtx::new(
        dir.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    let (tx, rx) = mpsc::unbounded_channel();
    let config = AgentConfig {
        interactive,
        ..AgentConfig::default()
    };
    (Agent::new(provider, tools, perms, ctx, config, tx), rx, dir)
}

fn tool_result(agent: &Agent) -> String {
    agent
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .find_map(|b| match b {
            pigeon_core::Block::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        })
        .unwrap()
}

#[tokio::test]
async fn ask_user_answered_in_the_ui() {
    let (mut agent, mut rx, _d) = ask_agent(true);
    let ui = tokio::spawn(async move {
        let mut answered = None;
        while let Some(e) = rx.recv().await {
            match e {
                AgentEvent::Question(q) => {
                    assert_eq!(q.question.options.len(), 2);
                    q.reply(pigeon_core::QuestionReply::Chosen {
                        labels: vec!["Postgres".into()],
                    });
                }
                AgentEvent::QuestionAnswered { id, answer } => answered = Some((id, answer)),
                AgentEvent::TurnFinished { .. } => break,
                _ => {}
            }
        }
        answered
    });
    agent.run("go".into(), CancellationToken::new()).await;
    assert_eq!(tool_result(&agent), "The user chose: Postgres");
    assert_eq!(ui.await.unwrap(), Some(("q1".into(), "Postgres".into())));
}

#[tokio::test]
async fn ask_user_without_a_user() {
    let (mut agent, _rx, _d) = ask_agent(false);
    agent.run("go".into(), CancellationToken::new()).await;
    assert_eq!(tool_result(&agent), pigeon_tools::ask::NO_USER);
}

#[tokio::test]
async fn skill_folders_are_readable_without_asking() {
    let t = tempfile::tempdir().unwrap();
    let project = t.path().join("proj");
    let skill = t.path().join("skills/pdf");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("ref.md"), "reference text").unwrap();
    std::fs::write(t.path().join("secret.txt"), "nope").unwrap();
    let provider = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call(
            "r1",
            "read_file",
            json!({"path": skill.join("ref.md").display().to_string()}),
        ),
        MockProvider::tool_call(
            "r2",
            "read_file",
            json!({"path": t.path().join("secret.txt").display().to_string()}),
        ),
        MockProvider::text("done"),
    ]));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(pigeon_tools::fs::ReadFile));
    let mut ctx = ToolCtx::new(project.clone(), Arc::new(pigeon_tools::HostExecutor::new()));
    ctx.read_roots = Arc::new(vec![skill.clone()]);
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Default, &[], &[])));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut agent = Agent::new(provider, tools, perms, ctx, AgentConfig::default(), tx);
    let ui = tokio::spawn(async move {
        let mut asked = Vec::new();
        while let Some(e) = rx.recv().await {
            match e {
                AgentEvent::PermissionRequest(a) => {
                    asked.push(a.call_id.clone());
                    a.reply(pigeon_core::PermissionReply::Deny { note: None });
                }
                AgentEvent::TurnFinished { .. } => break,
                _ => {}
            }
        }
        asked
    });
    agent.run("read".into(), CancellationToken::new()).await;
    assert_eq!(
        ui.await.unwrap(),
        vec!["r2".to_string()],
        "only the file outside the skill folder asks"
    );
    let outputs: Vec<String> = agent
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            pigeon_core::Block::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        })
        .collect();
    assert!(outputs[0].contains("reference text"));
}
