//! `debug`: the agent drives a real debugger (breakpoints, stepping,
//! variables, expressions); the user watches in the Debug panel.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use pigeon_core::{DebugInfo, Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
use serde_json::{Value, json};

use crate::presets::{self, Target};
use crate::session::{Breakpoint, Outcome, Session};

const ACTIONS: &[&str] = &[
    "launch",
    "set_breakpoints",
    "continue",
    "next",
    "step_in",
    "step_out",
    "pause",
    "wait",
    "stack",
    "variables",
    "evaluate",
    "stop",
];

/// The agent's debug session (one at a time), shared with the UIs so they can
/// show and stop it.
pub struct DebugSlot {
    session: tokio::sync::Mutex<Option<Arc<Session>>>,
    /// Breakpoints set before (or kept across) launches.
    breakpoints: Mutex<BTreeMap<PathBuf, Vec<Breakpoint>>>,
    info: Mutex<Option<DebugInfo>>,
    /// Where adapters Pigeon installs live.
    adapters: PathBuf,
    /// Debuggers we offered to install this session.
    offered: Mutex<HashSet<String>>,
}

impl DebugSlot {
    pub fn new(adapters: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            session: tokio::sync::Mutex::new(None),
            breakpoints: Mutex::new(BTreeMap::new()),
            info: Mutex::new(None),
            adapters,
            offered: Mutex::new(HashSet::new()),
        })
    }

    /// The current state, for the UIs.
    pub fn info(&self) -> Option<DebugInfo> {
        self.info.lock().unwrap().clone()
    }

    /// End the session (the user pressed Stop, or the agent stopped).
    pub async fn stop(&self) -> Option<DebugInfo> {
        let s = self.session.lock().await.take();
        if let Some(s) = s {
            s.stop().await;
        }
        let mut info = self.info.lock().unwrap();
        if let Some(i) = info.as_mut()
            && i.state != "exited"
        {
            i.state = "ended".into();
        }
        info.clone()
    }

    /// Stop without waiting (for Drop paths and synchronous shutdowns).
    pub fn stop_blocking(self: &Arc<Self>) {
        let me = self.clone();
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            h.spawn(async move {
                me.stop().await;
            });
        }
    }
}

pub struct DebugTool {
    slot: Arc<DebugSlot>,
}

impl DebugTool {
    pub fn new(slot: Arc<DebugSlot>) -> Self {
        Self { slot }
    }
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn source_line(file: &str, line: i64) -> String {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|t| {
            t.lines()
                .nth((line - 1).max(0) as usize)
                .map(|l| l.trim_end().chars().take(160).collect())
        })
        .unwrap_or_default()
}

fn rel(root: &Path, f: &str) -> String {
    Path::new(f)
        .strip_prefix(root)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| f.to_string())
}

impl DebugTool {
    fn publish(&self, ctx: &ToolCtx, info: DebugInfo) {
        *self.slot.info.lock().unwrap() = Some(info.clone());
        if let Some(sv) = &ctx.services {
            sv.emit(pigeon_core::AgentEvent::Debug(info));
        }
    }

    fn base_info(&self) -> DebugInfo {
        self.slot.info.lock().unwrap().clone().unwrap_or_default()
    }

