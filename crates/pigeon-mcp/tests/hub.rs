//! The hub against a real MCP server process (src/bin/test_server.rs).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use pigeon_core::testing::MockProvider;
use pigeon_core::{
    Agent, AgentConfig, AgentEvent, Block, Mode, PermissionReply, PermissionState, ToolCtx,
    ToolKind, ToolRegistry, ToolSource,
};
use pigeon_mcp::config::{ServerConfig, ServerSource, Transport};
use pigeon_mcp::{HubOptions, McpHub, Status, ToolSearch, ToolSearchTool};
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn server(name: &str, command: &str, timeout: u64) -> ServerConfig {
    ServerConfig {
        name: name.into(),
        transport: Transport::Stdio {
            command: command.into(),
            args: vec![],
            env: Default::default(),
            cwd: None,
        },
        source: ServerSource::PigeonGlobal,
        enabled: true,
        timeout,
    }
}

fn opts(dir: &std::path::Path, search: ToolSearch) -> HubOptions {
    HubOptions {
        project_root: dir.to_path_buf(),
        log_dir: dir.join("logs"),
        artifact_dir: dir.join("artifacts"),
        startup_timeout: Duration::from_secs(10),
        tool_search: search,
        context_window: 200_000,
    }
}

const BIN: &str = env!("CARGO_BIN_EXE_pigeon-mcp-test-server");

#[tokio::test(flavor = "multi_thread")]
async fn connects_lists_and_reports_failures() {
    let t = tempfile::tempdir().unwrap();
    let hub = McpHub::start(
        vec![
            server("test", BIN, 120),
            server("broken", "/nonexistent/mcp-server", 120),
        ],
        opts(t.path(), ToolSearch::Never),
    );
    hub.ready().await;
    let st = hub.statuses();
    let get = |n: &str| st.iter().find(|s| s.name == n).unwrap().status.clone();
    assert_eq!(
        get("test"),
        Status::Ready {
            tools: 5,
            prompts: 1,
            resources: 1
        }
    );
    assert!(
        matches!(get("broken"), Status::Failed { .. }),
        "{:?}",
        get("broken")
    );
    let names: Vec<String> = hub.specs().into_iter().map(|s| s.name).collect();
    assert!(
        names.contains(&"mcp__test__echo".to_string())
            && names.contains(&"mcp__test__store".to_string())
    );
    assert_eq!(hub.get("mcp__test__echo").unwrap().kind(), ToolKind::Read);
    assert_eq!(
        hub.get("mcp__test__store").unwrap().kind(),
        ToolKind::Execute
    );
    let section = hub.prompt_section().unwrap();
    assert!(section.contains("## test") && section.contains("Use echo to repeat text."));
    assert!(
        std::fs::read_to_string(t.path().join("logs/test.log"))
            .unwrap()
            .contains("test server starting")
    );
    hub.shutdown().await;
}

