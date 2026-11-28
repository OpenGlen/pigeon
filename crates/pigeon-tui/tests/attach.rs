//! G5: the TUI's attach bridge against a real pigeond (mock models).
#![cfg(unix)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use pigeon_client::Client;
use pigeon_core::testing::MockProvider;
use pigeon_core::{AgentEvent, PermissionReply, Provider};
use pigeon_daemon::{Daemon, Options, server};
use pigeon_protocol::{AgentInfo, Answer, ApprovalInfo, CreateAgent, methods};
use pigeon_tui::Remote;
use serde_json::{Value, json};
use tokio::sync::mpsc;

struct Env {
    _tmp: tempfile::TempDir,
    project: std::path::PathBuf,
    endpoint: std::path::PathBuf,
}

async fn start() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let dirs = pigeon_config::Dirs {
        config: tmp.path().join("cfg"),
        data: tmp.path().join("data"),
        state: tmp.path().join("state"),
    };
    // Tests must not start the developer's own MCP servers.
    std::fs::create_dir_all(tmp.path().join("cfg")).unwrap();
    std::fs::write(
        tmp.path().join("cfg/config.toml"),
        "[mcp]\nimport_claude = false\n",
    )
    .unwrap();
    let endpoint = tmp.path().join("pigeond.sock");
    let factory: pigeon_daemon::ProviderFactory = Arc::new(|model: &str| -> Arc<dyn Provider> {
        match model {
            "mock:writer" => Arc::new(MockProvider::new(vec![
                MockProvider::tool_call(
                    "w1",
                    "write_file",
                    json!({"path": "out.txt", "content": "hello\n"}),
                ),
                MockProvider::text("wrote it"),
            ])),
            "mock:shell" => Arc::new(MockProvider::new(vec![
                MockProvider::tool_call("s1", "shell", json!({"command": "echo hi"})),
                MockProvider::text("after the shell call"),
            ])),
            "mock:ask" => Arc::new(MockProvider::new(vec![
                MockProvider::tool_call(
                    "q1",
                    "ask_user",
                    json!({"question": "Which?", "options": [{"label": "A"}, {"label": "B"}]}),
                ),
                MockProvider::text("thanks"),
            ])),
            other => panic!("unexpected model {other}"),
        }
    });
    let daemon = Daemon::new(Options {
        dirs,
        endpoint: endpoint.clone(),
        idle: None,
        provider_factory: Some(factory),
        memory_ledger: true,
    })
    .unwrap();
    tokio::spawn(server::serve(daemon));
    for _ in 0..50 {
        if endpoint.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Env {
        _tmp: tmp,
        project: project.canonicalize().unwrap(),
        endpoint,
    }
}

async fn next(
    rx: &mut mpsc::UnboundedReceiver<AgentEvent>,
    want: impl Fn(&AgentEvent) -> bool,
) -> AgentEvent {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let e = rx.recv().await.expect("bridge closed");
            if want(&e) {
                return e;
            }
        }
    })
    .await
    .expect("timed out waiting for an event")
}

fn remote(
    env: &Env,
    client: Client,
    id: Option<String>,
    model: &str,
) -> (Remote, mpsc::UnboundedReceiver<AgentEvent>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let r = Remote {
        client: Arc::new(client),
        agent_id: Arc::new(Mutex::new(id)),
        project: env.project.display().to_string(),
        model: Some(model.into()),
        mode: None,
        tx,
    };
    (r, rx)
}

