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
