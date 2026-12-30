use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::provider::ToolSpec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Write,
    Execute,
    Network,
    /// Looking at the user's screen (screenshots).
    Observe,
    /// Controlling the user's mouse and keyboard.
    Control,
}

/// What the user sees before approving a call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Preview {
    Diff {
        path: String,
        unified: String,
        added: usize,
        removed: usize,
    },
    Command {
        command: String,
        cwd: String,
    },
    /// A file (or part of one) the agent read, for the viewer's File tab.
    File {
        path: String,
        start_line: usize,
        text: String,
    },
    Text {
        text: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
    /// Short summary for the UI, e.g. "41 lines" or "+18 −6".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Extra data for the viewer (diff, file path, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
    /// Images for the model (screenshots, image files).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<crate::image::ImageRef>,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            ..Default::default()
        }
    }
    pub fn error(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
            ..Default::default()
        }
    }
    pub fn with_summary(mut self, s: impl Into<String>) -> Self {
        self.summary = Some(s.into());
        self
    }
    pub fn with_preview(mut self, p: Preview) -> Self {
        self.preview = Some(p);
        self
    }
}

/// A command for the executor to run through the platform shell.
#[derive(Clone, Debug)]
pub struct ExecSpec {
    pub command: String,
    pub cwd: PathBuf,
    pub timeout: Duration,
    /// Receives output chunks while the command runs (for the live Output tab).
    pub on_output: Option<mpsc::UnboundedSender<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    /// Working directory after the command ran, when the executor can tell.
    pub final_cwd: Option<PathBuf>,
}

/// Where tools touch the operating system. Phase 1 ships a host executor;
/// a sandbox backend can implement the same trait later.
#[async_trait]
pub trait Executor: Send + Sync {
    fn name(&self) -> &str;
    async fn run(&self, spec: ExecSpec, cancel: CancellationToken) -> anyhow::Result<ExecOutput>;
    async fn read(&self, path: &Path) -> std::io::Result<Vec<u8>>;
    async fn write(&self, path: &Path, data: &[u8]) -> std::io::Result<()>;
    async fn exists(&self, path: &Path) -> bool;
    /// Start a command without waiting (stdin closed, stdout/stderr piped,
    /// in its own process group where the platform allows).
    fn spawn_child(&self, _command: &str, _cwd: &Path) -> anyhow::Result<tokio::process::Child> {
        anyhow::bail!("this executor can't start background processes")
    }
    /// Kill a process and everything it started.
    fn kill_tree(&self, _pid: u32) {}
}

/// Keeps sessions that work on tickets at the same time off each other's files.
pub trait FileClaims: Send + Sync {
    /// May this session change `path` now? It has the file from here on. An
    /// error says who has it.
    fn take(&self, path: &Path) -> Result<(), String>;
}

/// In `ToolCtx::settings` when a session works on a ticket on its own: tools
/// don't offer extras (such as installing something) it would wait for.
pub const UNATTENDED: &str = "unattended";

/// Shared state tools can use.
#[derive(Clone)]
pub struct ToolCtx {
    pub project_root: PathBuf,
    /// Current working directory for shell commands (persists between calls).
    pub cwd: Arc<Mutex<PathBuf>>,
    pub executor: Arc<dyn Executor>,
    /// Files this agent has read, with a hash of the content it saw.
    /// Writes require a read first, and are refused if the file changed since.
    pub read_files: Arc<Mutex<HashMap<PathBuf, u64>>>,
    /// Shared by every agent in a process: serializes writes to one path and
    /// notices when two agents edit the same file.
    pub file_guard: Arc<FileGuard>,
    /// Set for sessions that work on a ticket.
    pub claims: Option<Arc<dyn FileClaims>>,
    /// Set for those too: commands run one at a time in a project.
    pub command_lock: Option<Arc<tokio::sync::Mutex<()>>>,
    /// Which agent this context belongs to (for conflict reports).
    pub agent_id: String,
    /// A sub-agent's context.
    pub subagent: bool,
    pub cancel: CancellationToken,
    /// Live output of the running tool, forwarded to the UI.
    pub output: Option<mpsc::UnboundedSender<String>>,
    /// Free-form settings for tools (e.g. `searxng_url`).
    pub settings: Arc<BTreeMap<String, String>>,
    /// Set by the agent loop for each call (events, session records, the user).
    pub services: Option<crate::services::AgentServices>,
    /// Folders outside the project that read-only tools may use without asking
    /// (e.g. skill folders).
    pub read_roots: Arc<Vec<PathBuf>>,
    /// Commands this agent started (shared with its sub-agents).
    pub processes: Arc<crate::process::ProcessTable>,
    /// Language servers: problems reported after edits.
    pub code_intel: Option<Arc<dyn CodeIntel>>,
    /// Other things that end with the agent (e.g. its debug session).
    pub on_stop: Arc<Mutex<Vec<StopHook>>>,
    /// Ends the debug session only (the user's Stop in the Debug panel).
    pub debug_stop: Option<StopHook>,
    /// Where tools store images they return.
    pub images: Arc<crate::image::ImageStore>,
    /// The agent's permissions (e.g. to withdraw a grant when the user takes over).
    pub permissions: Option<Arc<Mutex<crate::permission::PermissionState>>>,
}

