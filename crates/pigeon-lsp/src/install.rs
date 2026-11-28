//! Running an install command the user approved (no sudo), as one of the
//! agent's visible commands.

use std::time::Duration;

use pigeon_core::ToolCtx;

/// Refuse anything that would need administrator rights.
pub fn allowed(cmd: &str) -> bool {
    !cmd.split_whitespace()
        .any(|w| matches!(w, "sudo" | "doas" | "su" | "pkexec" | "runas"))
}

/// Run `cmd` in the project folder, showing its output live; up to 10 minutes.
pub async fn run(cmd: &str, ctx: &ToolCtx) -> anyhow::Result<()> {
    if !allowed(cmd) {
        anyhow::bail!("refusing to run an install command that needs administrator rights");
    }
    let p = ctx.processes.start(
        &ctx.executor,
        cmd,
        &ctx.project_root,
        false,
        ctx.output.clone(),
        None,
    )?;
    match p.wait(Duration::from_secs(600), &ctx.cancel).await {
        pigeon_core::process::Wait::Exited(Some(0)) => {
            ctx.processes.forget(&p.id);
            Ok(())
        }
        pigeon_core::process::Wait::Exited(code) => {
            ctx.processes.forget(&p.id);
            let (out, err) = p.streams();
            anyhow::bail!(
                "`{cmd}` failed (exit {}): {}",
                code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()),
                format!("{out}{err}").lines().last().unwrap_or("")
            )
        }
        _ => {
            p.stop();
            ctx.processes.forget(&p.id);
            anyhow::bail!("`{cmd}` didn't finish")
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_admin_rights() {
        assert!(super::allowed("npm install -g pyright"));
        assert!(!super::allowed("sudo apt install clangd"));
    }
}
