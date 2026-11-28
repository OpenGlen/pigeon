//! The DAP session against the fake adapter (src/bin/test_adapter.rs).

use std::time::Duration;

use pigeon_dap::{Adapter, Breakpoint, Outcome, Session};
use serde_json::json;

const BIN: &str = env!("CARGO_BIN_EXE_pigeon-dap-test-adapter");
const W: Duration = Duration::from_secs(10);

fn program(dir: &std::path::Path) -> std::path::PathBuf {
    let p = dir.join("prog.txt");
    std::fs::write(&p, "x = 1\nprint hello\ny = 41\nprint world\nz = 3\n").unwrap();
    p
}

async fn exercise(adapter: Adapter) {
    let t = tempfile::tempdir().unwrap();
    let prog = program(t.path());
    let s = Session::connect(&adapter, "fake", "fake").await.unwrap();
    s.set_breakpoints(
        &prog,
        vec![Breakpoint {
            line: 3,
            condition: None,
        }],
    )
    .await
    .unwrap();
    let o = s.launch(json!({"program": prog}), W).await.unwrap();
    assert_eq!(
        o,
        Outcome::Stopped {
            reason: "breakpoint".into()
        }
    );
    assert_eq!(s.take_output(), "hello\n");
    let stack = s.stack().await.unwrap();
    assert_eq!(stack[0].3, 3);
    let vars = s.variables(0, 1).await.unwrap();
    assert_eq!(
        vars.iter()
            .map(|v| (v.1.as_str(), v.2.as_str()))
            .collect::<Vec<_>>(),
        vec![("x", "1")]
    );
    assert_eq!(
        s.resume("next", W).await.unwrap(),
        Outcome::Stopped {
            reason: "step".into()
        }
    );
    assert_eq!(s.evaluate("y + 1", 0).await.unwrap(), "42");
    assert!(
        s.evaluate("nope", 0)
            .await
            .unwrap_err()
            .to_string()
            .contains("not defined")
    );
    assert_eq!(
        s.resume("continue", W).await.unwrap(),
        Outcome::Exited { code: Some(0) }
    );
    assert_eq!(s.take_output(), "world\n");
    assert!(s.is_finished());
    assert!(
        s.stack()
            .await
            .unwrap_err()
            .to_string()
            .contains("finished")
    );
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stdio_adapter() {
    exercise(Adapter::Stdio {
        command: BIN.into(),
        args: vec![],
        cwd: std::env::temp_dir(),
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tcp_adapter_with_child_session() {
    exercise(Adapter::Tcp {
        command: BIN.into(),
        args: vec!["--tcp".into()],
        cwd: std::env::temp_dir(),
        port: None,
        port_line: Some("listening".into()),
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_on_entry_and_missing_adapter() {
    let t = tempfile::tempdir().unwrap();
    let prog = program(t.path());
    let s = Session::connect(
        &Adapter::Stdio {
            command: BIN.into(),
            args: vec![],
            cwd: std::env::temp_dir(),
        },
        "fake",
        "fake",
    )
    .await
    .unwrap();
    assert_eq!(
        s.launch(json!({"program": prog, "stopOnEntry": true}), W)
            .await
            .unwrap(),
        Outcome::Stopped {
            reason: "entry".into()
        }
    );
    assert_eq!(s.stack().await.unwrap()[0].3, 1);
    s.stop().await;
    let e = Session::connect(
        &Adapter::Stdio {
            command: "/nonexistent/dap".into(),
            args: vec![],
            cwd: std::env::temp_dir(),
        },
        "fake",
        "fake",
    )
    .await;
    assert!(e.is_err());
}