/// One problem a language server reported.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiagItem {
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// `error`, `warning`, `info` or `hint`
    pub severity: String,
    pub message: String,
    pub source: Option<String>,
}

/// Something to end when the agent stops.
pub type StopHook = Arc<dyn Fn() + Send + Sync>;

/// What the agent is doing with the user's computer, for the UIs.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ComputerInfo {
    /// `observing` (screenshots), `controlling` (mouse/keyboard), `stopped`
    /// (the user took over or stopped it) or `idle`.
    pub state: String,
    /// Which backend, e.g. `Wayland (portal + uinput)`.
    pub backend: String,
    /// The last action, e.g. `left_click 640,400`.
    pub action: String,
}

/// The state of a debug session, for the UIs (read-only view).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DebugInfo {
    /// `starting`, `stopped`, `running`, `exited` or `ended`
    pub state: String,
    pub language: String,
    pub program: String,
    /// Why it stopped (breakpoint, step, entry, pause, exception).
    pub reason: Option<String>,
    /// Where it stopped.
    pub file: Option<String>,
    pub line: Option<u32>,
    /// Frames, top first: `function  file:line`.
    pub stack: Vec<String>,
    /// Local variables: (name, value).
    pub variables: Vec<(String, String)>,
    pub exit_code: Option<i64>,
}

/// Language-server knowledge the file tools use after writing.
#[async_trait]
pub trait CodeIntel: Send + Sync {
    /// After `path` was written with `text`: a note for the model about new
    /// problems (`None` when there is nothing to say) and the current problems.
    async fn after_write(
        &self,
        ctx: &ToolCtx,
        path: &Path,
        text: &str,
    ) -> Option<(String, Vec<DiagItem>)>;
}

impl ToolCtx {
    pub fn new(project_root: PathBuf, executor: Arc<dyn Executor>) -> Self {
        Self {
            cwd: Arc::new(Mutex::new(project_root.clone())),
            project_root,
            executor,
            read_files: Arc::new(Mutex::new(HashMap::new())),
            file_guard: Arc::new(FileGuard::default()),
            agent_id: "main".into(),
            subagent: false,
            cancel: CancellationToken::new(),
            output: None,
            settings: Arc::new(BTreeMap::new()),
            services: None,
            read_roots: Arc::new(Vec::new()),
            claims: None,
            command_lock: None,
            code_intel: None,
            on_stop: Arc::new(Mutex::new(Vec::new())),
            debug_stop: None,
            images: Arc::new(crate::image::ImageStore::default()),
            permissions: None,
            processes: Arc::new(crate::process::ProcessTable::new(
                std::env::temp_dir().join(format!("pigeon-processes-{}", std::process::id())),
            )),
        }
    }

    /// End what the agent left running: background processes, debug sessions.
    pub fn stop_background(&self) {
        self.processes.stop_all();
        let hooks: Vec<_> = self.on_stop.lock().unwrap().clone();
        for h in hooks {
            h();
        }
    }

