//! The LSP client, hub and tool against a fake language server (src/bin/test_server.rs).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pigeon_core::testing::MockProvider;
use pigeon_core::{
    Agent, AgentConfig, AgentEvent, Block, Mode, PermissionState, Tool, ToolCtx, ToolRegistry,
};
use pigeon_lsp::{LspHub, LspTool, ServerSpec};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const BIN: &str = env!("CARGO_BIN_EXE_pigeon-lsp-test-server");

fn spec(command: &str) -> ServerSpec {
    let mut extensions = BTreeMap::new();
    extensions.insert(".fk".to_string(), "fake".to_string());
    ServerSpec {
        name: "fake".into(),
        command: command.into(),
        args: vec![],
        extensions,
        env: BTreeMap::new(),
        initialization_options: Value::Null,
        settings: json!({"test": {"answer": 42}}),
        startup_timeout: Duration::from_secs(10),
        request_timeout: Duration::from_secs(10),
        diagnostics: true,
        install: Some("cargo install fake-ls".into()),
        install_note: None,
    }
}

fn results(agent: &Agent) -> Vec<String> {
    agent
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            Block::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn problems_after_edits() {
    let t = tempfile::tempdir().unwrap();
    let hub = Arc::new(LspHub::new(
        vec![spec(BIN)],
        t.path().to_path_buf(),
        Duration::from_secs(3),
    ));
    let provider = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call(
            "w",
            "write_file",
            json!({"path": "a.fk", "content": "fn main\n  ERROR here\n"}),
        ),
        MockProvider::tool_call(
            "e",
            "edit_file",
            json!({"path": "a.fk", "old_string": "ERROR here", "new_string": "ok now"}),
        ),
        MockProvider::text("done"),
    ]));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(pigeon_tools::fs::WriteFile));
    tools.register(Arc::new(pigeon_tools::edit::EditFile));
    let mut ctx = ToolCtx::new(
        t.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    pigeon_lsp::attach(&mut tools, &mut ctx, hub.clone());
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Bypass, &[], &[])));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut agent = Agent::new(provider, tools, perms, ctx, AgentConfig::default(), tx);
    agent.run("go".into(), CancellationToken::new()).await;
    let r = results(&agent);
    assert!(
        r[0].ends_with(
            "[diagnostics] 1 new problem in 1 file:\n- a.fk:2:1 error: found ERROR here (fake)"
        ),
        "{}",
        r[0]
    );
    assert!(
        r[1].ends_with("[diagnostics] No problems left in a.fk."),
        "{}",
        r[1]
    );
    let mut events = Vec::new();
    while let Ok(e) = rx.try_recv() {
        if let AgentEvent::Diagnostics(d) = e {
            events.push(d.len());
        }
    }
    assert_eq!(events, vec![1, 0]);
    hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(
        t.path().join("m.fk"),
        "fn main\n  helper(1)\nfn helper\n  WARN maybe\n",
    )
    .unwrap();
    let hub = Arc::new(LspHub::new(
        vec![spec(BIN)],
        t.path().to_path_buf(),
        Duration::from_secs(3),
    ));
    let tool = LspTool::new(hub.clone());
    let ctx = ToolCtx::new(
        t.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    let ask = |op: &str, line: u64, ch: u64| json!({"operation": op, "file": "m.fk", "line": line, "character": ch});
    assert_eq!(
        tool.call(ask("definition", 2, 4), &ctx).await.content,
        "m.fk:3:4  fn helper"
    );
    let refs = tool.call(ask("references", 2, 4), &ctx).await.content;
    assert_eq!(refs.lines().count(), 2, "{refs}");
    assert_eq!(
        tool.call(ask("hover", 2, 4), &ctx).await.content,
        "**helper**: a test symbol"
    );
    assert_eq!(
        tool.call(
            json!({"operation": "document_symbols", "file": "m.fk"}),
            &ctx
        )
        .await
        .content,
        "function main  (line 1)\nfunction helper  (line 3)"
    );
    let ws = tool
        .call(
            json!({"operation": "workspace_symbols", "file": "m.fk", "query": "help"}),
            &ctx,
        )
        .await
        .content;
    assert!(ws.starts_with("function helper  m.fk:3:4"), "{ws}");
    assert_eq!(
        tool.call(ask("incoming_calls", 3, 5), &ctx).await.content,
        "main  m.fk:1:4  fn main"
    );
    assert_eq!(
        tool.call(ask("outgoing_calls", 1, 5), &ctx).await.content,
        "helper  m.fk:3:4  fn helper"
    );
    assert_eq!(
        tool.call(ask("implementation", 2, 4), &ctx).await.content,
        "m.fk:3:4  fn helper"
    );
    let d = tool
        .call(json!({"operation": "diagnostics", "file": "m.fk"}), &ctx)
        .await
        .content;
    assert_eq!(d, "m.fk:4: warning: found WARN here");
    assert!(
        tool.call(json!({"operation": "definition", "file": "m.fk"}), &ctx)
            .await
            .is_error,
        "position required"
    );
    hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_server_says_how_to_install() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("x.fk"), "fn x\n").unwrap();
    std::fs::write(t.path().join("y.txt"), "hi\n").unwrap();
    let hub = Arc::new(LspHub::new(
        vec![spec("/nonexistent/fake-ls")],
        t.path().to_path_buf(),
        Duration::from_secs(1),
    ));
    let tool = LspTool::new(hub.clone());
    let ctx = ToolCtx::new(
        t.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    let out = tool
        .call(
            json!({"operation": "hover", "file": "x.fk", "line": 1, "character": 4}),
            &ctx,
        )
        .await;
    assert!(
        out.is_error
            && out
                .content
                .contains("fake isn't installed (install with `cargo install fake-ls`)"),
        "{}",
        out.content
    );
    assert!(matches!(
        hub.statuses()[0].state,
        pigeon_lsp::ServerState::Missing { .. }
    ));
    let other = tool
        .call(
            json!({"operation": "hover", "file": "y.txt", "line": 1, "character": 1}),
            &ctx,
        )
        .await;
    assert!(
        other
            .content
            .contains("no language server is set up for this file type")
    );
}

