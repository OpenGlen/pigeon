//! User hooks, compatible with Claude Code: commands that run on agent events
//! (PreToolUse, PostToolUse, UserPromptSubmit, Stop, SubagentStop, PreCompact,
//! SessionStart, SessionEnd, Notification), get the event as JSON on stdin and
//! answer with an exit code (2 = block) or JSON on stdout.
//!
//! Sources: Pigeon's global config; the project's `.pigeon/config.toml` and
//! `.pigeon/hooks.json`; with `[hooks] import_claude = true`, Claude Code's
//! `~/.claude/settings.json` and the project's `.claude/settings.json` and
//! `.claude/settings.local.json`. Hooks that come with a project run only after
//! `pigeon hooks trust` in that project (again whenever they change).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use pigeon_config::{Dirs, HookGroup};
use pigeon_core::hooks::{HookOutcome, HookPermission, HookRun, Hooks};
use serde_json::{Value, json};

pub const EVENTS: &[&str] = &[
    "PreToolUse",
    "PostToolUse",
    "UserPromptSubmit",
    "Stop",
    "SubagentStop",
    "PreCompact",
    "SessionStart",
    "SessionEnd",
    "Notification",
];

/// Pigeon tool name → Claude Code's, so hooks written for Claude Code match.
pub fn claude_name(tool: &str) -> &str {
    match tool {
        "shell" => "Bash",
        "read_file" => "Read",
        "write_file" => "Write",
        "edit_file" => "Edit",
        "glob" => "Glob",
        "grep" => "Grep",
        "web_fetch" => "WebFetch",
        "web_search" => "WebSearch",
        "task" => "Task",
        "todo_write" => "TodoWrite",
        "ask_user" => "AskUserQuestion",
        other => other,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    PigeonGlobal(PathBuf),
    PigeonProject(PathBuf),
    ClaudeUser(PathBuf),
    ClaudeProject(PathBuf),
}

impl Source {
    pub fn path(&self) -> &Path {
        match self {
            Source::PigeonGlobal(p)
            | Source::PigeonProject(p)
            | Source::ClaudeUser(p)
            | Source::ClaudeProject(p) => p,
        }
    }
    fn is_project(&self) -> bool {
        matches!(self, Source::PigeonProject(_) | Source::ClaudeProject(_))
    }
    fn claude(&self) -> bool {
        matches!(self, Source::ClaudeUser(_) | Source::ClaudeProject(_))
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub event: String,
    pub matcher: Option<String>,
    regex: Option<regex::Regex>,
    pub command: String,
    pub timeout: Duration,
    pub source: Source,
}

impl Entry {
    fn matches(&self, tool: Option<&str>) -> bool {
        match (&self.regex, tool) {
            (None, _) | (_, None) => true,
            (Some(r), Some(t)) => r.is_match(t) || r.is_match(claude_name(t)),
        }
    }
}

/// The hooks of one project.
pub struct HookSet {
    pub entries: Vec<Entry>,
    /// Project hooks that aren't trusted yet (not run).
    pub untrusted: Vec<Entry>,
    pub project: PathBuf,
    /// Problems in the config (unknown events, bad matchers).
    pub problems: Vec<String>,
}

fn groups_from_json(v: &Value) -> BTreeMap<String, Vec<HookGroup>> {
    v.get("hooks")
        .and_then(|h| serde_json::from_value(h.clone()).ok())
        .unwrap_or_default()
}

fn groups_from_toml(path: &Path) -> BTreeMap<String, Vec<HookGroup>> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| toml::from_str::<pigeon_config::Config>(&t).ok())
        .map(|c| c.hooks.events)
        .unwrap_or_default()
}

fn groups_from_json_file(path: &Path) -> BTreeMap<String, Vec<HookGroup>> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map(|v| groups_from_json(&v))
        .unwrap_or_default()
}

fn trust_file(dirs: &Dirs) -> PathBuf {
    dirs.state.join("trusted-hooks.json")
}