    /// Resolve a path from tool input against the current directory.
    pub fn resolve(&self, p: &str) -> PathBuf {
        let path = Path::new(p);
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.cwd.lock().unwrap().join(path)
        };
        normalize(&joined)
    }

    /// Remember that this agent has seen `bytes` as the content of `path`.
    pub fn mark_read(&self, path: &Path, bytes: &[u8]) {
        self.read_files
            .lock()
            .unwrap()
            .insert(normalize(path), content_hash(bytes));
    }

    /// Hash of the content this agent last saw, if it read the file.
    pub fn read_hash(&self, path: &Path) -> Option<u64> {
        self.read_files
            .lock()
            .unwrap()
            .get(&normalize(path))
            .copied()
    }

    pub fn is_inside_project(&self, p: &Path) -> bool {
        normalize(p).starts_with(normalize(&self.project_root))
    }

    /// Inside one of the extra read-only folders (skills).
    pub fn is_in_read_root(&self, p: &Path) -> bool {
        let n = normalize(p);
        self.read_roots.iter().any(|r| n.starts_with(normalize(r)))
    }

    /// Path shown to the user: relative to the project root when inside it.
    pub fn display_path(&self, p: &Path) -> String {
        let n = normalize(p);
        match n.strip_prefix(normalize(&self.project_root)) {
            Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().replace('\\', "/"),
            _ => n.to_string_lossy().into_owned(),
        }
    }
}

/// Change-detection hash of file content (not cryptographic).
pub fn content_hash(bytes: &[u8]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

type ConflictHandler = Box<dyn Fn(&Path, &str, &str) + Send + Sync>;

/// Protects files when several agents work in the same folder.
#[derive(Default)]
pub struct FileGuard {
    locks: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
    writers: Mutex<HashMap<PathBuf, (String, Instant)>>,
    on_conflict: Mutex<Option<ConflictHandler>>,
}

/// Two agents writing the same file within this window counts as a conflict.
pub const CONFLICT_WINDOW: std::time::Duration = std::time::Duration::from_secs(600);

impl FileGuard {
    /// The lock for one path; hold it across read-check-write.
    pub fn lock_for(&self, path: &Path) -> Arc<tokio::sync::Mutex<()>> {
        self.locks
            .lock()
            .unwrap()
            .entry(normalize(path))
            .or_default()
            .clone()
    }

    /// Record that `agent` wrote `path`. Returns the other agent if a
    /// different one wrote it recently.
    pub fn record_write(&self, path: &Path, agent: &str) -> Option<String> {
        fn root(id: &str) -> &str {
            id.split('/').next().unwrap_or(id)
        }
        let key = normalize(path);
        let previous = self
            .writers
            .lock()
            .unwrap()
            .insert(key.clone(), (agent.to_string(), Instant::now()));
        let other = previous
            // A session and its sub-agents (`id/name`) are one.
            .filter(|(a, t)| root(a) != root(agent) && t.elapsed() < CONFLICT_WINDOW)
            .map(|(a, _)| a);
        if let Some(o) = &other
            && let Some(cb) = self.on_conflict.lock().unwrap().as_ref()
        {
            cb(&key, o, agent);
        }
        other
    }

    pub fn set_conflict_handler(&self, f: impl Fn(&Path, &str, &str) + Send + Sync + 'static) {
        *self.on_conflict.lock().unwrap() = Some(Box::new(f));
    }
}

/// Lexically normalize `.` and `..` (does not touch the filesystem).
pub fn normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn kind(&self) -> ToolKind;
    /// The kind of one call, for tools whose actions differ (e.g. `debug`:
    /// launching runs a program, stepping only inspects it).
    fn kind_for(&self, _input: &Value) -> ToolKind {
        self.kind()
    }
    /// One-line description of a call, e.g. `src/main.rs` or `cargo test`.
    fn describe(&self, input: &Value) -> String;
    /// The string permission rules match against (command, path or domain).
    fn rule_subject(&self, input: &Value) -> String {
        self.describe(input)
    }
    /// Paths this call touches, for the outside-the-project check.
    fn paths(&self, _input: &Value, _ctx: &ToolCtx) -> Vec<PathBuf> {
        Vec::new()
    }
    /// Validate the input and build what the permission prompt shows.
    /// An `Err` is returned to the model as an error result without asking the user.
    async fn preview(&self, _input: &Value, _ctx: &ToolCtx) -> Result<Option<Preview>, String> {
        Ok(None)
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput;
}

/// Tools that appear while the agent runs (e.g. MCP servers connecting).
#[async_trait]
pub trait ToolSource: Send + Sync {
    /// Tool definitions to send with the next request.
    fn specs(&self) -> Vec<ToolSpec>;
    fn get(&self, name: &str) -> Option<Arc<dyn Tool>>;
    /// Text for the end of the system prompt (instructions, deferred tool names).
    fn prompt_section(&self) -> Option<String> {
        None
    }
    /// Wait (briefly) for tools that are still starting, before the first request.
    async fn ready(&self) {}
}

#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.spec().name, tool);
    }
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }
    /// Specs in a stable order (keeps the prompt cache prefix stable).
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools.values().map(|t| t.spec()).collect()
    }
    pub fn len(&self) -> usize {
        self.tools.len()
    }
    /// A copy with only the tools `keep` accepts.
    pub fn filtered(&self, keep: impl Fn(&str) -> bool) -> Self {
        Self {
            tools: self
                .tools
                .iter()
                .filter(|(n, _)| keep(n))
                .map(|(n, t)| (n.clone(), t.clone()))
                .collect(),
        }
    }
    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

