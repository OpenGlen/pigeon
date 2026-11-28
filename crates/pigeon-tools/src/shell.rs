use std::time::Duration;

use async_trait::async_trait;
use pigeon_core::{ExecSpec, Preview, Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
use serde_json::{Value, json};

use crate::util::{opt_u64, str_arg};

const DEFAULT_TIMEOUT: u64 = 120;
const MAX_TIMEOUT: u64 = 600;

pub struct Shell;

#[async_trait]
impl Tool for Shell {
    fn spec(&self) -> ToolSpec {
        let shell = if cfg!(windows) {
            "PowerShell"
        } else {
            "bash (or sh)"
        };
        ToolSpec {
            name: "shell".into(),
            description: format!(
                "Run a command in {shell} and return its output and exit code. The working directory persists between calls. \
                 Commands must not wait for input; use non-interactive flags. Default timeout {DEFAULT_TIMEOUT} s, maximum {MAX_TIMEOUT} s. \
                 Use read_file, edit_file, glob and grep instead of cat, sed, find and grep."
            ),
            schema: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout_secs": {"type": "integer", "description": "Timeout in seconds (max 600)"},
                    "description": {"type": "string", "description": "A few words on why you are running this"}
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Execute
    }
    fn describe(&self, input: &Value) -> String {
        let c = input["command"].as_str().unwrap_or("");
        let first = c.lines().next().unwrap_or("");
        if c.lines().count() > 1 {
            format!("{first} …")
        } else {
            first.to_string()
        }
    }
    fn rule_subject(&self, input: &Value) -> String {
        input["command"].as_str().unwrap_or("").trim().to_string()
    }
    async fn preview(&self, input: &Value, ctx: &ToolCtx) -> Result<Option<Preview>, String> {
        let c = str_arg(input, "command")?;
        if c.trim().is_empty() {
            return Err("command is empty".into());
        }
        let cwd = ctx.cwd.lock().unwrap().clone();
        Ok(Some(Preview::Command {
            command: c.to_string(),
            cwd: cwd.display().to_string(),
        }))
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let command = match str_arg(&input, "command") {
            Ok(c) if !c.trim().is_empty() => c.to_string(),
            Ok(_) => return ToolOutput::error("command is empty"),
            Err(e) => return ToolOutput::error(e),
        };
        let timeout = opt_u64(&input, "timeout_secs")
            .unwrap_or(DEFAULT_TIMEOUT)
            .clamp(1, MAX_TIMEOUT);
        let cwd = ctx.cwd.lock().unwrap().clone();
        let cwd = if cwd.is_dir() {
            cwd
        } else {
            ctx.project_root.clone()
        };
        let spec = ExecSpec {
            command,
            cwd: cwd.clone(),
            timeout: Duration::from_secs(timeout),
            on_output: ctx.output.clone(),
        };
        let out = match ctx.executor.run(spec, ctx.cancel.clone()).await {
            Ok(o) => o,
            Err(e) => return ToolOutput::error(format!("could not run the command: {e:#}")),
        };
        if let Some(c) = &out.final_cwd
            && c.is_dir()
        {
            *ctx.cwd.lock().unwrap() = c.clone();
        }
        let mut s = String::new();
        if !out.stdout.trim().is_empty() {
            s.push_str(out.stdout.trim_end());
            s.push('\n');
        }
        if !out.stderr.trim().is_empty() {
            if !s.is_empty() {
                s.push_str("\n[stderr]\n");
            }
            s.push_str(out.stderr.trim_end());
            s.push('\n');
        }
        if s.is_empty() {
            s.push_str("(no output)\n");
        }
        let (is_error, summary) = if out.cancelled {
            s.push_str("\n[cancelled by the user]");
            (true, "cancelled".to_string())
        } else if out.timed_out {
            s.push_str(&format!("\n[timed out after {timeout} s and was stopped]"));
            (true, format!("timed out after {timeout} s"))
        } else {
            let code = out.exit_code.unwrap_or(-1);
            s.push_str(&format!("\n[exit code {code}]"));
            (code != 0, format!("exit {code}"))
        };
        if let Some(c) = &out.final_cwd
            && *c != cwd
        {
            s.push_str(&format!("\n[working directory is now {}]", c.display()));
        }
        ToolOutput {
            content: s,
            is_error,
            summary: Some(summary),
            preview: None,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::HostExecutor;
    use std::sync::Arc;

    #[tokio::test]
    async fn runs_and_keeps_cwd() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("sub")).unwrap();
        let c = ToolCtx::new(d.path().to_path_buf(), Arc::new(HostExecutor::new()));
        let out = Shell.call(json!({"command":"cd sub && echo hi"}), &c).await;
        assert!(!out.is_error, "{}", out.content);
        assert!(out.content.contains("hi") && out.content.contains("exit code 0"));
        let out = Shell.call(json!({"command":"pwd"}), &c).await;
        assert!(out.content.contains("/sub"), "{}", out.content);
        let out = Shell.call(json!({"command":"false"}), &c).await;
        assert!(out.is_error && out.content.contains("exit code 1"));
    }
}
