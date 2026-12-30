//! `process_output`, `process_stop`, `process_list`: background commands.

use async_trait::async_trait;
use pigeon_core::{Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
use serde_json::{Value, json};

const MAX_CHARS: usize = 30_000;

fn status_line(i: &pigeon_core::process::ProcessInfo) -> String {
    let state = if i.running {
        format!("running for {} s", i.seconds)
    } else if i.killed {
        "stopped".into()
    } else {
        format!(
            "exited with code {}",
            i.exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "?".into())
        )
    };
    format!(
        "{} · {} · {}",
        i.id,
        state,
        i.command.lines().next().unwrap_or("")
    )
}

pub struct ProcessOutput;
pub struct ProcessStop;
pub struct ProcessList;

#[async_trait]
impl Tool for ProcessOutput {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "process_output".into(),
            description: "Read output of a background command (started with shell run_in_background, or one that outlived its timeout). By default returns only output since your last read. Optional regex filter keeps matching lines.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "e.g. bg_1"},
                    "all": {"type": "boolean", "description": "Everything kept in memory instead of only new output"},
                    "filter": {"type": "string", "description": "Regex; only matching lines are returned"}
                },
                "required": ["id"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        input
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let id = input.get("id").and_then(Value::as_str).unwrap_or("");
        let Some(p) = ctx.processes.get(id) else {
            return ToolOutput::error(format!(
                "No process {id}. Running: {}",
                ctx.processes
                    .list()
                    .iter()
                    .map(|i| i.id.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        };
        // Its end counts as known once all its output has been read here.
        if !p.is_running() {
            p.mark_reported();
        }
        let (mut text, truncated) =
            p.read(!input.get("all").and_then(Value::as_bool).unwrap_or(false));
        if let Some(f) = input
            .get("filter")
            .and_then(Value::as_str)
            .filter(|f| !f.is_empty())
        {
            let re = match regex::Regex::new(f) {
                Ok(r) => r,
                Err(e) => return ToolOutput::error(format!("bad filter: {e}")),
            };
            text = text
                .lines()
                .filter(|l| re.is_match(l))
                .collect::<Vec<_>>()
                .join("\n");
        }
        if text.len() > MAX_CHARS {
            let mut cut = text.len() - MAX_CHARS;
            while !text.is_char_boundary(cut) {
                cut += 1;
            }
            text = format!(
                "[… earlier output in {}]\n{}",
                p.log.display(),
                &text[cut..]
            );
        }
        let info = p.info();
        let mut out = String::new();
        if truncated {
            out.push_str(&format!(
                "[older output was dropped from memory; the full log is {}]\n",
                p.log.display()
            ));
        }
        out.push_str(if text.trim().is_empty() {
            "(no new output)"
        } else {
            text.trim_end()
        });
        out.push_str(&format!("\n\n[{}]", status_line(&info)));
        ToolOutput::ok(out).with_summary(if info.running {
            "running".to_string()
        } else {
            "finished".to_string()
        })
    }
}

#[async_trait]
impl Tool for ProcessStop {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "process_stop".into(),
            description: "Stop a background command (and everything it started).".into(),
            schema: json!({
                "type": "object",
                "properties": {"id": {"type": "string"}},
                "required": ["id"],
                "additionalProperties": false
            }),
        }
    }
    // It only stops what this agent started, so it needs no prompt.
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        input
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let id = input.get("id").and_then(Value::as_str).unwrap_or("");
        if !ctx.processes.stop(id) {
            return ToolOutput::error(format!("No process {id}."));
        }
        ToolOutput::ok(format!("Stopped {id}.")).with_summary("stopped")
    }
}

#[async_trait]
impl Tool for ProcessList {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "process_list".into(),
            description: "List background commands with their state.".into(),
            schema: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, _input: &Value) -> String {
        String::new()
    }
    async fn call(&self, _input: Value, ctx: &ToolCtx) -> ToolOutput {
        let list = ctx.processes.list();
        if list.is_empty() {
            return ToolOutput::ok("No background commands.").with_summary("0");
        }
        let n = list.len();
        ToolOutput::ok(list.iter().map(status_line).collect::<Vec<_>>().join("\n"))
            .with_summary(format!("{n}"))
    }
}