/// A fingerprint of the project's own hooks (trust ends when they change).
fn fingerprint(entries: &[Entry]) -> String {
    let mut s = String::new();
    for e in entries.iter().filter(|e| e.source.is_project()) {
        s.push_str(&format!(
            "{}|{:?}|{}|{}\n",
            e.event,
            e.matcher,
            e.command,
            e.source.path().display()
        ));
    }
    format!("{:x}", md5_like(&s))
}

// A small stable hash (FNV-1a, 64-bit) — enough to notice edits.
fn md5_like(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

impl HookSet {
    /// Read every source for the project at `cwd`.
    pub fn load(dirs: &Dirs, cwd: &Path, import_claude: bool) -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let mut sources: Vec<(Source, BTreeMap<String, Vec<HookGroup>>)> = vec![
            (
                Source::PigeonGlobal(dirs.config_file()),
                groups_from_toml(&dirs.config_file()),
            ),
            (
                Source::PigeonProject(cwd.join(".pigeon/config.toml")),
                groups_from_toml(&cwd.join(".pigeon/config.toml")),
            ),
            (
                Source::PigeonProject(cwd.join(".pigeon/hooks.json")),
                groups_from_json_file(&cwd.join(".pigeon/hooks.json")),
            ),
        ];
        if import_claude {
            if let Some(h) = &home {
                let p = h.join(".claude/settings.json");
                sources.push((Source::ClaudeUser(p.clone()), groups_from_json_file(&p)));
            }
            for name in ["settings.json", "settings.local.json"] {
                let p = cwd.join(".claude").join(name);
                sources.push((Source::ClaudeProject(p.clone()), groups_from_json_file(&p)));
            }
        }
        let mut entries = Vec::new();
        let mut problems = Vec::new();
        for (source, groups) in sources {
            for (event, list) in groups {
                if !EVENTS.contains(&event.as_str()) {
                    problems.push(format!(
                        "{}: unknown hook event '{event}'",
                        source.path().display()
                    ));
                    continue;
                }
                for g in list {
                    let m = g
                        .matcher
                        .clone()
                        .filter(|m| !m.trim().is_empty() && m != "*");
                    let regex = match &m {
                        Some(m) => match regex::Regex::new(&format!("^(?:{m})$")) {
                            Ok(r) => Some(r),
                            Err(e) => {
                                problems.push(format!(
                                    "{}: bad matcher '{m}': {e}",
                                    source.path().display()
                                ));
                                continue;
                            }
                        },
                        None => None,
                    };
                    for h in g.hooks {
                        if h.kind != "command" && !h.kind.is_empty() {
                            problems.push(format!(
                                "{}: only command hooks are supported (got '{}')",
                                source.path().display(),
                                h.kind
                            ));
                            continue;
                        }
                        entries.push(Entry {
                            event: event.clone(),
                            matcher: m.clone(),
                            regex: regex.clone(),
                            command: h.command,
                            timeout: Duration::from_secs(h.timeout.unwrap_or(60).clamp(1, 600)),
                            source: source.clone(),
                        });
                    }
                }
            }
        }
        let trusted = std::fs::read_to_string(trust_file(dirs))
            .ok()
            .and_then(|t| serde_json::from_str::<BTreeMap<String, String>>(&t).ok())
            .and_then(|m| m.get(&cwd.display().to_string()).cloned());
        let ok = trusted.as_deref() == Some(fingerprint(&entries).as_str());
        let (untrusted, entries): (Vec<Entry>, Vec<Entry>) = entries
            .into_iter()
            .partition(|e| e.source.is_project() && !ok);
        Self {
            entries,
            untrusted,
            project: cwd.to_path_buf(),
            problems,
        }
    }

    /// Trust the project's own hooks as they are now.
    pub fn trust(dirs: &Dirs, cwd: &Path, import_claude: bool) -> anyhow::Result<usize> {
        let set = Self::load(dirs, cwd, import_claude);
        let all: Vec<Entry> = set
            .entries
            .iter()
            .chain(set.untrusted.iter())
            .cloned()
            .collect();
        let n = all.iter().filter(|e| e.source.is_project()).count();
        let path = trust_file(dirs);
        let mut map: BTreeMap<String, String> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        map.insert(cwd.display().to_string(), fingerprint(&all));
        std::fs::create_dir_all(&dirs.state)?;
        std::fs::write(path, serde_json::to_string_pretty(&map)?)?;
        Ok(n)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Claude Code hooks expect its tool names and `file_path`.
fn claude_payload(mut p: Value) -> Value {
    if let Some(t) = p.get("tool_name").and_then(Value::as_str).map(String::from) {
        p["tool_name"] = json!(claude_name(&t));
        if let Some(path) = p["tool_input"].get("path").cloned()
            && p["tool_input"].get("file_path").is_none()
            && p["tool_input"].is_object()
        {
            p["tool_input"]["file_path"] = path;
        }
    }
    p
}

async fn run_one(e: &Entry, payload: &Value, project: &Path) -> HookRun {
    use tokio::io::AsyncWriteExt;
    let started = Instant::now();
    let input = if e.source.claude() {
        claude_payload(payload.clone())
    } else {
        payload.clone()
    };
    #[cfg(windows)]
    let mut cmd = {
        // cmd doesn't understand the usual escaping of quotes: pass the line as it is.
        let mut c = tokio::process::Command::new("cmd");
        c.raw_arg(format!("/S /C \"{}\"", e.command));
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(&e.command);
        c
    };
    cmd.current_dir(project)
        .env("PIGEON_PROJECT_DIR", project)
        .env("CLAUDE_PROJECT_DIR", project)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut run = HookRun {
        command: e.command.clone(),
        ..Default::default()
    };
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            run.stderr = format!("couldn't start the hook: {err}");
            return run;
        }
    };
    let mut child = child;
    if let Some(mut stdin) = child.stdin.take() {
        let data = serde_json::to_vec(&input).unwrap_or_default();
        tokio::spawn(async move {
            let _ = stdin.write_all(&data).await;
        });
    }
    match tokio::time::timeout(e.timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => {
            run.exit_code = out.status.code();
            run.stdout = String::from_utf8_lossy(&out.stdout)
                .chars()
                .take(20_000)
                .collect();
            run.stderr = String::from_utf8_lossy(&out.stderr)
                .chars()
                .take(20_000)
                .collect();
        }
        Ok(Err(err)) => run.stderr = format!("the hook failed: {err}"),
        Err(_) => run.stderr = format!("the hook timed out after {} s", e.timeout.as_secs()),
    }
    run.ms = started.elapsed().as_millis() as u64;
    run
}

