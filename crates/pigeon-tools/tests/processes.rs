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
