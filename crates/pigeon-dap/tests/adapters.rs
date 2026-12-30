//! The `debug` tool against the real debuggers, when installed (skipped
//! otherwise): Python (debugpy), Go (Delve), JavaScript (js-debug, child
//! sessions), Rust (CodeLLDB / lldb-dap, after `cargo build`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pigeon_core::{Tool, ToolCtx};
use pigeon_dap::{DebugSlot, DebugTool};
use serde_json::{Value, json};

fn adapters() -> PathBuf {
    std::env::var("PIGEON_ADAPTERS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_default())
                .join(".local/share/pigeon/adapters")
        })
}

async fn call(tool: &DebugTool, ctx: &ToolCtx, v: Value) -> (bool, String) {
    let o = tool.call(v, ctx).await;
    (o.is_error, o.content)
}

/// Break on the `return` line of `total`, check `s`, step, evaluate, finish.
async fn scenario(dir: &Path, language: &str, program: &str, file: &str, line: u32) {
    let slot = DebugSlot::new(adapters());
    let tool = DebugTool::new(slot.clone());
    let ctx = ToolCtx::new(
        dir.to_path_buf(),
        Arc::new(pigeon_tools::HostExecutor::new()),
    );
    let (err, out) = call(
        &tool,
        &ctx,
        json!({"action": "set_breakpoints", "file": file, "lines": [line]}),
    )
    .await;
    assert!(!err, "{out}");
    let (err, out) = call(
        &tool,
        &ctx,
        json!({"action": "launch", "language": language, "program": program, "wait_seconds": 120}),
    )
    .await;
    if err && out.contains("isn't installed") {
        eprintln!("skipping {language}: {out}");
        return;
    }
    assert!(!err, "{language} launch: {out}");
    assert!(
        out.contains("Stopped (breakpoint)") && out.contains(&format!("{file}:{line}")),
        "{language}: {out}"
    );
    assert!(out.contains("s = 6"), "{language} locals: {out}");
    let info = slot.info().unwrap();
    assert_eq!((info.state.as_str(), info.line), ("stopped", Some(line)));
    let (err, out) = call(
        &tool,
        &ctx,
        json!({"action": "evaluate", "expression": "s * 2"}),
    )
    .await;
    assert!(!err && out.contains("12"), "{language} evaluate: {out}");
    let (err, out) = call(&tool, &ctx, json!({"action": "next"})).await;
    assert!(!err && out.contains("Stopped"), "{language} next: {out}");
    let (err, out) = call(&tool, &ctx, json!({"action": "stack"})).await;
    assert!(!err && !out.is_empty(), "{language} stack: {out}");
    // Clear the breakpoint, run to the end.
    call(
        &tool,
        &ctx,
        json!({"action": "set_breakpoints", "file": file, "lines": []}),
    )
    .await;
    let (err, out) = call(
        &tool,
        &ctx,
        json!({"action": "continue", "wait_seconds": 60}),
    )
    .await;
    // js-debug and Delve don't report the exit code.
    assert!(
        !err && (out.contains("exited with code 0") || out.contains("The program ended")),
        "{language} continue: {out}"
    );
    assert!(!out.contains("Waiting for the debugger"), "{out}");
    assert!(out.contains("result 6"), "{language} output: {out}");
    assert_eq!(slot.info().unwrap().state, "exited");
    let (err, out) = call(&tool, &ctx, json!({"action": "next"})).await;
    assert!(err && out.contains("No debug session"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn python() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("app.py"), "def total(xs):\n    s = 0\n    for x in xs:\n        s += x\n    return s\n\nr = total([1, 2, 3])\nprint(\"result\", r)\n").unwrap();
    scenario(t.path(), "python", "app.py", "app.py", 5).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn go() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(
        t.path().join("go.mod"),
        "module example.com/app\n\ngo 1.21\n",
    )
    .unwrap();
    std::fs::write(t.path().join("main.go"), "package main\n\nimport \"fmt\"\n\nfunc total(xs []int) int {\n\ts := 0\n\tfor _, x := range xs {\n\t\ts += x\n\t}\n\treturn s\n}\n\nfunc main() {\n\tr := total([]int{1, 2, 3})\n\tfmt.Println(\"result\", r)\n}\n").unwrap();
    scenario(t.path(), "go", ".", "main.go", 10).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn javascript() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("app.js"), "function total(xs) {\n  let s = 0;\n  for (const x of xs) {\n    s += x;\n  }\n  return s;\n}\n\nconst r = total([1, 2, 3]);\nconsole.log(\"result\", r);\n").unwrap();
    scenario(t.path(), "javascript", "app.js", "app.js", 6).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rust() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir(t.path().join("src")).unwrap();
    std::fs::write(
        t.path().join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(t.path().join("src/main.rs"), "fn total(xs: &[i32]) -> i32 {\n    let mut s = 0;\n    for x in xs {\n        s += x;\n    }\n    s\n}\n\nfn main() {\n    let r = total(&[1, 2, 3]);\n    println!(\"result {r}\");\n}\n").unwrap();
    scenario(t.path(), "rust", ".", "src/main.rs", 6).await;
}