/// Fold one run into the outcome (Claude Code's rules).
fn apply(event: &str, run: &HookRun, out: &mut HookOutcome) {
    match run.exit_code {
        Some(2) => {
            let why = if run.stderr.trim().is_empty() {
                "blocked by a hook".to_string()
            } else {
                run.stderr.trim().to_string()
            };
            out.block.get_or_insert(why);
        }
        Some(0) => {
            let text = run.stdout.trim();
            if text.starts_with('{')
                && let Ok(v) = serde_json::from_str::<Value>(text)
            {
                if v.get("continue") == Some(&json!(false)) {
                    out.stop.get_or_insert(
                        v["stopReason"]
                            .as_str()
                            .unwrap_or("stopped by a hook")
                            .to_string(),
                    );
                }
                let reason = v["reason"].as_str().unwrap_or("").to_string();
                match v["decision"].as_str() {
                    Some("block") => {
                        out.block.get_or_insert(if reason.is_empty() {
                            "blocked by a hook".into()
                        } else {
                            reason.clone()
                        });
                    }
                    Some("approve") if event == "PreToolUse" => {
                        out.permission
                            .get_or_insert((HookPermission::Allow, reason.clone()));
                    }
                    _ => {}
                }
                let hs = &v["hookSpecificOutput"];
                if let Some(d) = hs["permissionDecision"].as_str() {
                    let why = hs["permissionDecisionReason"]
                        .as_str()
                        .unwrap_or("")
                        .to_string();
                    let p = match d {
                        "deny" => Some(HookPermission::Deny),
                        "ask" => Some(HookPermission::Ask),
                        "allow" => Some(HookPermission::Allow),
                        _ => None,
                    };
                    if let Some(p) = p {
                        // deny > ask > allow when hooks disagree.
                        let rank = |p: &HookPermission| match p {
                            HookPermission::Deny => 2,
                            HookPermission::Ask => 1,
                            HookPermission::Allow => 0,
                        };
                        if out
                            .permission
                            .as_ref()
                            .is_none_or(|(old, _)| rank(&p) > rank(old))
                        {
                            out.permission = Some((p, why));
                        }
                    }
                }
                if let Some(c) = hs["additionalContext"].as_str() {
                    out.context.push(c.to_string());
                }
            } else if !text.is_empty() && matches!(event, "UserPromptSubmit" | "SessionStart") {
                // Plain output of these events is context for the model.
                out.context.push(text.to_string());
            }
        }
        // Other exit codes: an error that doesn't block (shown to the user).
        _ => {}
    }
}