async fn install_flow(answer: &'static str) -> (Vec<String>, usize, bool) {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("m.fk"), "fn main\n").unwrap();
    let target = t.path().join("bin/fake-ls");
    let mut s = spec(target.to_str().unwrap());
    s.install = Some(format!(
        "mkdir -p {} && cp {BIN} {}",
        target.parent().unwrap().display(),
        target.display()
    ));
    let hub = Arc::new(LspHub::new(
        vec![s],
        t.path().to_path_buf(),
        Duration::from_secs(2),
    ));
    let provider = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call(
            "a",
            "lsp",
            json!({"operation": "hover", "file": "m.fk", "line": 1, "character": 4}),
        ),
        MockProvider::tool_call(
            "b",
            "lsp",
            json!({"operation": "hover", "file": "m.fk", "line": 1, "character": 4}),
        ),
        MockProvider::text("done"),
    ]));
    let mut tools = ToolRegistry::new();
    let mut ctx = ToolCtx::new(
        t.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    pigeon_lsp::attach(&mut tools, &mut ctx, hub.clone());
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Default, &[], &[])));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut agent = Agent::new(provider, tools, perms, ctx, AgentConfig::default(), tx);
    let ui = tokio::spawn(async move {
        let mut asked = 0;
        while let Some(e) = rx.recv().await {
            match e {
                AgentEvent::Question(q) => {
                    asked += 1;
                    assert!(
                        q.question
                            .question
                            .contains("Install it now with `mkdir -p")
                    );
                    q.reply(pigeon_core::QuestionReply::Chosen {
                        labels: vec![answer.into()],
                    });
                }
                AgentEvent::TurnFinished { .. } => break,
                _ => {}
            }
        }
        asked
    });
    agent.run("go".into(), CancellationToken::new()).await;
    let asked = ui.await.unwrap();
    hub.shutdown().await;
    let out = results(&agent);
    (out, asked, target.exists())
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_server_installed_after_approval() {
    let (r, asked, installed) = install_flow("Install").await;
    assert_eq!(asked, 1);
    assert!(installed);
    assert_eq!(r[0], "**main**: a test symbol");
    assert_eq!(r[1], "**main**: a test symbol");
}

#[tokio::test(flavor = "multi_thread")]
async fn declined_install_is_not_asked_again() {
    let (r, asked, installed) = install_flow("Not now").await;
    assert_eq!(asked, 1, "asked once per session");
    assert!(!installed);
    assert!(r[0].contains("isn't installed") && r[1].contains("isn't installed"));
}
