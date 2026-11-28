//! A fake debug adapter for Pigeon's tests. The "program" is a text file:
//! `name = number` sets a variable, `print text` writes output, anything else
//! does nothing. Breakpoints are line numbers.
//!
//! `pigeon-dap-test-adapter` speaks DAP on stdio. With `--tcp`, it listens on
//! 127.0.0.1 (prints `listening PORT`) and, like js-debug, asks the client to
//! open a child session (`startDebugging`) where the program actually runs.

use std::collections::BTreeMap;

use pigeon_lsp::framing::{read_message, write_message};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncWrite};

struct Run {
    path: String,
    lines: Vec<String>,
    pc: usize,
    vars: BTreeMap<String, i64>,
    breakpoints: Vec<usize>,
}

struct Out<W> {
    w: W,
    seq: i64,
}

impl<W: AsyncWrite + Unpin> Out<W> {
    async fn send(&mut self, mut m: Value) {
        self.seq += 1;
        m["seq"] = json!(self.seq);
        let _ = write_message(&mut self.w, &m).await;
    }
    async fn respond(&mut self, req: &Value, body: Value) {
        self.send(json!({"type": "response", "request_seq": req["seq"], "command": req["command"], "success": true, "body": body})).await;
    }
    async fn event(&mut self, event: &str, body: Value) {
        self.send(json!({"type": "event", "event": event, "body": body}))
            .await;
    }
}

impl Run {
    /// Execute lines until a breakpoint (not the current line when resuming) or the end.
    /// Returns true when it stopped, false when it finished.
    fn run(&mut self, out: &mut Vec<Value>, step: bool) -> bool {
        let start = self.pc;
        while self.pc < self.lines.len() {
            if self.pc != start && (step || self.breakpoints.contains(&(self.pc + 1))) {
                return true;
            }
            let line = self.lines[self.pc].trim().to_string();
            if let Some((k, v)) = line.split_once('=')
                && let Ok(n) = v.trim().parse::<i64>()
            {
                self.vars.insert(k.trim().to_string(), n);
            } else if let Some(t) = line.strip_prefix("print ") {
                out.push(json!({"category": "stdout", "output": format!("{t}\n")}));
            }
            self.pc += 1;
        }
        false
    }
}