fn results(agent: &Agent) -> Vec<(String, String, bool)> {
    agent
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            Block::ToolResult {
                id,
                output,
                is_error,
                ..
            } => Some((id.clone(), output.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

async fn run(
    hub: &McpHub,
    mode: Mode,
    script: Vec<Vec<pigeon_core::Event>>,
    answer: PermissionReply,
    dir: &std::path::Path,
) -> (Agent, Vec<String>) {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ToolSearchTool::new(hub.clone())));
    let ctx = ToolCtx::new(
        dir.to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    let perms = Arc::new(Mutex::new(PermissionState::new(mode, &[], &[])));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut agent = Agent::new(
        Arc::new(MockProvider::new(script)),
        tools,
        perms,
        ctx,
        AgentConfig::default(),
        tx,
    );
    agent.tool_sources.push(Arc::new(hub.clone()));
    let ui = tokio::spawn(async move {
        let mut asked = Vec::new();
        while let Some(e) = rx.recv().await {
            match e {
                AgentEvent::PermissionRequest(a) => {
                    asked.push(a.tool.clone());
                    a.reply(answer.clone());
                }
                AgentEvent::TurnFinished { .. } => break,
                _ => {}
            }
        }
        asked
    });
    agent.run("go".into(), CancellationToken::new()).await;
    (agent, ui.await.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_uses_mcp_tools_with_permissions() {
    let t = tempfile::tempdir().unwrap();
    let hub = McpHub::start(
        vec![server("test", BIN, 1)],
        opts(t.path(), ToolSearch::Never),
    );
    let script = vec![
        MockProvider::tool_calls(&[
            ("a", "mcp__test__echo", json!({"text": "hi"})),
            ("b", "mcp__test__store", json!({"key": "k"})),
            ("c", "mcp__test__fail", json!({})),
            ("d", "mcp__test__sleep", json!({"ms": 3000})),
            ("e", "mcp__test__pixel", json!({})),
        ]),
        MockProvider::text("done"),
    ];
    let (agent, asked) = run(
        &hub,
        Mode::Default,
        script,
        PermissionReply::AllowOnce,
        t.path(),
    )
    .await;
    // Tools without a read-only hint ask (store, and fail which has no hint).
    assert_eq!(asked, vec!["mcp__test__store", "mcp__test__fail"]);
    let r = results(&agent);
    assert_eq!(r[0], ("a".into(), "echo: hi".into(), false));
    assert_eq!(r[1], ("b".into(), "stored k".into(), false));
    assert_eq!((r[2].1.as_str(), r[2].2), ("it broke", true));
    assert!(
        r[3].2 && r[3].1.contains("took longer than 1 s"),
        "{:?}",
        r[3]
    );
    assert!(
        r[4].1.starts_with("a pixel\n[image image/png saved to "),
        "{:?}",
        r[4]
    );
    assert_eq!(
        std::fs::read_dir(t.path().join("artifacts"))
            .unwrap()
            .count(),
        1
    );
    // The image also reaches the model as an image.
    let imgs: Vec<_> = agent
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            Block::ToolResult { id, images, .. } if id == "e" => Some(images.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        (imgs[0].len(), imgs[0][0].width, imgs[0][0].height),
        (1, 1, 1)
    );

    // Plan mode: the writing tool is refused without asking.
    let script = vec![
        MockProvider::tool_call("p", "mcp__test__store", json!({"key": "k"})),
        MockProvider::text("ok"),
    ];
    let (agent, asked) = run(
        &hub,
        Mode::Plan,
        script,
        PermissionReply::AllowOnce,
        t.path(),
    )
    .await;
    assert!(asked.is_empty());
    assert!(results(&agent)[0].2);
    hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deferred_tools_load_through_tool_search() {
    let t = tempfile::tempdir().unwrap();
    let hub = McpHub::start(
        vec![server("test", BIN, 120)],
        opts(t.path(), ToolSearch::Always),
    );
    hub.ready().await;
    assert!(hub.specs().is_empty(), "nothing sent until loaded");
    let section = hub.prompt_section().unwrap();
    assert!(section.contains("# Deferred tools\n") && section.contains("mcp__test__echo"));
    assert_eq!(
        hub.search("echo text").first().map(|x| x.0.as_str()),
        Some("mcp__test__echo")
    );
    let script = vec![
        MockProvider::tool_call(
            "s",
            "tool_search",
            json!({"query": "select:mcp__test__echo"}),
        ),
        MockProvider::tool_call("a", "mcp__test__echo", json!({"text": "later"})),
        MockProvider::text("done"),
    ];
    let (agent, _) = run(
        &hub,
        Mode::Default,
        script,
        PermissionReply::AllowOnce,
        t.path(),
    )
    .await;
    let r = results(&agent);
    assert!(r[0].1.contains("mcp__test__echo"));
    assert_eq!(r[1].1, "echo: later");
    assert_eq!(hub.specs().len(), 1);
    assert!(
        !hub.prompt_section().unwrap().contains("mcp__test__echo\n"),
        "loaded tools leave the deferred list"
    );
    hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resources_mentions_and_prompts() {
    let t = tempfile::tempdir().unwrap();
    let hub = McpHub::start(
        vec![server("test", BIN, 120)],
        opts(t.path(), ToolSearch::Never),
    );
    hub.ready().await;
    assert_eq!(
        hub.read_resource("test", "test://notes/readme")
            .await
            .unwrap(),
        "The readme says hi."
    );
    assert!(hub.read_resource("test", "test://nope").await.is_err());
    let msg = hub
        .expand_mentions(
            "Summarize @test:test://notes/readme, please. Also @other:x and @src/main.rs",
        )
        .await;
    assert!(msg.ends_with("<resource server=\"test\" uri=\"test://notes/readme\">\nThe readme says hi.\n</resource>"), "{msg}");
    assert_eq!(msg.matches("<resource").count(), 1);
    let cmds = hub.prompt_commands();
    assert_eq!(cmds[0].0, "/mcp__test__review");
    assert!(cmds[0].1.contains("args: subject"));
    let p = hub
        .expand_prompt("/mcp__test__review the login form")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p, "Please review the login form carefully.");
    assert!(
        hub.expand_prompt("/mcp__test__review")
            .await
            .unwrap()
            .is_err(),
        "required argument"
    );
    assert!(hub.expand_prompt("/help").await.is_none());
    hub.shutdown().await;
}

async fn http_server(token: &str) -> (tokio::process::Child, u16) {
    use tokio::io::AsyncBufReadExt;
    let mut child = tokio::process::Command::new(BIN)
        .args(["--http", "0", "--token", token])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let line = lines.next_line().await.unwrap().unwrap();
    let port = line.trim_start_matches("listening ").parse().unwrap();
    (child, port)
}

fn http(name: &str, port: u16, auth: &str) -> ServerConfig {
    let mut headers = std::collections::BTreeMap::new();
    headers.insert("Authorization".to_string(), auth.to_string());
    ServerConfig {
        name: name.into(),
        transport: Transport::Http {
            url: format!("http://127.0.0.1:{port}/"),
            headers,
            oauth: false,
        },
        source: ServerSource::PigeonGlobal,
        enabled: true,
        timeout: 30,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn http_servers_with_bearer_tokens() {
    let t = tempfile::tempdir().unwrap();
    let (_server, port) = http_server("s3cret").await;
    let hub = McpHub::start(
        vec![
            http("good", port, "Bearer s3cret"),
            http("bad", port, "Bearer wrong"),
        ],
        opts(t.path(), ToolSearch::Never),
    );
    hub.ready().await;
    let st = hub.statuses();
    let get = |n: &str| st.iter().find(|s| s.name == n).unwrap().status.clone();
    assert_eq!(
        get("good"),
        Status::Ready {
            tools: 5,
            prompts: 1,
            resources: 1
        }
    );
    assert_eq!(
        get("bad"),
        Status::NeedsAuth,
        "a 401 means sign-in, not a crash"
    );
    let tool = hub.get("mcp__good__echo").unwrap();
    let ctx = ToolCtx::new(
        t.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    assert_eq!(
        tool.call(json!({"text": "over http"}), &ctx).await.content,
        "echo: over http"
    );
    hub.shutdown().await;
}
