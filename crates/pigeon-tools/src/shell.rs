use std::time::Duration;

use async_trait::async_trait;
use pigeon_core::{Preview, Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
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
                 Commands must not wait for input; use non-interactive flags. Default timeout {DEFAULT_TIMEOUT} s, maximum {MAX_TIMEOUT} s; \
                 a command still running at its timeout keeps running in the background. For servers, watchers and long builds set \
                 run_in_background: you get an id at once; read new output with process_output and stop it with process_stop. \
                 Use read_file, edit_file, glob and grep instead of cat, sed, find and grep."
            ),
            schema: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout_secs": {"type": "integer", "description": "Timeout in seconds (max 600)"},
                    "run_in_background": {"type": "boolean", "description": "Start it and return at once (servers, watchers, long builds)"},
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
        let background = input
            .get("run_in_background")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let unattended = ctx.settings.contains_key(pigeon_core::tool::UNATTENDED);
        if unattended && background {
            return ToolOutput::error(
                "Commands can't be left running while you work on a ticket. Run it to its end, or do without it.",
            );
        }
        let proc = match ctx.processes.start(
            &ctx.executor,
            &command,
            &cwd,
            background,
            ctx.output.clone(),
            Some(crate::executor::CWD_MARKER),
        ) {
            Ok(p) => p,
            Err(e) => return ToolOutput::error(format!("could not run the command: {e:#}")),
        };
        // Only the main agent hears about it, and only where it is started again.
        let told = if ctx.processes.wakes() && !ctx.subagent {
            "\nYou get a message when it ends, so don't poll or sleep until then."
        } else {
            ""
        };
        if background {
            return ToolOutput::ok(format!(
                "Started in the background as {id}. Output is written to {log}.{told}\nRead new output with process_output {{\"id\": \"{id}\"}}; stop it with process_stop.",
                id = proc.id,
                log = proc.log.display()
            ))
            .with_summary(format!("background {}", proc.id));
        }
        let limit = Duration::from_secs(timeout);
        let outcome = if unattended {
            proc.wait(limit, &ctx.cancel).await
        } else {
            proc.wait_or_detach(limit, &ctx.cancel).await
        };
        let (stdout, stderr_raw) = proc.streams();
        let (stderr, final_cwd) = crate::executor::split_marker(&stderr_raw);
        if let Some(c) = &final_cwd
            && c.is_dir()
        {
            *ctx.cwd.lock().unwrap() = c.clone();
        }
        let mut s = String::new();
        if !stdout.trim().is_empty() {
            s.push_str(stdout.trim_end());
            s.push('\n');
        }
        if !stderr.trim().is_empty() {
            if !s.is_empty() {
                s.push_str("\n[stderr]\n");
            }
            s.push_str(stderr.trim_end());
            s.push('\n');
        }
        if s.is_empty() {
            s.push_str("(no output)\n");
        }
        let (is_error, summary) = match outcome {
            pigeon_core::process::Wait::Cancelled => {
                proc.stop();
                ctx.processes.forget(&proc.id);
                s.push_str("\n[cancelled by the user]");
                (true, "cancelled".to_string())
            }
            pigeon_core::process::Wait::TimedOut if unattended => {
                proc.stop();
                ctx.processes.forget(&proc.id);
                s.push_str(&format!("\n[stopped after {timeout} s]"));
                (true, format!("stopped after {timeout} s"))
            }
            pigeon_core::process::Wait::TimedOut => {
                // Like a background process from now on.
                ctx.processes.move_to_background(&proc);
                s.push_str(&format!(
                    "\n[still running after {timeout} s; it continues in the background as {id}.{told} Read more with process_output {{\"id\": \"{id}\"}}, or stop it with process_stop]",
                    id = proc.id
                ));
                (false, format!("background {} after {timeout} s", proc.id))
            }
            pigeon_core::process::Wait::Detached => {
                ctx.processes.move_to_background(&proc);
                s.push_str(&format!(
                    "\n[the user moved this command to the background; it keeps running as {id}. Go on with what doesn't depend on it.{told} Read more with process_output {{\"id\": \"{id}\"}}, or stop it with process_stop]",
                    id = proc.id
                ));
                (false, format!("background {}", proc.id))
            }
            pigeon_core::process::Wait::Exited(code) => {
                ctx.processes.forget(&proc.id);
                let code = code.unwrap_or(-1);
                s.push_str(&format!("\n[exit code {code}]"));
                (code != 0, format!("exit {code}"))
            }
        };
        if let Some(c) = &final_cwd
            && *c != cwd
            // The same folder through a symlink isn't a change.
            && c.canonicalize().ok() != cwd.canonicalize().ok()
        {
            s.push_str(&format!("\n[working directory is now {}]", c.display()));
        }
        ToolOutput {
            content: s,
            is_error,
            summary: Some(summary),
            preview: None,
            images: vec![],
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
        // A folder reached through a symlink (macOS's temp folder) hasn't changed.
        std::os::unix::fs::symlink(d.path().join("sub"), d.path().join("link")).unwrap();
        let c = ToolCtx::new(d.path().join("link"), Arc::new(HostExecutor::new()));
        let out = Shell.call(json!({"command":"cd \"$(pwd -P)\""}), &c).await;
        assert!(
            !out.content.contains("working directory"),
            "{}",
            out.content
        );
        let out = Shell.call(json!({"command":"false"}), &c).await;
        assert!(out.is_error && out.content.contains("exit code 1"));
    }
}
