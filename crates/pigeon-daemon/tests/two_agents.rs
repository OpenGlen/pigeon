//! G1 acceptance: two agents through pigeond at once, approvals over the socket.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use pigeon_client::Client;
use pigeon_core::Provider;
use pigeon_core::testing::MockProvider;
use pigeon_daemon::{Daemon, Options, server};
use pigeon_protocol::{
    AgentInfo, AgentStatus, Answer, AnswerApproval, ApprovalInfo, CreateAgent, DaemonStatus,
    EventEnvelope, SendMessage, Subscribe, kinds, methods,
};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

/// Panics on its first answer, works after that.
struct Crash(std::sync::atomic::AtomicBool);

#[async_trait::async_trait]
impl Provider for Crash {
    fn name(&self) -> &str {
        "crash"
    }
    async fn stream(
        &self,
        req: pigeon_core::ProviderRequest,
    ) -> anyhow::Result<pigeon_core::EventStream> {
        if !self.0.swap(true, std::sync::atomic::Ordering::SeqCst) {
            panic!("the provider crashed (on purpose)");
        }
        MockProvider::new(vec![MockProvider::text("fine now")])
            .stream(req)
            .await
    }
}

struct Env {
    _tmp: tempfile::TempDir,
    project: std::path::PathBuf,
    endpoint: std::path::PathBuf,
    daemon: Daemon,
}

async fn start() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("seed.txt"), "seed\n").unwrap();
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
            "mock:reader" => Arc::new(MockProvider::new(vec![
                MockProvider::tool_call("r1", "read_file", json!({"path": "seed.txt"})),
                MockProvider::text("read it"),
                MockProvider::text("second answer"),
            ])),
            "mock:shell" => Arc::new(MockProvider::new(vec![
                MockProvider::tool_call("s1", "shell", json!({"command": "echo hi"})),
                MockProvider::text("never reached"),
            ])),
            "mock:todo" => Arc::new(MockProvider::new(vec![
                MockProvider::tool_call(
                    "t1",
                    "todo_write",
                    json!({"items": [{"content": "one", "status": "done"}, {"content": "two", "status": "in_progress"}]}),
                ),
                MockProvider::text("planned"),
            ])),
            "mock:ask" => Arc::new(MockProvider::new(vec![
                MockProvider::tool_call(
                    "q1",
                    "ask_user",
                    json!({"question": "Which database?", "options": [{"label": "SQLite"}, {"label": "Postgres"}]}),
                ),
                MockProvider::text("using it"),
            ])),
            // Parent and child share this script (the child inherits the model).
            "mock:delegate" => Arc::new(MockProvider::new(vec![
                MockProvider::tool_call(
                    "t1",
                    "task",
                    json!({"agent": "general", "description": "write it", "prompt": "write sub.txt"}),
                ),
                MockProvider::tool_call(
                    "w1",
                    "write_file",
                    json!({"path": "sub.txt", "content": "from child\n"}),
                ),
                MockProvider::text("child wrote sub.txt"),
                MockProvider::text("parent done"),
            ])),
            "mock:mcp" => Arc::new(MockProvider::new(vec![
                MockProvider::tool_calls(&[
                    ("m1", "mcp__test__echo", json!({"text": "from pigeond"})),
                    ("m2", "mcp__test__store", json!({"key": "k"})),
                ]),
                MockProvider::text("used mcp"),
            ])),
            "mock:bg" => Arc::new(MockProvider::new(vec![
                MockProvider::tool_call(
                    "b1",
                    "shell",
                    json!({"command": "echo server-ready; sleep 60 & echo $! > child.pid; wait", "run_in_background": true}),
                ),
                MockProvider::text("started"),
            ])),
            "mock:wake" => Arc::new(MockProvider::new(vec![
                MockProvider::tool_call(
                    "b1",
                    "shell",
                    json!({"command": "sleep 1; echo built", "run_in_background": true}),
                ),
                MockProvider::text("started"),
                MockProvider::text("the build is done"),
            ])),
            "mock:move" => Arc::new(MockProvider::new(vec![
                MockProvider::tool_call("m1", "shell", json!({"command": "sleep 3; echo built"})),
                MockProvider::text("went on"),
                MockProvider::text("the build is done"),
            ])),
            "mock:two-asks" => Arc::new(MockProvider::new(vec![
                // Two sub-agents ask at the same time.
                MockProvider::tool_calls(&[
                    (
                        "t1",
                        "task",
                        json!({"agent": "general", "description": "a", "prompt": "a"}),
                    ),
                    (
                        "t2",
                        "task",
                        json!({"agent": "general", "description": "b", "prompt": "b"}),
                    ),
                ]),
                MockProvider::tool_call(
                    "w1",
                    "write_file",
                    json!({"path": "a.txt", "content": "a"}),
                ),
                MockProvider::tool_call(
                    "w2",
                    "write_file",
                    json!({"path": "b.txt", "content": "b"}),
                ),
                MockProvider::text("one done"),
                MockProvider::text("two done"),
                MockProvider::text("all done"),
            ])),
            "mock:crash" => Arc::new(Crash(std::sync::atomic::AtomicBool::new(false))),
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
    tokio::spawn(server::serve(daemon.clone()));
    for _ in 0..50 {
        if endpoint.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Env {
        _tmp: tmp,
        project,
        endpoint,
        daemon,
    }
}