    /// Describe where the program is after a command, and update the panel.
    async fn report(&self, ctx: &ToolCtx, session: &Arc<Session>, outcome: Outcome) -> String {
        let root = &ctx.project_root;
        let mut info = self.base_info();
        let mut out = String::new();
        match &outcome {
            Outcome::Stopped { reason } => {
                info.state = "stopped".into();
                info.reason = Some(reason.clone());
                info.exit_code = None;
                let stack = session.stack().await.unwrap_or_default();
                if let Some((_, func, file, line)) = stack.first() {
                    let shown = rel(root, file);
                    out.push_str(&format!("Stopped ({reason}) in {func} at {shown}:{line}\n"));
                    let code = source_line(file, *line);
                    if !code.is_empty() {
                        out.push_str(&format!("  {line} | {code}\n"));
                    }
                    info.file = Some(shown);
                    info.line = Some(*line as u32);
                } else {
                    out.push_str(&format!("Stopped ({reason}).\n"));
                }
                info.stack = stack
                    .iter()
                    .take(20)
                    .map(|(_, f, file, l)| format!("{f}  {}:{l}", rel(root, file)))
                    .collect();
                if stack.len() > 1 {
                    out.push_str("Stack:\n");
                    for l in info.stack.iter().take(8) {
                        out.push_str(&format!("  {l}\n"));
                    }
                }
                let vars = session.variables(0, 0).await.unwrap_or_default();
                info.variables = vars
                    .iter()
                    .take(60)
                    .map(|v| (v.1.clone(), v.2.clone()))
                    .collect();
                if !vars.is_empty() {
                    out.push_str("Locals:\n");
                    for (scope, name, value, ty) in vars
                        .iter()
                        .filter(|v| !v.0.to_lowercase().contains("global"))
                        .take(25)
                    {
                        let _ = scope;
                        let ty = if ty.is_empty() {
                            String::new()
                        } else {
                            format!(" ({ty})")
                        };
                        out.push_str(&format!("  {name} = {value}{ty}\n"));
                    }
                }
            }
            Outcome::Exited { code } => {
                info.state = "exited".into();
                info.exit_code = *code;
                info.reason = None;
                info.stack.clear();
                info.variables.clear();
                out.push_str(&match code {
                    Some(c) => format!("The program exited with code {c}.\n"),
                    None => "The program ended.\n".into(),
                });
            }
            Outcome::Running => {
                info.state = "running".into();
                out.push_str("Still running (waiting for input, a long loop, or a breakpoint not reached yet). Use `wait` to keep waiting or `pause` to stop it where it is.\n");
            }
        }
        let output = session.take_output();
        if !output.trim().is_empty() {
            let lines: Vec<&str> = output.lines().collect();
            let skip = lines.len().saturating_sub(40);
            out.push_str("Program output:\n");
            if skip > 0 {
                out.push_str(&format!("  … {skip} earlier lines\n"));
            }
            for l in &lines[skip..] {
                out.push_str(&format!("  {l}\n"));
            }
        }
        self.publish(ctx, info);
        if matches!(outcome, Outcome::Exited { .. }) {
            // Nothing left to inspect: end the session.
            let s = self.slot.session.lock().await.take();
            if let Some(s) = s {
                s.stop().await;
            }
        }
        out.trim_end().to_string()
    }

    async fn offer_install(&self, m: &presets::Missing, ctx: &ToolCtx) -> bool {
        let (Some(cmd), Some(services)) = (&m.install, &ctx.services) else {
            return false;
        };
        if ctx.settings.contains_key(pigeon_core::tool::UNATTENDED)
            || !services.interactive
            || !self.slot.offered.lock().unwrap().insert(m.name.to_string())
        {
            return false;
        }
        let q = pigeon_core::Question {
            id: services.call_id.clone(),
            question: format!(
                "The debugger {} isn't installed. Install it now with `{cmd}`?",
                m.name
            ),
            options: vec![
                pigeon_core::QuestionOption {
                    label: "Install".into(),
                    description: "Installs it for Pigeon only (no sudo)".into(),
                },
                pigeon_core::QuestionOption {
                    label: "Not now".into(),
                    description: "You won't be asked again this session".into(),
                },
            ],
            multi_select: false,
        };
        let Some(pigeon_core::QuestionReply::Chosen { labels }) =
            services.ask(q, &ctx.cancel).await
        else {
            return false;
        };
        labels.first().map(String::as_str) == Some("Install")
            && pigeon_lsp::install::run(cmd, ctx).await.is_ok()
    }