#[async_trait]
impl Hooks for HookSet {
    fn has(&self, event: &str, tool: Option<&str>) -> bool {
        self.entries
            .iter()
            .any(|e| e.event == event && e.matches(tool))
    }

    async fn run(&self, event: &str, tool: Option<&str>, payload: Value) -> HookOutcome {
        let todo: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| e.event == event && e.matches(tool))
            .collect();
        let runs =
            futures::future::join_all(todo.iter().map(|e| run_one(e, &payload, &self.project)))
                .await;
        let mut out = HookOutcome::default();
        for r in &runs {
            apply(event, r, &mut out);
        }
        out.ran = runs;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(t: &Path) -> Dirs {
        Dirs {
            config: t.join("cfg"),
            data: t.join("data"),
            state: t.join("state"),
        }
    }

    fn write(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    #[tokio::test]
    async fn sources_trust_and_matching() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs(t.path());
        let proj = t.path().join("proj");
        write(
            &d.config_file(),
            "[[hooks.PreToolUse]]\nmatcher = \"shell|write_file\"\nhooks = [{ type = \"command\", command = \"echo global\" }]\n",
        );
        write(
            &proj.join(".pigeon/config.toml"),
            "[[hooks.Stop]]\nhooks = [{ type = \"command\", command = \"echo project\" }]\n[[hooks.Bogus]]\nhooks = []\n",
        );
        write(
            &proj.join(".claude/settings.json"),
            r#"{"hooks":{"PostToolUse":[{"matcher":"Edit","hooks":[{"type":"command","command":"echo claude"}]}]}}"#,
        );
        let s = HookSet::load(&d, &proj, false);
        assert_eq!(s.entries.len(), 1, "project hooks wait for trust");
        assert_eq!(s.untrusted.len(), 1);
        assert!(s.problems[0].contains("unknown hook event 'Bogus'"));
        assert!(s.has("PreToolUse", Some("shell")));
        assert!(s.has("PreToolUse", Some("write_file")));
        assert!(!s.has("PreToolUse", Some("read_file")));
        // Trusted: project hooks run; Claude's only when imported.
        assert_eq!(HookSet::trust(&d, &proj, false).unwrap(), 1);
        let s = HookSet::load(&d, &proj, false);
        assert!(s.has("Stop", None) && s.untrusted.is_empty());
        assert!(!s.has("PostToolUse", Some("edit_file")));
        let s = HookSet::load(&d, &proj, true);
        assert!(
            !s.has("PostToolUse", Some("edit_file")),
            "a new project source needs trust again"
        );
        HookSet::trust(&d, &proj, true).unwrap();
        let s = HookSet::load(&d, &proj, true);
        assert!(
            s.has("PostToolUse", Some("edit_file")),
            "Claude matcher 'Edit' matches edit_file"
        );
        // Editing a project hook ends the trust.
        write(
            &proj.join(".pigeon/config.toml"),
            "[[hooks.Stop]]\nhooks = [{ type = \"command\", command = \"rm -rf /\" }]\n",
        );
        assert!(!HookSet::load(&d, &proj, true).has("Stop", None));
    }

