//! Runs commands and file operations directly on the host.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result};
use async_trait::async_trait;
use pigeon_core::{ExecOutput, ExecSpec, Executor};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub const CWD_MARKER: &str = "__PIGEON_CWD__";

pub struct HostExecutor {
    shell: ShellKind,
}

#[derive(Clone, Debug)]
enum ShellKind {
    Bash(PathBuf),
    Sh,
    PowerShell(String),
}

impl Default for HostExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl HostExecutor {
    pub fn new() -> Self {
        let shell = if cfg!(windows) {
            let exe = if which("pwsh").is_some() {
                "pwsh"
            } else {
                "powershell"
            };
            ShellKind::PowerShell(exe.into())
        } else if let Some(b) = which("bash") {
            ShellKind::Bash(b)
        } else {
            ShellKind::Sh
        };
        Self { shell }
    }

    pub fn shell_name(&self) -> &str {
        match &self.shell {
            ShellKind::Bash(_) => "bash",
            ShellKind::Sh => "sh",
            ShellKind::PowerShell(p) => p,
        }
    }

    fn command(&self, script: &str) -> Command {
        match &self.shell {
            ShellKind::Bash(p) => {
                let mut c = Command::new(p);
                c.arg("-c").arg(wrap_posix(script));
                c
            }
            ShellKind::Sh => {
                let mut c = Command::new("sh");
                c.arg("-c").arg(wrap_posix(script));
                c
            }
            ShellKind::PowerShell(exe) => {
                let mut c = Command::new(exe);
                c.args(["-NoProfile", "-NonInteractive", "-Command"])
                    .arg(wrap_powershell(script));
                c
            }
        }
    }
}

fn wrap_posix(script: &str) -> String {
    format!(
        "trap '__pigeon_ec=$?; printf \"\\n{CWD_MARKER}%s\\n\" \"$PWD\" >&2; exit $__pigeon_ec' EXIT\n{script}\n"
    )
}

fn wrap_powershell(script: &str) -> String {
    format!(
        "try {{\n{script}\n}} finally {{ [Console]::Error.WriteLine(\"{CWD_MARKER}\" + (Get-Location).Path) }}\nif ($LASTEXITCODE) {{ exit $LASTEXITCODE }}"
    )
}

pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or(".EXE;.CMD;.BAT".into())
            .split(';')
            .map(|s| s.to_lowercase())
            .collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let p = dir.join(format!("{name}{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

async fn pump<R: AsyncRead + Unpin>(r: R, tx: Option<mpsc::UnboundedSender<String>>) -> String {
    let mut reader = BufReader::new(r);
    let mut all = String::new();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf).into_owned();
                if let Some(tx) = &tx
                    && !line.starts_with(CWD_MARKER)
                    && !line.trim_start().starts_with(CWD_MARKER)
                {
                    let _ = tx.send(line.clone());
                }
                all.push_str(&line);
            }
        }
    }
    all
}

#[cfg(unix)]
fn kill_tree(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        // The child leads its own process group, so this reaches grandchildren too.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    let _ = child.start_kill();
}

#[cfg(not(unix))]
fn kill_tree(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.start_kill();
}

#[async_trait]
impl Executor for HostExecutor {
    fn name(&self) -> &str {
        "host"
    }

    async fn run(&self, spec: ExecSpec, cancel: CancellationToken) -> Result<ExecOutput> {
        let mut cmd = self.command(&spec.command);
        cmd.current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env("PIGEON", "1")
            .env("GIT_PAGER", "cat")
            .env("PAGER", "cat");
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("starting {}", self.shell_name()))?;
        let out_task = tokio::spawn(pump(child.stdout.take().unwrap(), spec.on_output.clone()));
        let err_task = tokio::spawn(pump(child.stderr.take().unwrap(), spec.on_output.clone()));