/// A tool's name as people read it: `read_file` → "Read",
/// `mcp__github__create_issue` → "github · create issue".
pub fn tool_label(name: &str) -> String {
    let fixed = match name {
        "read_file" => "Read",
        "write_file" => "Write",
        "edit_file" => "Edit",
        "glob" => "Find files",
        "grep" => "Search",
        "shell" => "Run",
        "web_fetch" => "Fetch",
        "web_search" => "Web search",
        "todo_write" => "Update plan",
        "task" => "Sub Agent",
        "ask_user" => "Ask you",
        "memory" => "Memory",
        "lsp" => "Code lookup",
        "debug" => "Debug",
        "computer" => "Computer",
        "look" => "Look at image",
        "pdf" => "Read PDF",
        "process_list" => "Processes",
        "process_output" => "Process output",
        "process_stop" => "Stop process",
        "skill" => "Skill",
        "tool_search" => "Find tools",
        "list_mcp_resources" => "List resources",
        "read_mcp_resource" => "Read resource",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.to_string();
    }
    if let Some(rest) = name.strip_prefix("mcp__")
        && let Some((server, tool)) = rest.split_once("__")
    {
        return format!("{server} · {}", tool.replace('_', " "));
    }
    let words = name.replace('_', " ");
    let mut c = words.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_labels_are_readable() {
        assert_eq!(tool_label("read_file"), "Read");
        assert_eq!(tool_label("todo_write"), "Update plan");
        assert_eq!(
            tool_label("mcp__github__create_issue"),
            "github · create issue"
        );
        assert_eq!(tool_label("my_tool"), "My tool");
        assert_eq!(tool_label(""), "");
    }

    #[test]
    fn file_guard_reports_other_writers() {
        let g = FileGuard::default();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        g.set_conflict_handler(move |p, a, b| {
            s2.lock()
                .unwrap()
                .push((p.to_path_buf(), a.to_string(), b.to_string()))
        });
        assert_eq!(g.record_write(Path::new("/p/a.rs"), "one"), None);
        assert_eq!(g.record_write(Path::new("/p/a.rs"), "one"), None);
        assert_eq!(
            g.record_write(Path::new("/p/./a.rs"), "two").as_deref(),
            Some("one")
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(g.record_write(Path::new("/p/b.rs"), "one"), None);
        assert_eq!(g.record_write(Path::new("/p/b.rs"), "one/general"), None);
        assert!(
            g.record_write(Path::new("/p/b.rs"), "two/general")
                .is_some()
        );
        assert!(Arc::ptr_eq(
            &g.lock_for(Path::new("/p/a.rs")),
            &g.lock_for(Path::new("/p/x/../a.rs"))
        ));
    }
}