    async fn launch(&self, input: &Value, ctx: &ToolCtx) -> Result<String, String> {
        if ctx.services.as_ref().is_some_and(|s| s.parent.is_some()) {
            return Err("Debugging is only available to the main agent.".into());
        }
        let program = s(input, "program").unwrap_or("").to_string();
        let Some(lang) = presets::language(s(input, "language").unwrap_or(""), &program) else {
            return Err(format!(
                "Say which `language` to debug: {}.",
                presets::LANGUAGES.join(", ")
            ));
        };
        if program.is_empty() && lang != "rust" && lang != "go" {
            return Err("`program` is required (the file to run).".into());
        }
        let cwd = s(input, "cwd")
            .map(|c| ctx.resolve(c))
            .unwrap_or_else(|| ctx.project_root.clone());
        let mut target = Target {
            language: lang.into(),
            program: if program.is_empty() {
                ".".into()
            } else {
                program.clone()
            },
            args: input
                .get("args")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            cwd: cwd.clone(),
            env: input
                .get("env")
                .and_then(Value::as_object)
                .map(|o| {
                    o.iter()
                        .map(|(k, v)| {
                            (
                                k.clone(),
                                v.as_str()
                                    .map(String::from)
                                    .unwrap_or_else(|| v.to_string()),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
            stop_on_entry: input
                .get("stop_on_entry")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        };
        // End an earlier session first.
        self.slot.stop().await;
        let plan = loop {
            match presets::plan(&target, &self.slot.adapters) {
                Ok(p) => break p,
                Err(m) => {
                    if self.offer_install(&m, ctx).await {
                        continue;
                    }
                    let how = match &m.install {
                        Some(c) => format!(" (install with `{c}`)"),
                        None if !m.note.is_empty() => format!(" ({})", m.note),
                        None => String::new(),
                    };
                    return Err(format!(
                        "{} isn't installed{how}. Tell the user, or debug with prints and tests instead.",
                        m.name
                    ));
                }
            }
        };
        // Rust: build first and debug the executable.
        let mut plan = plan;
        if lang == "rust" {
            match presets::cargo_build(&cwd, &target.program, s(input, "bin")).await {
                Ok(Some(exe)) => {
                    target.program = exe.display().to_string();
                    plan = presets::plan(&target, &self.slot.adapters)
                        .map_err(|m| format!("{} isn't installed", m.name))?;
                }
                Ok(None) => {}
                Err(e) => return Err(format!("{e:#}")),
            }
        }
        self.publish(
            ctx,
            DebugInfo {
                state: "starting".into(),
                language: lang.into(),
                program: rel(&ctx.project_root, &plan.program),
                ..Default::default()
            },
        );
        let session = Session::connect(&plan.adapter, lang, &plan.adapter_id)
            .await
            .map_err(|e| format!("{e:#}"))?;
        let bps = self.slot.breakpoints.lock().unwrap().clone();
        for (file, list) in bps {
            session.preset_breakpoints(&file, list);
        }
        *self.slot.session.lock().await = Some(session.clone());
        let wait = Duration::from_secs(
            input
                .get("wait_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(60)
                .min(600),
        );
        match session.launch(plan.launch.clone(), wait).await {
            Ok(o) => Ok(self.report(ctx, &session, o).await),
            Err(e) => {
                let out = session.take_output();
                self.slot.stop().await;
                let mut info = self.base_info();
                info.state = "ended".into();
                self.publish(ctx, info);
                Err(format!(
                    "Couldn't start debugging: {e:#}{}",
                    if out.trim().is_empty() {
                        String::new()
                    } else {
                        format!("\nOutput:\n{}", out.trim_end())
                    }
                ))
            }
        }
    }

    async fn current(&self) -> Result<Arc<Session>, String> {
        self.slot
            .session
            .lock()
            .await
            .clone()
            .ok_or_else(|| "No debug session; use `launch` first.".to_string())
    }
}

#[async_trait]
impl Tool for DebugTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "debug".into(),
            description: "Debug a program with a real debugger (Python, Go, Rust, C/C++, JavaScript/TypeScript). Typical use: set_breakpoints where you suspect the bug, launch, then inspect variables, evaluate expressions and step (next / step_in / step_out / continue) until you see where values go wrong; stop when done. Each step reports where the program stopped, the stack and local variables. One session at a time; launching ends the previous one. Lines are 1-based."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ACTIONS},
                    "language": {"type": "string", "description": "launch: python, go, rust, c, cpp, javascript or typescript (guessed from the program's extension when omitted)"},
                    "program": {"type": "string", "description": "launch: the file to run (Python/JS/TS script, Go package or file, executable); for Rust a Cargo project folder (built first) or an executable"},
                    "args": {"type": "array", "items": {"type": "string"}, "description": "launch: program arguments"},
                    "cwd": {"type": "string", "description": "launch: working directory (default: the project)"},
                    "env": {"type": "object", "additionalProperties": {"type": "string"}, "description": "launch: extra environment variables"},
                    "bin": {"type": "string", "description": "launch (Rust): which binary of the Cargo project"},
                    "stop_on_entry": {"type": "boolean", "description": "launch: stop at the first line"},
                    "file": {"type": "string", "description": "set_breakpoints: source file"},
                    "lines": {"type": "array", "items": {"type": "integer"}, "description": "set_breakpoints: all breakpoint lines for that file (replaces earlier ones; [] clears)"},
                    "condition": {"type": "string", "description": "set_breakpoints: only stop when this expression is true"},
                    "expression": {"type": "string", "description": "evaluate: expression in the program's language"},
                    "frame": {"type": "integer", "description": "variables/evaluate: stack frame (0 = top)"},
                    "depth": {"type": "integer", "description": "variables: levels of nested fields to expand (default 1)"},
                    "wait_seconds": {"type": "integer", "description": "launch/continue/wait: how long to wait for the program to stop (default 60)"}
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Execute
    }
    fn kind_for(&self, input: &Value) -> ToolKind {
        // Launching runs code; everything else drives or inspects it.
        if s(input, "action") == Some("launch") {
            ToolKind::Execute
        } else {
            ToolKind::Read
        }
    }
    fn describe(&self, input: &Value) -> String {
        let a = s(input, "action").unwrap_or("");
        match a {
            "launch" => format!("launch {}", s(input, "program").unwrap_or(""))
                .trim()
                .to_string(),
            "set_breakpoints" => format!(
                "breakpoints {}:{}",
                s(input, "file").unwrap_or(""),
                input
                    .get("lines")
                    .and_then(Value::as_array)
                    .map(|l| l
                        .iter()
                        .map(|x| x.to_string())
                        .collect::<Vec<_>>()
                        .join(","))
                    .unwrap_or_default()
            ),
            "evaluate" => format!("evaluate {}", s(input, "expression").unwrap_or("")),
            other => other.to_string(),
        }
    }
    fn rule_subject(&self, input: &Value) -> String {
        format!(
            "{} {}",
            s(input, "action").unwrap_or(""),
            s(input, "program").unwrap_or("")
        )
        .trim()
        .to_string()
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let action = s(&input, "action").unwrap_or("");
        let wait = Duration::from_secs(
            input
                .get("wait_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(60)
                .min(600),
        );
        let frame = input.get("frame").and_then(Value::as_u64).unwrap_or(0) as usize;
        let r: Result<String, String> = async {
            match action {
                "launch" => self.launch(&input, ctx).await,
                "set_breakpoints" => {
                    let file = s(&input, "file").ok_or("`file` is required")?;
                    let path = ctx.resolve(file);
                    let condition = s(&input, "condition").map(String::from);
                    let list: Vec<Breakpoint> = input
                        .get("lines")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_u64)
                                .map(|l| Breakpoint {
                                    line: l as u32,
                                    condition: condition.clone(),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    self.slot
                        .breakpoints
                        .lock()
                        .unwrap()
                        .insert(path.clone(), list.clone());
                    let n = list.len();
                    match self.slot.session.lock().await.clone() {
                        Some(sess) if !sess.is_finished() => {
                            sess.set_breakpoints(&path, list)
                                .await
                                .map_err(|e| format!("{e:#}"))?;
                            Ok(format!("{n} breakpoint(s) set in {file}."))
                        }
                        _ => Ok(format!(
                            "{n} breakpoint(s) set in {file}; they apply when you launch."
                        )),
                    }
                }
                "continue" | "next" | "step_in" | "step_out" => {
                    let sess = self.current().await?;
                    let cmd = match action {
                        "step_in" => "stepIn",
                        "step_out" => "stepOut",
                        other => other,
                    };
                    let o = sess.resume(cmd, wait).await.map_err(|e| format!("{e:#}"))?;
                    Ok(self.report(ctx, &sess, o).await)
                }
                "pause" => {
                    let sess = self.current().await?;
                    let o = sess
                        .pause(Duration::from_secs(10))
                        .await
                        .map_err(|e| format!("{e:#}"))?;
                    Ok(self.report(ctx, &sess, o).await)
                }
                "wait" => {
                    let sess = self.current().await?;
                    let o = sess.wait(wait).await;
                    Ok(self.report(ctx, &sess, o).await)
                }
                "stack" => {
                    let sess = self.current().await?;
                    let st = sess.stack().await.map_err(|e| format!("{e:#}"))?;
                    Ok(st
                        .iter()
                        .enumerate()
                        .map(|(i, (_, f, file, l))| {
                            format!("#{i} {f}  {}:{l}", rel(&ctx.project_root, file))
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
                "variables" => {
                    let sess = self.current().await?;
                    let depth = input.get("depth").and_then(Value::as_u64).unwrap_or(1) as usize;
                    let vars = sess
                        .variables(frame, depth.min(3))
                        .await
                        .map_err(|e| format!("{e:#}"))?;
                    if vars.is_empty() {
                        return Ok("No variables.".to_string());
                    }
                    let mut out = String::new();
                    let mut scope = String::new();
                    for (sc, name, value, ty) in vars.iter().take(150) {
                        if *sc != scope {
                            out.push_str(&format!("{sc}:\n"));
                            scope = sc.clone();
                        }
                        let ty = if ty.is_empty() {
                            String::new()
                        } else {
                            format!(" ({ty})")
                        };
                        out.push_str(&format!("  {name} = {value}{ty}\n"));
                    }
                    Ok(out.trim_end().to_string())
                }
                "evaluate" => {
                    let sess = self.current().await?;
                    let e = s(&input, "expression").ok_or("`expression` is required")?;
                    sess.evaluate(e, frame).await.map_err(|e| format!("{e:#}"))
                }
                "stop" => match self.slot.stop().await {
                    Some(info) => {
                        self.publish(ctx, info);
                        Ok("Debug session ended.".into())
                    }
                    None => Ok("No debug session.".into()),
                },
                other => Err(format!(
                    "unknown action {other}; use one of {}",
                    ACTIONS.join(", ")
                )),
            }
        }
        .await;
        match r {
            Ok(t) => ToolOutput::ok(t),
            Err(e) => ToolOutput::error(e),
        }
    }
}
