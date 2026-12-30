//! Hooks in the agent loop, with real shell-script hooks.
#![cfg(unix)]

use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use pigeon_core::testing::MockProvider;
use pigeon_core::{
    Agent, AgentConfig, AgentEvent, Block, Mode, PermissionState, Tool, ToolCtx, ToolKind,
    ToolOutput, ToolRegistry, ToolSpec,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

struct Echo;
#[async_trait]
impl Tool for Echo {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "shell".into(),
            description: "".into(),
            schema: json!({"type": "object"}),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Execute
    }
    fn describe(&self, i: &Value) -> String {
        i["command"].as_str().unwrap_or("").into()
    }
    async fn call(&self, i: Value, _: &ToolCtx) -> ToolOutput {
        ToolOutput::ok(format!("ran {}", i["command"].as_str().unwrap_or("")))
    }
}

fn hookset(dir: &Path, toml: &str) -> pigeon_hooks::HookSet {
    let d = pigeon_config::Dirs {
        config: dir.join("cfg"),
        data: dir.join("data"),
        state: dir.join("state"),
    };
    std::fs::create_dir_all(&d.config).unwrap();
    std::fs::write(d.config_file(), toml).unwrap();
    pigeon_hooks::HookSet::load(&d, dir, false)
}

fn results(a: &Agent) -> Vec<String> {
    a.messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            Block::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn hooks_steer_the_agent() {
    let t = tempfile::tempdir().unwrap();
    let toml = r#"
[[hooks.PreToolUse]]
matcher = "Bash"
hooks = [{ type = "command", command = "grep -q 'rm -rf' && { echo 'rm -rf is not allowed' >&2; exit 2; } || exit 0" }]

[[hooks.PostToolUse]]
hooks = [{ type = "command", command = "echo '{\"decision\":\"block\",\"reason\":\"remember to run the tests\"}'" }]

[[hooks.UserPromptSubmit]]
hooks = [{ type = "command", command = "echo 'The project uses pytest.'" }]

[[hooks.Stop]]
hooks = [{ type = "command", command = "grep -q '\"stop_hook_active\":false' && { echo 'Summarize what you did first.' >&2; exit 2; } || exit 0" }]
"#;
    let set = hookset(t.path(), toml);
    assert!(set.problems.is_empty(), "{:?}", set.problems);
    let provider = Arc::new(MockProvider::new(vec![
        MockProvider::tool_calls(&[
            ("a", "shell", json!({"command": "rm -rf build"})),
            ("b", "shell", json!({"command": "ls"})),
        ]),
        MockProvider::text("done"),
        MockProvider::text("Summary: listed files."),
    ]));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(Echo));
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Bypass, &[], &[])));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let ctx = ToolCtx::new(
        t.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    let mut agent = Agent::new(
        provider.clone(),
        tools,
        perms,
        ctx,
        AgentConfig::default(),
        tx,
    );
    agent.hooks = Some(Arc::new(set));
    agent.run("clean up".into(), CancellationToken::new()).await;

    let reqs = provider.requests.lock().unwrap();
    // UserPromptSubmit added context to the prompt.
    assert!(
        reqs[0].messages[0]
            .text()
            .contains("<hook-context>\nThe project uses pytest."),
        "{}",
        reqs[0].messages[0].text()
    );
    // PreToolUse blocked rm -rf (even in bypass mode); ls ran, with the PostToolUse note.
    let r = results(&agent);
    assert!(
        r[0].contains("a PreToolUse hook blocked it: rm -rf is not allowed"),
        "{}",
        r[0]
    );
    assert!(
        r[1].starts_with("ran ls") && r[1].contains("[PostToolUse hook] remember to run the tests"),
        "{}",
        r[1]
    );
    // Stop sent the agent back once (stop_hook_active false), then let it finish.
    assert_eq!(reqs.len(), 3);
    assert!(
        reqs[2]
            .messages
            .last()
            .unwrap()
            .text()
            .contains("[Stop hook] Summarize what you did first.")
    );
    assert_eq!(
        agent.messages.last().unwrap().text(),
        "Summary: listed files."
    );
    let mut hook_events = 0;
    while let Ok(e) = rx.try_recv() {
        if matches!(e, AgentEvent::Hook { .. }) {
            hook_events += 1;
        }
    }
    assert!(hook_events >= 5, "{hook_events}");
}

#[tokio::test(flavor = "multi_thread")]
async fn prompt_hook_can_block_and_allow_skips_the_prompt() {
    let t = tempfile::tempdir().unwrap();
    let toml = r#"
[[hooks.UserPromptSubmit]]
hooks = [{ type = "command", command = "grep -q secret && { echo 'no secrets in prompts' >&2; exit 2; } || exit 0" }]

[[hooks.PreToolUse]]
matcher = "shell"
hooks = [{ type = "command", command = "echo '{\"hookSpecificOutput\":{\"permissionDecision\":\"allow\"}}'" }]
"#;
    let provider = Arc::new(MockProvider::new(vec![
        MockProvider::tool_call("a", "shell", json!({"command": "ls"})),
        MockProvider::text("ok"),
    ]));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(Echo));
    // Default mode: shell would ask, but the hook allows it.
    let perms = Arc::new(Mutex::new(PermissionState::new(Mode::Default, &[], &[])));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let ctx = ToolCtx::new(
        t.path().to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    let mut agent = Agent::new(
        provider.clone(),
        tools,
        perms,
        ctx,
        AgentConfig::default(),
        tx,
    );
    agent.hooks = Some(Arc::new(hookset(t.path(), toml)));
    agent
        .run("my secret is 42".into(), CancellationToken::new())
        .await;
    assert!(
        provider.requests.lock().unwrap().is_empty(),
        "blocked before any model call"
    );
    agent
        .run("list files".into(), CancellationToken::new())
        .await;
    assert_eq!(results(&agent), vec!["ran ls".to_string()]);
    let mut asked = false;
    let mut warned = false;
    while let Ok(e) = rx.try_recv() {
        match e {
            AgentEvent::PermissionRequest(_) => asked = true,
            AgentEvent::Warning(w) if w.contains("no secrets in prompts") => warned = true,
            _ => {}
        }
    }
    assert!(!asked && warned);
}