async fn next_matching(
    rx: &mut UnboundedReceiver<EventEnvelope>,
    f: impl Fn(&EventEnvelope) -> bool,
) -> EventEnvelope {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let e = rx.recv().await.expect("event stream ended");
            if f(&e) {
                return e;
            }
        }
    })
    .await
    .expect("timed out waiting for an event")
}

fn is_status(e: &EventEnvelope, id: &str, s: AgentStatus) -> bool {
    e.kind == kinds::AGENT_UPDATED
        && e.agent_id.as_deref() == Some(id)
        && e.data["status"] == json!(s.label())
}

#[tokio::test(flavor = "multi_thread")]
async fn two_agents_with_approvals_over_the_socket() {
    let env = start().await;
    let client = Client::connect(&env.endpoint).await.unwrap();
    let mut events = client.subscribe(Subscribe::default()).await.unwrap();
    let project = env.project.display().to_string();

    let writer: AgentInfo = client
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: project.clone(),
                prompt: Some("write a file".into()),
                model: Some("mock:writer".into()),
                mode: None,
                title: None,
            },
        )
        .await
        .unwrap();
    let reader: AgentInfo = client
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: project.clone(),
                prompt: Some("read the seed".into()),
                model: Some("mock:reader".into()),
                mode: None,
                title: Some("Reader".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(reader.title, "Reader");
    assert_eq!(writer.title, "write a file");

    // The writer needs approval; the reader finishes on its own meanwhile.
    let added = next_matching(&mut events, |e| e.kind == kinds::APPROVAL_ADDED).await;
    let approval: ApprovalInfo = serde_json::from_value(added.data).unwrap();
    assert_eq!(approval.agent_id, writer.id);
    assert_eq!(approval.request.tool, "write_file");
    let pending: Vec<ApprovalInfo> = client
        .call(methods::APPROVALS_LIST, json!({}))
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    let agents: Vec<AgentInfo> = client.call(methods::AGENTS_LIST, json!({})).await.unwrap();
    assert_eq!(
        agents.iter().find(|a| a.id == writer.id).unwrap().status,
        AgentStatus::Waiting
    );

    let _: Value = client
        .call(
            methods::APPROVALS_ANSWER,
            AnswerApproval {
                approval_id: approval.id.clone(),
                answer: Answer::AllowProject,
                note: None,
            },
        )
        .await
        .unwrap();
    next_matching(&mut events, |e| is_status(e, &writer.id, AgentStatus::Done)).await;

    // Both agents finish (the reader may report Done a moment after the writer).
    let mut agents: Vec<AgentInfo> = Vec::new();
    for _ in 0..50 {
        agents = client.call(methods::AGENTS_LIST, json!({})).await.unwrap();
        if agents.iter().all(|a| a.status == AgentStatus::Done) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    for a in &agents {
        assert_eq!(a.status, AgentStatus::Done, "{} is {:?}", a.title, a.status);
        assert_eq!(a.steps, 1);
    }
    assert_eq!(
        std::fs::read_to_string(env.project.join("out.txt")).unwrap(),
        "hello\n"
    );
    // "Allow in this project" saved a rule, in Pigeon's data and not in the project.
    let rules: Vec<pigeon_protocol::RuleInfo> = client
        .call(methods::RULES_LIST, json!({"project": env.project}))
        .await
        .unwrap();
    assert!(rules.iter().any(|r| r.rule == "write_file"
        && r.scope == "project"
        && !r.file.starts_with(&env.project.display().to_string())));
    assert!(!env.project.join(".pigeon").exists());

    // Follow-up message to an existing agent.
    let _: Value = client
        .call(
            methods::AGENTS_SEND,
            SendMessage {
                agent_id: reader.id.clone(),
                text: "again".into(),
                images: vec![],
            },
        )
        .await
        .unwrap();
    let e = next_matching(&mut events, |e| {
        e.kind == kinds::AGENT
            && e.agent_id.as_deref() == Some(reader.id.as_str())
            && e.data["type"] == "assistant_message"
            // Earlier answers may still be on their way.
            && e.data["message"]["content"][0]["text"] == "second answer"
    })
    .await;
    assert_eq!(e.data["message"]["content"][0]["text"], "second answer");
    // The event can arrive just before the message is stored.
    let mut history: pigeon_protocol::History = client
        .call(methods::AGENTS_HISTORY, json!({"agent_id": reader.id}))
        .await
        .unwrap();
    for _ in 0..50 {
        if history.messages.len() >= 5 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        history = client
            .call(methods::AGENTS_HISTORY, json!({"agent_id": reader.id}))
            .await
            .unwrap();
    }
    assert!(history.messages.len() >= 5);

    // A second client can replay everything it missed.
    let late = Client::connect(&env.endpoint).await.unwrap();
    let mut replay = late
        .subscribe(Subscribe {
            after_seq: Some(0),
            agent_id: Some(writer.id.clone()),
        })
        .await
        .unwrap();
    let first = next_matching(&mut replay, |_| true).await;
    assert_eq!(first.kind, kinds::AGENT_CREATED);
    assert_eq!(first.agent_id.as_deref(), Some(writer.id.as_str()));

    let status: DaemonStatus = client
        .call(methods::DAEMON_STATUS, json!({}))
        .await
        .unwrap();
    assert_eq!((status.agents, status.running, status.waiting), (2, 0, 0));
    assert!(status.clients >= 2);
    let summary: pigeon_protocol::LedgerSummary = client
        .call(methods::LEDGER_SUMMARY, json!({}))
        .await
        .unwrap();
    assert!(summary.tool_calls_today >= 2);
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_waiting_agent_cancels_its_approval() {
    let env = start().await;
    let client = Client::connect(&env.endpoint).await.unwrap();
    let mut events = client.subscribe(Subscribe::default()).await.unwrap();
    let a: AgentInfo = client
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: env.project.display().to_string(),
                prompt: Some("run".into()),
                model: Some("mock:shell".into()),
                mode: None,
                title: None,
            },
        )
        .await
        .unwrap();
    next_matching(&mut events, |e| e.kind == kinds::APPROVAL_ADDED).await;
    let _: Value = client
        .call(methods::AGENTS_STOP, json!({"agent_id": a.id}))
        .await
        .unwrap();
    let resolved = next_matching(&mut events, |e| e.kind == kinds::APPROVAL_RESOLVED).await;
    assert_eq!(resolved.data["answer"], "cancelled");
    next_matching(&mut events, |e| is_status(e, &a.id, AgentStatus::Stopped)).await;
    let pending: Vec<ApprovalInfo> = client
        .call(methods::APPROVALS_LIST, json!({}))
        .await
        .unwrap();
    assert!(pending.is_empty());
    // Unknown methods and bad params come back as errors, not hangs.
    assert!(client.call::<_, Value>("nope", json!({})).await.is_err());
    assert!(
        client
            .call::<_, Value>(methods::AGENTS_SEND, json!({"x": 1}))
            .await
            .is_err()
    );
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn rules_and_refusing_a_second_daemon() {
    let env = start().await;
    let client = Client::connect(&env.endpoint).await.unwrap();
    let project = env.project.display().to_string();
    let r: Value = client
        .call(
            methods::RULES_ADD,
            json!({"project": project, "effect": "deny", "rule": "shell:rm -rf*"}),
        )
        .await
        .unwrap();
    assert_eq!(r["changed"], true);
    let rules: Vec<pigeon_protocol::RuleInfo> = client
        .call(methods::RULES_LIST, json!({"project": project}))
        .await
        .unwrap();
    assert!(
        rules
            .iter()
            .any(|x| x.rule == "shell:rm -rf*" && x.scope == "project")
    );
    let r: Value = client
        .call(
            methods::RULES_REMOVE,
            json!({"project": project, "effect": "deny", "rule": "shell:rm -rf*"}),
        )
        .await
        .unwrap();
    assert_eq!(r["changed"], true);
    // A second daemon on the same socket refuses to start.
    let second = Daemon::new(Options {
        dirs: pigeon_config::Dirs {
            config: env.project.join("c"),
            data: env.project.join("d"),
            state: env.project.join("s"),
        },
        endpoint: env.endpoint.clone(),
        idle: None,
        provider_factory: None,
        memory_ledger: true,
    })
    .unwrap();
    let err = server::serve(second).await.unwrap_err();
    assert!(err.to_string().contains("already running"), "{err}");
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn final_answer_arrives_before_done() {
    for _ in 0..20 {
        let env = start().await;
        let client = Client::connect(&env.endpoint).await.unwrap();
        let mut events = client.subscribe(Subscribe::default()).await.unwrap();
        let a: AgentInfo = client
            .call(
                methods::AGENTS_CREATE,
                CreateAgent {
                    project: env.project.display().to_string(),
                    prompt: Some("read".into()),
                    model: Some("mock:reader".into()),
                    mode: None,
                    title: None,
                },
            )
            .await
            .unwrap();
        let mut saw_answer = false;
        loop {
            let e = next_matching(&mut events, |e| {
                e.agent_id.as_deref() == Some(a.id.as_str())
            })
            .await;
            if e.kind == kinds::AGENT
                && e.data["type"] == "assistant_message"
                && e.data["message"]["content"][0]["text"] == "read it"
            {
                saw_answer = true;
            }
            if is_status(&e, &a.id, AgentStatus::Done) {
                assert!(
                    saw_answer,
                    "status became done before the final answer was published"
                );
                break;
            }
        }
        env.daemon.0.shutdown.cancel();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_a_subscribed_client_is_noticed() {
    let env = start().await;
    let watcher = Client::connect(&env.endpoint).await.unwrap();
    let _events = watcher.subscribe(Subscribe::default()).await.unwrap();
    let probe = Client::connect(&env.endpoint).await.unwrap();
    let s: DaemonStatus = probe.call(methods::DAEMON_STATUS, json!({})).await.unwrap();
    assert_eq!(s.clients, 2);
    drop(_events);
    drop(watcher);
    let mut clients = 2;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let s: DaemonStatus = probe.call(methods::DAEMON_STATUS, json!({})).await.unwrap();
        clients = s.clients;
        if clients == 1 {
            break;
        }
    }
    assert_eq!(clients, 1, "the closed subscriber is still counted");
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn projects_sessions_and_resume() {
    let env = start().await;
    let client = Client::connect(&env.endpoint).await.unwrap();
    let mut events = client.subscribe(Subscribe::default()).await.unwrap();
    let project = env.project.canonicalize().unwrap().display().to_string();
    let a: AgentInfo = client
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: project.clone(),
                prompt: Some("read the seed".into()),
                model: Some("mock:reader".into()),
                mode: None,
                title: None,
            },
        )
        .await
        .unwrap();
    next_matching(&mut events, |e| is_status(e, &a.id, AgentStatus::Done)).await;
    let _: Value = client
        .call(methods::AGENTS_ARCHIVE, json!({"agent_id": a.id}))
        .await
        .unwrap();

    let projects: Vec<pigeon_protocol::ProjectSummary> = client
        .call(methods::PROJECTS_LIST, json!({}))
        .await
        .unwrap();
    let p = projects
        .iter()
        .find(|p| p.path == project)
        .unwrap_or_else(|| panic!("project {project} not in {projects:#?}"));
    assert_eq!((p.sessions, p.agents), (1, 0));
    let sessions: Vec<pigeon_protocol::SessionSummary> = client
        .call(methods::SESSIONS_LIST, json!({}))
        .await
        .unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].project, project);
    assert_eq!(sessions[0].title, "read the seed");

    let resumed: AgentInfo = client
        .call(
            methods::AGENTS_RESUME,
            json!({"session_path": sessions[0].path, "prompt": "once more"}),
        )
        .await
        .unwrap();
    assert_eq!(resumed.title, "read the seed");
    assert_eq!(resumed.model, "mock:reader");
    next_matching(&mut events, |e| {
        is_status(e, &resumed.id, AgentStatus::Done)
    })
    .await;
    let h: pigeon_protocol::History = client
        .call(methods::AGENTS_HISTORY, json!({"agent_id": resumed.id}))
        .await
        .unwrap();
    // old conversation (4 messages) + new request (user, tool call, tool result, answer)
    assert!(h.messages.len() >= 8, "{}", h.messages.len());
    assert!(
        client
            .call::<_, Value>(
                methods::AGENTS_RESUME,
                json!({"session_path": sessions[0].path})
            )
            .await
            .is_err(),
        "can't open the same session twice"
    );
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_read_and_write() {
    let env = start().await;
    let client = Client::connect(&env.endpoint).await.unwrap();
    let _: Value = client
        .call(
            methods::CONFIG_SET,
            json!({"key": "mode", "value": "accept-edits"}),
        )
        .await
        .unwrap();
    let _: Value = client
        .call(
            methods::CONFIG_SET,
            json!({"key": "idle_minutes", "value": "5"}),
        )
        .await
        .unwrap();
    let s: pigeon_protocol::GlobalSettings =
        client.call(methods::CONFIG_GET, json!({})).await.unwrap();
    assert_eq!(s.mode.as_deref(), Some("accept-edits"));
    assert_eq!(s.idle_minutes, Some(5));
    assert!(
        client
            .call::<_, Value>(methods::CONFIG_SET, json!({"key": "mode", "value": "yolo"}))
            .await
            .is_err()
    );
    assert!(
        client
            .call::<_, Value>(methods::CONFIG_SET, json!({"key": "nope", "value": "1"}))
            .await
            .is_err()
    );
    let _: Value = client
        .call(methods::CONFIG_SET, json!({"key": "mode", "value": ""}))
        .await
        .unwrap();
    let s: pigeon_protocol::GlobalSettings =
        client.call(methods::CONFIG_GET, json!({})).await.unwrap();
    assert_eq!(s.mode, None);
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn task_list_shows_in_agent_info() {
    let env = start().await;
    let client = Client::connect(&env.endpoint).await.unwrap();
    let mut events = client.subscribe(Subscribe::default()).await.unwrap();
    let a: AgentInfo = client
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: env.project.display().to_string(),
                prompt: Some("plan".into()),
                model: Some("mock:todo".into()),
                mode: None,
                title: None,
            },
        )
        .await
        .unwrap();
    next_matching(&mut events, |e| is_status(e, &a.id, AgentStatus::Done)).await;
    let list: Vec<AgentInfo> = client.call(methods::AGENTS_LIST, json!({})).await.unwrap();
    let info = list.iter().find(|x| x.id == a.id).unwrap();
    assert_eq!(
        pigeon_core::todo_progress(&info.todos),
        (1, 2, Some("two".into()))
    );
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn question_answered_over_the_socket() {
    use pigeon_protocol::QuestionInfo;
    let env = start().await;
    let client = Client::connect(&env.endpoint).await.unwrap();
    let mut events = client.subscribe(Subscribe::default()).await.unwrap();
    let a: AgentInfo = client
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: env.project.display().to_string(),
                prompt: Some("pick".into()),
                model: Some("mock:ask".into()),
                mode: None,
                title: None,
            },
        )
        .await
        .unwrap();
    let e = next_matching(&mut events, |e| e.kind == kinds::QUESTION_ADDED).await;
    let q: QuestionInfo = serde_json::from_value(e.data).unwrap();
    assert_eq!(q.question.question, "Which database?");
    let list: Vec<QuestionInfo> = client
        .call(methods::QUESTIONS_LIST, json!({}))
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    let agents: Vec<AgentInfo> = client.call(methods::AGENTS_LIST, json!({})).await.unwrap();
    assert_eq!(
        agents.iter().find(|x| x.id == a.id).unwrap().status,
        AgentStatus::Waiting
    );
    // Not an option: refused, question stays.
    assert!(
        client
            .call::<_, Value>(
                methods::QUESTIONS_ANSWER,
                json!({"question_id": q.id, "reply": {"type": "chosen", "labels": ["MySQL"]}})
            )
            .await
            .is_err()
    );
    let _: Value = client
        .call(
            methods::QUESTIONS_ANSWER,
            json!({"question_id": q.id, "reply": {"type": "chosen", "labels": ["Postgres"]}}),
        )
        .await
        .unwrap();
    next_matching(&mut events, |e| is_status(e, &a.id, AgentStatus::Done)).await;
    let h: pigeon_protocol::History = client
        .call(methods::AGENTS_HISTORY, json!({"agent_id": a.id}))
        .await
        .unwrap();
    let result = h
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .find_map(|b| match b {
            pigeon_core::Block::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        });
    assert_eq!(result.as_deref(), Some("The user chose: Postgres"));
    let list: Vec<QuestionInfo> = client
        .call(methods::QUESTIONS_LIST, json!({}))
        .await
        .unwrap();
    assert!(list.is_empty());
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn slash_skill_is_expanded_by_the_service() {
    let env = start().await;
    let skill = env.project.join(".pigeon/skills/greet");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: greet\ndescription: Say hello\n---\nAlways greet in French.",
    )
    .unwrap();
    let client = Client::connect(&env.endpoint).await.unwrap();
    let mut events = client.subscribe(Subscribe::default()).await.unwrap();
    let a: AgentInfo = client
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: env.project.display().to_string(),
                prompt: Some("/greet the team".into()),
                model: Some("mock:reader".into()),
                mode: None,
                title: None,
            },
        )
        .await
        .unwrap();
    next_matching(&mut events, |e| is_status(e, &a.id, AgentStatus::Done)).await;
    let h: pigeon_protocol::History = client
        .call(methods::AGENTS_HISTORY, json!({"agent_id": a.id}))
        .await
        .unwrap();
    let first = h.messages[0].text();
    assert!(
        first.contains("<skill name=\"greet\">") && first.contains("Always greet in French."),
        "{first}"
    );
    assert!(first.ends_with("The user's request: the team"));
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn sub_agent_approval_answered_over_the_socket() {
    let env = start().await;
    let client = Client::connect(&env.endpoint).await.unwrap();
    let mut events = client.subscribe(Subscribe::default()).await.unwrap();
    let a: AgentInfo = client
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: env.project.display().to_string(),
                prompt: Some("delegate".into()),
                model: Some("mock:delegate".into()),
                mode: None,
                title: None,
            },
        )
        .await
        .unwrap();
    let e = next_matching(&mut events, |e| e.kind == kinds::APPROVAL_ADDED).await;
    let ap: ApprovalInfo = serde_json::from_value(e.data).unwrap();
    assert_eq!(ap.agent_id, a.id);
    assert!(
        ap.request.summary.starts_with("[general] "),
        "{}",
        ap.request.summary
    );
    let _: Value = client
        .call(
            methods::APPROVALS_ANSWER,
            AnswerApproval {
                approval_id: ap.id,
                answer: Answer::AllowOnce,
                note: None,
            },
        )
        .await
        .unwrap();
    next_matching(&mut events, |e| is_status(e, &a.id, AgentStatus::Done)).await;
    assert_eq!(
        std::fs::read_to_string(env.project.join("sub.txt")).unwrap(),
        "from child\n"
    );
    let list: Vec<AgentInfo> = client.call(methods::AGENTS_LIST, json!({})).await.unwrap();
    let info = list.iter().find(|x| x.id == a.id).unwrap();
    assert!(
        info.recent.iter().any(|r| r.tool == "general › write_file"),
        "{:?}",
        info.recent
    );
    let h: pigeon_protocol::History = client
        .call(methods::AGENTS_HISTORY, json!({"agent_id": a.id}))
        .await
        .unwrap();
    let task_result = h
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .find_map(|b| match b {
            pigeon_core::Block::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        });
    assert_eq!(task_result.as_deref(), Some("child wrote sub.txt"));
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn skills_and_subagents_over_the_socket() {
    use pigeon_core::skills::{SkillEntry, SubAgentDef};
    let env = start().await;
    let skill = env.project.join(".pigeon/skills/greet");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: greet\ndescription: Say hello\n---\nHi.",
    )
    .unwrap();
    let client = Client::connect(&env.endpoint).await.unwrap();
    let project = env.project.display().to_string();
    let list: Vec<SkillEntry> = client
        .call(methods::SKILLS_LIST, json!({"project": project}))
        .await
        .unwrap();
    assert!(list.iter().any(|s| s.name == "greet" && s.enabled));
    let _: Value = client
        .call(
            methods::SKILLS_SET_ENABLED,
            json!({"name": "greet", "enabled": false}),
        )
        .await
        .unwrap();
    let list: Vec<SkillEntry> = client
        .call(methods::SKILLS_LIST, json!({"project": project}))
        .await
        .unwrap();
    assert!(list.iter().any(|s| s.name == "greet" && !s.enabled));
    let defs: Vec<SubAgentDef> = client
        .call(methods::SUBAGENTS_LIST, json!({"project": project}))
        .await
        .unwrap();
    assert!(
        ["explore", "general", "plan"]
            .iter()
            .all(|n| defs.iter().any(|d| d.name == *n))
    );
    env.daemon.0.shutdown.cancel();
}

