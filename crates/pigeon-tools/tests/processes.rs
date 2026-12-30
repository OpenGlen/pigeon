//! Background commands: start, read new output, stop (with children), timeout → background, cleanup.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use pigeon_core::{Tool, ToolCtx};
use pigeon_tools::processes::{ProcessList, ProcessOutput, ProcessStop};
use pigeon_tools::shell::Shell;
use serde_json::json;

fn ctx(dir: &std::path::Path) -> ToolCtx {
    let mut c = ToolCtx::new(
        dir.to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    c.processes = Arc::new(pigeon_core::process::ProcessTable::new(dir.join("logs")));
    c
}

fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn until(mut f: impl FnMut() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("condition not reached");
}

#[tokio::test(flavor = "multi_thread")]
async fn background_output_and_stop() {
    let t = tempfile::tempdir().unwrap();
    let c = ctx(t.path());
    let pidfile = t.path().join("child.pid");
    let cmd = format!(
        "echo ready; echo noise; sleep 60 & echo $! > {}; wait",
        pidfile.display()
    );
    let out = Shell
        .call(json!({"command": cmd, "run_in_background": true}), &c)
        .await;
    assert!(
        out.content
            .starts_with("Started in the background as bg_1."),
        "{}",
        out.content
    );
    until(|| {
        pidfile.exists()
            && std::fs::read_to_string(&pidfile)
                .unwrap()
                .trim()
                .parse::<i32>()
                .is_ok()
    })
    .await;
    let child: i32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(alive(child));
    // The pid file can be there before the output has been read from the pipe.
    let p = c.processes.get("bg_1").unwrap();
    until(|| p.tail(1000).contains("noise")).await;

    let first = ProcessOutput
        .call(json!({"id": "bg_1", "filter": "rea"}), &c)
        .await
        .content;
    assert!(
        first.starts_with("ready\n") && first.contains("running for"),
        "{first}"
    );
    let again = ProcessOutput.call(json!({"id": "bg_1"}), &c).await.content;
    assert!(
        again.starts_with("(no new output)"),
        "only new output: {again}"
    );
    assert!(
        ProcessList
            .call(json!({}), &c)
            .await
            .content
            .contains("bg_1 · running")
    );
    assert!(
        std::fs::read_to_string(t.path().join("logs/bg_1.log"))
            .unwrap()
            .contains("noise")
    );

    assert_eq!(
        ProcessStop.call(json!({"id": "bg_1"}), &c).await.content,
        "Stopped bg_1."
    );
    until(|| !alive(child)).await;
    until(|| c.processes.list()[0].killed && !c.processes.list()[0].running).await;
    assert!(ProcessStop.call(json!({"id": "bg_9"}), &c).await.is_error);
}

#[tokio::test(flavor = "multi_thread")]
async fn timeout_moves_to_background() {
    let t = tempfile::tempdir().unwrap();
    let c = ctx(t.path());
    let out = Shell
        .call(
            json!({"command": "echo start; sleep 2; echo end", "timeout_secs": 1}),
            &c,
        )
        .await;
    assert!(!out.is_error);
    assert!(
        out.content.starts_with("start\n")
            && out.content.contains("continues in the background as bg_1"),
        "{}",
        out.content
    );
    until(|| !c.processes.list()[0].running).await;
    let rest = ProcessOutput.call(json!({"id": "bg_1"}), &c).await.content;
    assert!(
        rest.contains("end") && rest.contains("exited with code 0"),
        "{rest}"
    );
    // Ordinary commands still work and aren't listed.
    let ok = Shell.call(json!({"command": "echo hi"}), &c).await;
    assert_eq!(ok.content, "hi\n\n[exit code 0]");
    assert_eq!(c.processes.list().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_table_stops_everything() {
    let t = tempfile::tempdir().unwrap();
    let pidfile = t.path().join("p.pid");
    let child = {
        let c = ctx(t.path());
        let cmd = format!("sleep 60 & echo $! > {}; wait", pidfile.display());
        Shell
            .call(json!({"command": cmd, "run_in_background": true}), &c)
            .await;
        until(|| {
            std::fs::read_to_string(&pidfile)
                .map(|s| s.trim().parse::<i32>().is_ok())
                .unwrap_or(false)
        })
        .await;
        std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap()
        // c (and its table) dropped here
    };
    until(|| !alive(child)).await;
}

fn agent(
    dir: &std::path::Path,
    replies: Vec<Vec<pigeon_core::Event>>,
) -> (
    pigeon_core::Agent,
    tokio::sync::mpsc::UnboundedReceiver<pigeon_core::AgentEvent>,
) {
    let mut tools = pigeon_core::ToolRegistry::default();
    tools.register(Arc::new(Shell));
    let perms = pigeon_core::PermissionState {
        mode: pigeon_core::Mode::Bypass,
        ..Default::default()
    };
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let a = pigeon_core::Agent::new(
        Arc::new(pigeon_core::testing::MockProvider::new(replies)),
        tools,
        Arc::new(std::sync::Mutex::new(perms)),
        ctx(dir),
        Default::default(),
        tx,
    );
    a.ctx.processes.enable_wakes();
    (a, rx)
}

fn notices(a: &pigeon_core::Agent) -> Vec<String> {
    a.messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|b| match b {
            pigeon_core::Block::Notice { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_hears_when_a_command_finishes() {
    use pigeon_core::testing::MockProvider as M;
    use tokio_util::sync::CancellationToken;
    let t = tempfile::tempdir().unwrap();
    let bg = |c: &str| {
        M::tool_call(
            "b",
            "shell",
            json!({"command": c, "run_in_background": true}),
        )
    };
    let (mut a, _rx) = agent(
        t.path(),
        vec![
            bg("echo built; exit 3"),
            // Still working when it ends: told with the next results.
            M::tool_call("s", "shell", json!({"command": "sleep 1"})),
            M::text("saw it"),
            bg("sleep 0.7; echo later"),
            M::text("waiting"),
            M::text("woken"),
            bg("sleep 0.7; echo last"),
        ],
    );
    let table = a.ctx.processes.clone();
    a.run("go".into(), CancellationToken::new()).await;
    let n = notices(&a);
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(
        n[0].starts_with("Background command bg_1 failed (exit code 3)") && n[0].contains("built"),
        "{n:?}"
    );
    assert!(!table.should_wake());

    // Idle when it ends: the agent is started again, once.
    a.run("again".into(), CancellationToken::new()).await;
    assert!(!table.should_wake());
    until(|| table.should_wake()).await;
    a.run_finished_commands(CancellationToken::new()).await;
    assert_eq!(a.messages.last().unwrap().text(), "woken");
    assert!(notices(&a)[1].contains("later") && !table.should_wake());

    // After an interruption it waits for the user's next message.
    let cancel = CancellationToken::new();
    let c = cancel.clone();
    let started = table.clone();
    tokio::spawn(async move {
        until(|| started.running() > 0).await;
        c.cancel();
    });
    a.run("more".into(), cancel).await;
    until(|| table.running() == 0).await;
    assert!(!table.should_wake());
    assert_eq!(table.take_finished().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_moves_a_command_to_the_background() {
    let t = tempfile::tempdir().unwrap();
    let c = ctx(t.path());
    c.processes.enable_wakes();
    assert_eq!(c.processes.detach(), 0);
    let table = c.processes.clone();
    let presser = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        table.detach()
    });
    let out = Shell
        .call(json!({"command": "echo start; sleep 1.5; echo end"}), &c)
        .await;
    assert_eq!(presser.await.unwrap(), 1);
    assert!(
        out.content.starts_with("start\n")
            && out.content.contains("the user moved this command")
            && out.content.contains("You get a message when it ends"),
        "{}",
        out.content
    );
    assert_eq!(c.processes.running(), 1);
    until(|| c.processes.should_wake()).await;
    // Reading its end is as good as being told.
    let rest = ProcessOutput.call(json!({"id": "bg_1"}), &c).await.content;
    assert!(rest.contains("end"), "{rest}");
    assert!(!c.processes.should_wake() && c.processes.take_finished().is_empty());

    // One the user or agent stopped isn't reported.
    Shell
        .call(
            json!({"command": "sleep 30", "run_in_background": true}),
            &c,
        )
        .await;
    c.processes.stop("bg_2");
    until(|| c.processes.running() == 0).await;
    assert!(!c.processes.should_wake());
}

/// `server &` in a foreground command: the shell ends, but the server keeps the
/// output pipes open. The turn must go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_left_behind_does_not_hang_the_turn() {
    use pigeon_core::testing::MockProvider as M;
    let t = tempfile::tempdir().unwrap();
    let (mut a, _rx) = agent(
        t.path(),
        vec![
            M::tool_call(
                "s",
                "shell",
                json!({"command": "true && sleep 12 &\necho started"}),
            ),
            M::text("went on"),
        ],
    );
    let run = a.run("go".into(), tokio_util::sync::CancellationToken::new());
    let ended = tokio::time::timeout(Duration::from_secs(6), run).await;
    assert!(ended.is_ok(), "the turn hangs until the child ends");
    assert_eq!(a.messages.last().unwrap().text(), "went on");
}
