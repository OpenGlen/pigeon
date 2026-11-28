use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
}

/// Shared state tools can use.
#[derive(Clone)]
pub struct ToolCtx {
    pub project_root: PathBuf,
    /// Current working directory for shell commands (persists between calls).
    pub cwd: Arc<Mutex<PathBuf>>,
    pub executor: Arc<dyn Executor>,
    /// Files read in this session (write_file requires a read before overwriting).
    pub read_files: Arc<Mutex<HashSet<PathBuf>>>,
    pub cancel: CancellationToken,
    /// Live output of the running tool, forwarded to the UI.
    pub output: Option<mpsc::UnboundedSender<String>>,
    /// Free-form settings for tools (e.g. `searxng_url`).
    pub settings: Arc<BTreeMap<String, String>>,
}

impl ToolCtx {
    pub fn new(project_root: PathBuf, executor: Arc<dyn Executor>) -> Self {
        Self {
            cwd: Arc::new(Mutex::new(project_root.clone())),
            project_root,
            executor,
            read_files: Arc::new(Mutex::new(HashSet::new())),
            cancel: CancellationToken::new(),
            output: None,
            settings: Arc::new(BTreeMap::new()),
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

    pub fn is_inside_project(&self, p: &Path) -> bool {
        normalize(p).starts_with(normalize(&self.project_root))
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
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}