async fn session<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    mut r: R,
    w: W,
    spawn_child: Option<u16>,
) {
    let mut out = Out { w, seq: 0 };
    let mut run: Option<Run> = None;
    let mut pending_bps: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut stop_on_entry = false;
    while let Ok(Some(m)) = read_message(&mut r).await {
        if m["type"] != "request" {
            continue; // responses to our reverse requests
        }
        let cmd = m["command"].as_str().unwrap_or("").to_string();
        let a = m["arguments"].clone();
        match cmd.as_str() {
            "initialize" => {
                out.respond(&m, json!({"supportsConfigurationDoneRequest": true, "supportsEvaluateForHovers": true})).await;
            }
            "launch" | "attach" => {
                if let (Some(port), None) = (spawn_child, a.get("__pendingTargetId")) {
                    // Parent session: ask for a child session, like js-debug.
                    out.respond(&m, json!({})).await;
                    out.event("initialized", json!({})).await;
                    let mut config = a.clone();
                    config["__pendingTargetId"] = json!("target-1");
                    out.send(json!({"type": "request", "command": "startDebugging", "arguments": {"request": "launch", "configuration": config}})).await;
                    let _ = port;
                    continue;
                }
                let path = a["program"].as_str().unwrap_or("").to_string();
                let lines = std::fs::read_to_string(&path).unwrap_or_default().lines().map(String::from).collect();
                stop_on_entry = a["stopOnEntry"].as_bool().unwrap_or(false);
                run = Some(Run { path, lines, pc: 0, vars: BTreeMap::new(), breakpoints: vec![] });
                out.event("initialized", json!({})).await;
                // Like debugpy: the launch response comes after configurationDone.
                pending_bps.insert("__launch_seq".into(), vec![m["seq"].as_u64().unwrap_or(0) as usize]);
            }
            "setBreakpoints" => {
                let lines: Vec<usize> = a["breakpoints"].as_array().map(|b| b.iter().filter_map(|x| x["line"].as_u64().map(|n| n as usize)).collect()).unwrap_or_default();
                if let Some(r) = run.as_mut() {
                    r.breakpoints = lines.clone();
                }
                let body: Vec<Value> = lines.iter().map(|l| json!({"verified": true, "line": l})).collect();
                out.respond(&m, json!({"breakpoints": body})).await;
            }
            "setExceptionBreakpoints" => out.respond(&m, json!({})).await,
            "configurationDone" => {
                out.respond(&m, json!({})).await;
                if let Some(seq) = pending_bps.remove("__launch_seq") {
                    out.send(json!({"type": "response", "request_seq": seq[0], "command": "launch", "success": true})).await;
                }
                if let Some(r) = run.as_mut() {
                    let mut o = Vec::new();
                    let stopped = if stop_on_entry || r.breakpoints.contains(&1) { true } else { r.run(&mut o, false) };
                    for e in o {
                        out.event("output", e).await;
                    }
                    if stopped {
                        out.event("stopped", json!({"reason": if stop_on_entry { "entry" } else { "breakpoint" }, "threadId": 1, "allThreadsStopped": true})).await;
                    } else {
                        out.event("exited", json!({"exitCode": 0})).await;
                        out.event("terminated", json!({})).await;
                    }
                }
            }
            "threads" => out.respond(&m, json!({"threads": [{"id": 1, "name": "main"}]})).await,
            "stackTrace" => {
                let (path, line) = run.as_ref().map(|r| (r.path.clone(), r.pc + 1)).unwrap_or_default();
                out.respond(&m, json!({"stackFrames": [{"id": 1, "name": "main", "line": line, "column": 1, "source": {"path": path}}], "totalFrames": 1})).await;
            }
            "scopes" => out.respond(&m, json!({"scopes": [{"name": "Locals", "variablesReference": 100, "expensive": false}]})).await,
            "variables" => {
                let vars: Vec<Value> = run.as_ref().map(|r| r.vars.iter().map(|(k, v)| json!({"name": k, "value": v.to_string(), "type": "int", "variablesReference": 0})).collect()).unwrap_or_default();
                out.respond(&m, json!({"variables": vars})).await;
            }
            "evaluate" => {
                let e = a["expression"].as_str().unwrap_or("");
                let v = run.as_ref().and_then(|r| {
                    let (x, y) = e.split_once('+').map(|(x, y)| (x.trim(), Some(y.trim()))).unwrap_or((e.trim(), None));
                    let get = |n: &str| n.parse::<i64>().ok().or_else(|| r.vars.get(n).copied());
                    Some(get(x)? + y.map(get).unwrap_or(Some(0))?)
                });
                match v {
                    Some(n) => out.respond(&m, json!({"result": n.to_string(), "variablesReference": 0})).await,
                    None => out.send(json!({"type": "response", "request_seq": m["seq"], "command": "evaluate", "success": false, "message": format!("name '{e}' is not defined")})).await,
                }
            }
            "continue" | "next" | "stepIn" | "stepOut" => {
                out.respond(&m, json!({"allThreadsContinued": true})).await;
                let step = cmd != "continue";
                let mut o = Vec::new();
                let stopped = run.as_mut().map(|r| r.run(&mut o, step)).unwrap_or(false);
                for e in o {
                    out.event("output", e).await;
                }
                if stopped {
                    out.event("stopped", json!({"reason": if step { "step" } else { "breakpoint" }, "threadId": 1})).await;
                } else {
                    out.event("exited", json!({"exitCode": 0})).await;
                    out.event("terminated", json!({})).await;
                }
            }
            "pause" => {
                out.respond(&m, json!({})).await;
                out.event("stopped", json!({"reason": "pause", "threadId": 1})).await;
            }
            "disconnect" => {
                out.respond(&m, json!({})).await;
                return;
            }
            _ => {
                out.send(json!({"type": "response", "request_seq": m["seq"], "command": cmd, "success": false, "message": "not supported"})).await;
            }
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--tcp") {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        println!("listening {port}");
        loop {
            let (sock, _) = listener.accept().await?;
            tokio::spawn(async move {
                let (r, w) = sock.into_split();
                session(tokio::io::BufReader::new(r), w, Some(port)).await;
            });
        }
    }
    session(
        tokio::io::BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
        None,
    )
    .await;
    Ok(())
}