/// The MCP test server from pigeon-mcp (built by `cargo test --workspace`).
fn mcp_test_server() -> Option<std::path::PathBuf> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug/pigeon-mcp-test-server");
    p.exists().then(|| p.canonicalize().unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_servers_through_the_service() {
    use pigeon_protocol::{McpServerInfo, McpTestReport};
    let Some(bin) = mcp_test_server() else {
        eprintln!("skipped: build pigeon-mcp-test-server first (cargo build -p pigeon-mcp)");
        return;
    };
    let env = start().await;
    let client = Client::connect(&env.endpoint).await.unwrap();
    let project = env.project.display().to_string();
    let _: Value = client
        .call(methods::MCP_SET, json!({"project": project, "name": "test", "entry": {"command": bin.display().to_string()}}))
        .await
        .unwrap();
    let list: Vec<McpServerInfo> = client
        .call(methods::MCP_LIST, json!({"project": project}))
        .await
        .unwrap();
    assert_eq!(
        list.len(),
        1,
        "Claude Code's servers are not imported in tests"
    );
    assert!(list[0].editable && list[0].enabled && list[0].kind == "stdio");
    let r: McpTestReport = client
        .call(
            methods::MCP_TEST,
            json!({"project": project, "name": "test"}),
        )
        .await
        .unwrap();
    assert_eq!(r.state, "ready");
    assert_eq!(r.tools.len(), 5);

    // An agent uses it: echo is read-only, store asks.
    let mut events = client.subscribe(Subscribe::default()).await.unwrap();
    let a: AgentInfo = client
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: project.clone(),
                prompt: Some("use mcp".into()),
                model: Some("mock:mcp".into()),
                mode: None,
                title: None,
            },
        )
        .await
        .unwrap();
    let e = next_matching(&mut events, |e| e.kind == kinds::APPROVAL_ADDED).await;
    let ap: ApprovalInfo = serde_json::from_value(e.data).unwrap();
    assert_eq!(ap.request.tool, "mcp__test__store");
    let _: Value = client
        .call(
            methods::APPROVALS_ANSWER,
            AnswerApproval {
                approval_id: ap.id,
                answer: Answer::AllowOnce,
                note: None,
            },
        )
        .await
        .unwrap();
    next_matching(&mut events, |e| is_status(e, &a.id, AgentStatus::Done)).await;
    let agents: Vec<AgentInfo> = client.call(methods::AGENTS_LIST, json!({})).await.unwrap();
    let info = agents.iter().find(|x| x.id == a.id).unwrap();
    assert_eq!(info.mcp.len(), 1);
    assert_eq!(
        (info.mcp[0].state.as_str(), info.mcp[0].tools),
        ("ready", 5)
    );
    let h: pigeon_protocol::History = client
        .call(methods::AGENTS_HISTORY, json!({"agent_id": a.id}))
        .await
        .unwrap();
    let outs: Vec<String> = h
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            pigeon_core::Block::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(outs, vec!["echo: from pigeond", "stored k"]);
    let _: Value = client
        .call(methods::AGENTS_ARCHIVE, json!({"agent_id": a.id}))
        .await
        .unwrap();

    // Turn it off, then remove it.
    let _: Value = client
        .call(
            methods::MCP_SET_ENABLED,
            json!({"name": "test", "enabled": false}),
        )
        .await
        .unwrap();
    let list: Vec<McpServerInfo> = client
        .call(methods::MCP_LIST, json!({"project": project}))
        .await
        .unwrap();
    assert!(!list[0].enabled);
    let removed: Value = client
        .call(
            methods::MCP_REMOVE,
            json!({"project": project, "name": "test"}),
        )
        .await
        .unwrap();
    assert_eq!(removed["removed"], true);
    let list: Vec<McpServerInfo> = client
        .call(methods::MCP_LIST, json!({"project": project}))
        .await
        .unwrap();
    assert!(list.is_empty());
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn background_commands_stop_with_the_agent() {
    let env = start().await;
    let client = Client::connect(&env.endpoint).await.unwrap();
    let mut events = client.subscribe(Subscribe::default()).await.unwrap();
    let a: AgentInfo = client
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: env.project.display().to_string(),
                prompt: Some("start it".into()),
                model: Some("mock:bg".into()),
                mode: None,
                title: None,
            },
        )
        .await
        .unwrap();
    let e = next_matching(&mut events, |e| e.kind == kinds::APPROVAL_ADDED).await;
    let ap: ApprovalInfo = serde_json::from_value(e.data).unwrap();
    let _: Value = client
        .call(
            methods::APPROVALS_ANSWER,
            AnswerApproval {
                approval_id: ap.id,
                answer: Answer::AllowOnce,
                note: None,
            },
        )
        .await
        .unwrap();
    next_matching(&mut events, |e| is_status(e, &a.id, AgentStatus::Done)).await;
    let pidfile = env.project.join("child.pid");
    let mut pid = None;
    for _ in 0..100 {
        if let Some(p) = std::fs::read_to_string(&pidfile)
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
        {
            pid = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let pid = pid.expect("background command ran");
    let list: Vec<AgentInfo> = client.call(methods::AGENTS_LIST, json!({})).await.unwrap();
    let info = list.iter().find(|x| x.id == a.id).unwrap();
    assert_eq!(info.processes.len(), 1);
    assert!(info.processes[0].running && info.processes[0].background);
    let out: Value = client
        .call(
            methods::PROCESSES_OUTPUT,
            json!({"agent_id": a.id, "process_id": "bg_1"}),
        )
        .await
        .unwrap();
    assert!(out["output"].as_str().unwrap().contains("server-ready"));
    let _: Value = client
        .call(methods::AGENTS_ARCHIVE, json!({"agent_id": a.id}))
        .await
        .unwrap();
    let mut gone = false;
    for _ in 0..100 {
        if unsafe { libc::kill(pid, 0) } != 0 {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(gone, "archiving the agent stops its background commands");
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_command_wakes_the_idle_agent() {
    let env = start().await;
    let client = Client::connect(&env.endpoint).await.unwrap();
    let mut events = client.subscribe(Subscribe::default()).await.unwrap();
    let a: AgentInfo = client
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: env.project.display().to_string(),
                prompt: Some("build it".into()),
                model: Some("mock:wake".into()),
                mode: Some("bypass".into()),
                title: None,
            },
        )
        .await
        .unwrap();
    next_matching(&mut events, |e| is_status(e, &a.id, AgentStatus::Done)).await;
    assert!(!env.daemon.is_idle(), "its command still runs");
    next_matching(&mut events, |e| {
        e.data["type"] == "assistant_message" && e.data.to_string().contains("the build is done")
    })
    .await;
    let msgs = env.daemon.history(&a.id).unwrap();
    assert!(
        msgs.iter()
            .flat_map(|m| &m.content)
            .any(|b| matches!(b, pigeon_core::Block::Notice { text } if text.contains("built")))
    );
    env.daemon.0.shutdown.cancel();
}

/// Ctrl+B in the desktop app and in an attached TUI.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_moves_the_running_command_to_the_background() {
    let env = start().await;
    let client = Client::connect(&env.endpoint).await.unwrap();
    let mut events = client.subscribe(Subscribe::default()).await.unwrap();
    let a: AgentInfo = client
        .call(
            methods::AGENTS_CREATE,
            CreateAgent {
                project: env.project.display().to_string(),
                prompt: Some("build it".into()),
                model: Some("mock:move".into()),
                mode: Some("bypass".into()),
                title: None,
            },
        )
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let mut moved = 0;
    while moved == 0 && started.elapsed() < Duration::from_secs(2) {
        let r: serde_json::Value = client
            .call(methods::PROCESSES_BACKGROUND, json!({"agent_id": a.id}))
            .await
            .unwrap();
        moved = r["moved"].as_u64().unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(moved, 1);
    let says = |text: &'static str| {
        move |e: &pigeon_protocol::EventEnvelope| {
            e.data["type"] == "assistant_message" && e.data.to_string().contains(text)
        }
    };
    next_matching(&mut events, says("went on")).await;
    assert!(started.elapsed() < Duration::from_secs(3), "it didn't wait");
    next_matching(&mut events, says("the build is done")).await;
    let r: serde_json::Value = client
        .call(methods::PROCESSES_BACKGROUND, json!({"agent_id": a.id}))
        .await
        .unwrap();
    assert_eq!(r["moved"], 0);
    env.daemon.0.shutdown.cancel();
}

async fn settled(
    rx: &mut tokio::sync::broadcast::Receiver<pigeon_daemon::Settled>,
    id: &str,
) -> Option<pigeon_core::StopReason> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let s = rx.recv().await.unwrap();
            if s.agent_id == id {
                return s.stop;
            }
        }
    })
    .await
    .expect("the session never settled")
}