        let mut result = ExecOutput::default();
        tokio::select! {
            status = child.wait() => {
                result.exit_code = status.ok().and_then(|s| s.code());
            }
            _ = tokio::time::sleep(spec.timeout) => {
                kill_tree(&mut child);
                let _ = child.wait().await;
                result.timed_out = true;
            }
            _ = cancel.cancelled() => {
                kill_tree(&mut child);
                let _ = child.wait().await;
                result.cancelled = true;
            }
        }
        // Background processes started by the command may keep the pipes open;
        // don't wait for them forever.
        let grace = std::time::Duration::from_millis(500);
        let stdout = match tokio::time::timeout(grace, out_task).await {
            Ok(Ok(s)) => s,
            _ => String::new(),
        };
        let stderr = match tokio::time::timeout(grace, err_task).await {
            Ok(Ok(s)) => s,
            _ => String::new(),
        };
        let (stderr, cwd) = split_marker(&stderr);
        result.stdout = stdout;
        result.stderr = stderr;
        result.final_cwd = cwd;
        Ok(result)
    }

    async fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        tokio::fs::read(path).await
    }

    async fn write(&self, path: &Path, data: &[u8]) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(path, data).await
    }

    async fn exists(&self, path: &Path) -> bool {
        tokio::fs::metadata(path).await.is_ok()
    }

    fn spawn_child(&self, command: &str, cwd: &Path) -> Result<tokio::process::Child> {
        let mut cmd = self.command(command);
        cmd.current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env("PIGEON", "1")
            .env("GIT_PAGER", "cat")
            .env("PAGER", "cat")
            // Output arrives as it happens, not when a pipe buffer fills.
            .env("PYTHONUNBUFFERED", "1");
        #[cfg(unix)]
        cmd.process_group(0);
        cmd.spawn()
            .with_context(|| format!("starting {}", self.shell_name()))
    }

    fn kill_tree(&self, pid: u32) {
        #[cfg(unix)]
        unsafe {
            // The child leads its own process group, so this reaches grandchildren too.
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
        #[cfg(not(unix))]
        {
            let _ = std::process::Command::new("taskkill")
                .args(["/T", "/F", "/PID", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

/// Remove the cwd marker line from stderr and return the directory it names.
pub fn split_marker(stderr: &str) -> (String, Option<PathBuf>) {
    let mut cwd = None;
    let mut kept = Vec::new();
    for line in stderr.split_inclusive('\n') {
        if let Some(rest) = line.trim().strip_prefix(CWD_MARKER) {
            cwd = Some(PathBuf::from(rest.trim()));
        } else {
            kept.push(line);
        }
    }
    let mut s: String = kept.concat();
    // The marker is printed after a newline; drop the blank line it leaves.
    if s.ends_with("\n\n") {
        s.pop();
    }
    if s.trim().is_empty() {
        s.clear();
    }
    (s, cwd)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;

    fn spec(cmd: &str, cwd: &Path) -> ExecSpec {
        ExecSpec {
            command: cmd.into(),
            cwd: cwd.into(),
            timeout: Duration::from_secs(10),
            on_output: None,
        }
    }

    #[tokio::test]
    async fn runs_and_tracks_cwd() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let ex = HostExecutor::new();
        let out = ex
            .run(
                spec("cd sub && echo hi && echo oops >&2 && exit 3", dir.path()),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(out.stdout.trim(), "hi");
        assert_eq!(out.stderr.trim(), "oops");
        assert_eq!(out.exit_code, Some(3));
        assert!(out.final_cwd.unwrap().ends_with("sub"));
    }

    #[tokio::test]
    async fn timeout_kills_process_tree() {
        let dir = tempfile::tempdir().unwrap();
        let ex = HostExecutor::new();
        let mut s = spec("sleep 30 & sleep 30", dir.path());
        s.timeout = Duration::from_millis(300);
        let t = std::time::Instant::now();
        let out = ex.run(s, CancellationToken::new()).await.unwrap();
        assert!(out.timed_out);
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn cancel_stops_command() {
        let dir = tempfile::tempdir().unwrap();
        let ex = HostExecutor::new();
        let c = CancellationToken::new();
        let c2 = c.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            c2.cancel();
        });
        let out = ex.run(spec("sleep 30", dir.path()), c).await.unwrap();
        assert!(out.cancelled);
    }
}