#[tokio::test(flavor = "multi_thread")]
async fn new_agent_and_approval_from_the_tui() {
    let env = start().await;
    let (r, mut rx) = remote(
        &env,
        Client::connect(&env.endpoint).await.unwrap(),
        None,
        "mock:writer",
    );
    pigeon_tui::remote::start(&r).await.unwrap();
    r.send("write out.txt".into(), vec![]);
    // The service's approval shows up as the TUI's normal prompt.
    let AgentEvent::PermissionRequest(ask) =
        next(&mut rx, |e| matches!(e, AgentEvent::PermissionRequest(_))).await
    else {
        unreachable!()
    };
    assert_eq!(ask.tool, "write_file");
    ask.reply(PermissionReply::AllowOnce);
    next(&mut rx, |e| {
        matches!(
            e,
            AgentEvent::ToolCallFinished {
                is_error: false,
                ..
            }
        )
    })
    .await;
    let mut text = String::new();
    while let AgentEvent::TextDelta(t) = next(&mut rx, |e| {
        matches!(
            e,
            AgentEvent::TextDelta(_) | AgentEvent::TurnFinished { .. }
        )
    })
    .await
    {
        text.push_str(&t);
    }
    assert_eq!(text, "wrote it");
    assert_eq!(
        std::fs::read_to_string(env.project.join("out.txt")).unwrap(),
        "hello\n"
    );
    assert!(r.id().is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn attach_to_a_waiting_agent_and_see_it_answered_elsewhere() {
    let env = start().await;
    // Started somewhere else (the desktop app or `pigeon sessions new`).
    let other = Client::connect(&env.endpoint).await.unwrap();
    let info: AgentInfo = other
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: env.project.display().to_string(),
                prompt: Some("run it".into()),
                model: Some("mock:shell".into()),
                mode: None,
                title: None,
            },
        )
        .await
        .unwrap();
    let mut approval = None;
    for _ in 0..100 {
        let list: Vec<ApprovalInfo> = other
            .call(methods::APPROVALS_LIST, json!({}))
            .await
            .unwrap();
        if let Some(a) = list.into_iter().find(|a| a.agent_id == info.id) {
            approval = Some(a);
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let approval = approval.expect("approval");

    // Attaching shows the approval that was already waiting.
    let (r, mut rx) = remote(
        &env,
        Client::connect(&env.endpoint).await.unwrap(),
        Some(info.id.clone()),
        "mock:shell",
    );
    pigeon_tui::remote::start(&r).await.unwrap();
    let AgentEvent::PermissionRequest(ask) =
        next(&mut rx, |e| matches!(e, AgentEvent::PermissionRequest(_))).await
    else {
        unreachable!()
    };
    assert_eq!(ask.call_id, "s1");

    // Answered in the other window: the TUI hears the decision (and closes its prompt).
    let _: Value = other
        .call(
            methods::APPROVALS_ANSWER,
            json!({"approval_id": approval.id, "answer": Answer::AllowOnce}),
        )
        .await
        .unwrap();
    let AgentEvent::PermissionDecided { id, decision } = next(&mut rx, |e| {
        matches!(e, AgentEvent::PermissionDecided { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!((id.as_str(), decision.as_str()), ("s1", "allowed once"));
    next(&mut rx, |e| matches!(e, AgentEvent::TurnFinished { .. })).await;
    // A late reply from the stale prompt is harmless.
    ask.reply(PermissionReply::Deny { note: None });
}

#[tokio::test(flavor = "multi_thread")]
async fn question_from_pigeond_answered_in_the_tui() {
    let env = start().await;
    let (r, mut rx) = remote(
        &env,
        Client::connect(&env.endpoint).await.unwrap(),
        None,
        "mock:ask",
    );
    pigeon_tui::remote::start(&r).await.unwrap();
    r.send("ask me".into(), vec![]);
    let AgentEvent::Question(ask) = next(&mut rx, |e| matches!(e, AgentEvent::Question(_))).await
    else {
        unreachable!()
    };
    assert_eq!(ask.question.options.len(), 2);
    ask.reply(pigeon_core::QuestionReply::Chosen {
        labels: vec!["B".into()],
    });
    let AgentEvent::QuestionAnswered { answer, .. } = next(&mut rx, |e| {
        matches!(e, AgentEvent::QuestionAnswered { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(answer, "B");
    next(&mut rx, |e| matches!(e, AgentEvent::TurnFinished { .. })).await;
}