    async fn outcome(event: &str, cmd: &str, claude: bool) -> HookOutcome {
        let t = tempfile::tempdir().unwrap();
        let src = if claude {
            Source::ClaudeUser(t.path().join("s.json"))
        } else {
            Source::PigeonGlobal(t.path().join("c.toml"))
        };
        let set = HookSet {
            entries: vec![Entry {
                event: event.into(),
                matcher: None,
                regex: None,
                command: cmd.into(),
                timeout: Duration::from_secs(5),
                source: src,
            }],
            untrusted: vec![],
            project: t.path().to_path_buf(),
            problems: vec![],
        };
        set.run(event, Some("shell"), json!({"tool_name": "shell", "tool_input": {"command": "rm -rf x", "path": "a.rs"}, "prompt": "hi"})).await
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn quotes_reach_cmd_unchanged() {
        let o = outcome(
            "Stop",
            r#"echo {"decision":"block","reason":"run the tests first"}"#,
            false,
        )
        .await;
        assert_eq!(o.block.as_deref(), Some("run the tests first"));
        let o = outcome("PreToolUse", "echo no rm please>&2& exit 2", false).await;
        assert_eq!(o.block.as_deref(), Some("no rm please"));
    }

    // The hooks here are written for sh.
    #[cfg(unix)]
    #[tokio::test]
    async fn exit_codes_and_json() {
        let o = outcome("PreToolUse", "echo 'no rm please' >&2; exit 2", false).await;
        assert_eq!(o.block.as_deref(), Some("no rm please"));
        let o = outcome("PreToolUse", r#"echo '{"hookSpecificOutput":{"permissionDecision":"allow","permissionDecisionReason":"safe"}}'"#, false).await;
        assert_eq!(o.permission, Some((HookPermission::Allow, "safe".into())));
        let o = outcome("PreToolUse", r#"echo '{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"nope"}}'"#, false).await;
        assert_eq!(o.permission.unwrap().0, HookPermission::Deny);
        let o = outcome(
            "Stop",
            r#"echo '{"decision":"block","reason":"run the tests first"}'"#,
            false,
        )
        .await;
        assert_eq!(o.block.as_deref(), Some("run the tests first"));
        let o = outcome("UserPromptSubmit", "echo 'Today is release day'", false).await;
        assert_eq!(o.context_text().as_deref(), Some("Today is release day"));
        let o = outcome("PostToolUse", "echo 'ignored plain text'", false).await;
        assert!(o.context.is_empty());
        let o = outcome(
            "Stop",
            r#"echo '{"continue":false,"stopReason":"budget"}'"#,
            false,
        )
        .await;
        assert_eq!(o.stop.as_deref(), Some("budget"));
        let o = outcome("PreToolUse", "exit 1", false).await;
        assert!(
            o.block.is_none() && o.ran[0].exit_code == Some(1),
            "other codes don't block"
        );
        // The event arrives on stdin; Claude hooks see Claude's names.
        let o = outcome("PreToolUse", "cat", true).await;
        let v: Value = serde_json::from_str(&o.ran[0].stdout).unwrap();
        assert_eq!(v["tool_name"], "Bash");
        assert_eq!(v["tool_input"]["file_path"], "a.rs");
        let o = outcome("PreToolUse", "cat", false).await;
        assert_eq!(
            serde_json::from_str::<Value>(&o.ran[0].stdout).unwrap()["tool_name"],
            "shell"
        );
    }

    #[tokio::test]
    async fn timeouts() {
        let t = tempfile::tempdir().unwrap();
        let set = HookSet {
            entries: vec![Entry {
                event: "Stop".into(),
                matcher: None,
                regex: None,
                command: "sleep 5".into(),
                timeout: Duration::from_millis(300),
                source: Source::PigeonGlobal(t.path().into()),
            }],
            untrusted: vec![],
            project: t.path().to_path_buf(),
            problems: vec![],
        };
        let o = set.run("Stop", None, json!({})).await;
        assert!(o.ran[0].stderr.contains("timed out") && o.block.is_none());
    }
}