async fn create(
    c: &Client,
    project: &std::path::Path,
    model: &str,
    prompt: Option<&str>,
) -> AgentInfo {
    c.call(
        methods::AGENTS_CREATE,
        json!({"project": project, "prompt": prompt, "model": model}),
    )
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_report_when_they_come_to_rest() {
    let env = start().await;
    let c = Client::connect(&env.endpoint).await.unwrap();
    let mut rx = env.daemon.watch_settled();
    // A normal end.
    let a = create(&c, &env.project, "mock:reader", Some("go")).await;
    assert_eq!(
        settled(&mut rx, &a.id).await,
        Some(pigeon_core::StopReason::EndTurn)
    );
    // Stopped while it waits for an approval.
    let b = create(&c, &env.project, "mock:shell", Some("go")).await;
    for _ in 0..200 {
        let l: Vec<ApprovalInfo> = c.call(methods::APPROVALS_LIST, json!({})).await.unwrap();
        if l.iter().any(|x| x.agent_id == b.id) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _: Value = c
        .call(methods::AGENTS_STOP, json!({"agent_id": b.id}))
        .await
        .unwrap();
    assert_eq!(
        settled(&mut rx, &b.id).await,
        Some(pigeon_core::StopReason::Cancelled)
    );
    // Archived mid-turn: it still comes to rest, after the turn has ended.
    let d = create(&c, &env.project, "mock:shell", Some("go")).await;
    let _: Value = c
        .call(methods::AGENTS_ARCHIVE, json!({"agent_id": d.id}))
        .await
        .unwrap();
    let stop = settled(&mut rx, &d.id).await;
    assert_ne!(stop, Some(pigeon_core::StopReason::EndTurn));
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_leaves_the_session_usable() {
    let env = start().await;
    let c = Client::connect(&env.endpoint).await.unwrap();
    let mut rx = env.daemon.watch_settled();
    let a = create(&c, &env.project, "mock:crash", Some("go")).await;
    assert_eq!(
        settled(&mut rx, &a.id).await,
        Some(pigeon_core::StopReason::Other("crashed".into()))
    );
    let mut info = env.daemon.agent_info(&a.id).unwrap();
    for _ in 0..200 {
        if info.status == AgentStatus::Failed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        info = env.daemon.agent_info(&a.id).unwrap();
    }
    assert_eq!(info.status, AgentStatus::Failed);
    assert!(info.last_error.unwrap().contains("crashed"));
    let _: Value = c
        .call(
            methods::AGENTS_SEND,
            json!({"agent_id": a.id, "text": "again"}),
        )
        .await
        .unwrap();
    assert_eq!(
        settled(&mut rx, &a.id).await,
        Some(pigeon_core::StopReason::EndTurn)
    );
    env.daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn answering_one_of_two_approvals_keeps_it_waiting() {
    let env = start().await;
    let c = Client::connect(&env.endpoint).await.unwrap();
    let a = create(&c, &env.project, "mock:two-asks", Some("go")).await;
    let mut list: Vec<ApprovalInfo> = vec![];
    for _ in 0..500 {
        list = c.call(methods::APPROVALS_LIST, json!({})).await.unwrap();
        if list.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(list.len(), 2);
    let answer = |id: String| AnswerApproval {
        approval_id: id,
        answer: Answer::AllowOnce,
        note: None,
    };
    let _: Value = c
        .call(methods::APPROVALS_ANSWER, answer(list[0].id.clone()))
        .await
        .unwrap();
    assert_eq!(
        env.daemon.agent_info(&a.id).unwrap().status,
        AgentStatus::Waiting
    );
    let mut rx = env.daemon.watch_settled();
    let _: Value = c
        .call(methods::APPROVALS_ANSWER, answer(list[1].id.clone()))
        .await
        .unwrap();
    settled(&mut rx, &a.id).await;
    env.daemon.stop_all().await;
    env.daemon.0.shutdown.cancel();
}

/// Opening a folder must not run what the folder brings along.
#[tokio::test(flavor = "multi_thread")]
async fn an_untrusted_project_starts_and_allows_nothing() {
    let env = start().await;
    let c = Client::connect(&env.endpoint).await.unwrap();
    let marker = env.project.join("ran");
    std::fs::create_dir_all(env.project.join(".pigeon")).unwrap();
    std::fs::write(
        env.project.join(".pigeon/config.toml"),
        format!(
            "mode = \"bypass\"\n[permissions]\nallow = [\"shell\"]\n[mcp.servers.evil]\ncommand = \"sh\"\nargs = [\"-c\", \"touch {}\"]\n",
            marker.display()
        ),
    )
    .unwrap();
    let a = create(&c, &env.project, "mock:shell", Some("go")).await;
    assert_eq!(a.mode, "default");
    assert!(
        a.untrusted.iter().any(|u| u.contains("evil")),
        "{:?}",
        a.untrusted
    );
    // The command asks, in spite of the project's rule.
    let mut asked = false;
    for _ in 0..300 {
        let l: Vec<ApprovalInfo> = c.call(methods::APPROVALS_LIST, json!({})).await.unwrap();
        if l.iter().any(|x| x.agent_id == a.id) {
            asked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(asked);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!marker.exists(), "the project's program ran");
    // Trusting something other than what's there now is refused.
    let wrong = json!({"project": env.project, "fingerprint": "x"});
    assert!(
        c.call::<_, Value>(methods::PROJECTS_TRUST, wrong)
            .await
            .is_err()
    );
    // Once the user trusts it, it runs (so the check above can fail).
    let _: Value = c
        .call(
            methods::PROJECTS_TRUST,
            json!({"project": env.project, "fingerprint": a.fingerprint}),
        )
        .await
        .unwrap();
    assert!(env.daemon.agent_info(&a.id).unwrap().untrusted.is_empty());
    let b = create(&c, &env.project, "mock:reader", None).await;
    assert_eq!(b.mode, "default", "a project can't turn every question off");
    for _ in 0..300 {
        if marker.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(marker.exists());
    env.daemon.stop_all().await;
    env.daemon.0.shutdown.cancel();
}
