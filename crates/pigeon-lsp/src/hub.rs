//! `LspHub`: one agent's language servers, started on first use per file type.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use pigeon_core::{CodeIntel, DiagItem};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{LspClient, path_of};

/// How to start one language server.
#[derive(Clone, Debug)]
pub struct ServerSpec {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// `.rs` -> `rust`
    pub extensions: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub initialization_options: Value,
    pub settings: Value,
    pub startup_timeout: Duration,
    pub request_timeout: Duration,
    pub diagnostics: bool,
    /// The command that installs it (no sudo), if there is one.
    pub install: Option<String>,
    /// What to tell the user when it can't be installed by Pigeon.
    pub install_note: Option<String>,
}

/// Messages tools print when the command is a placeholder for something not installed.
pub fn looks_missing(stderr: &str) -> bool {
    let s = stderr.to_lowercase();
    s.contains("unknown binary")
        || s.contains("is not installed")
        || s.contains("isn't installed")
        || s.contains("not found in toolchain")
}

/// Installed and actually runnable (rustup puts placeholders on PATH).
pub fn installed(spec: &ServerSpec) -> bool {
    let p = std::path::Path::new(&spec.command);
    let found = if p.is_absolute() {
        p.is_file()
    } else {
        std::env::var_os("PATH").is_some_and(|path| {
            let exts: &[&str] = if cfg!(windows) {
                &[".exe", ".cmd", ".bat", ""]
            } else {
                &[""]
            };
            std::env::split_paths(&path).any(|d| {
                exts.iter()
                    .any(|e| d.join(format!("{}{e}", spec.command)).is_file())
            })
        })
    };
    if !found {
        return false;
    }
    // A rustup proxy without its component answers `--version` with "Unknown binary".
    match std::process::Command::new(&spec.command)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
    {
        Ok(o) => !looks_missing(&String::from_utf8_lossy(&o.stderr)),
        Err(_) => false,
    }
}

fn exts(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(e, l)| (e.to_string(), l.to_string()))
        .collect()
}

/// Servers Pigeon knows how to start.
pub fn builtins() -> Vec<ServerSpec> {
    let mk = |name: &str,
              command: &str,
              args: &[&str],
              e: BTreeMap<String, String>,
              install: Option<&str>,
              note: Option<&str>| ServerSpec {
        name: name.into(),
        command: command.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        extensions: e,
        env: BTreeMap::new(),
        initialization_options: Value::Null,
        settings: Value::Null,
        startup_timeout: Duration::from_secs(30),
        request_timeout: Duration::from_secs(60),
        diagnostics: true,
        install: install.map(String::from),
        install_note: note.map(String::from),
    };
    vec![
        mk(
            "rust-analyzer",
            "rust-analyzer",
            &[],
            exts(&[(".rs", "rust")]),
            Some("rustup component add rust-analyzer"),
            None,
        ),
        mk(
            "typescript",
            "typescript-language-server",
            &["--stdio"],
            exts(&[
                (".ts", "typescript"),
                (".tsx", "typescriptreact"),
                (".js", "javascript"),
                (".jsx", "javascriptreact"),
                (".mjs", "javascript"),
                (".cjs", "javascript"),
            ]),
            Some("npm install -g typescript-language-server typescript"),
            None,
        ),
        mk(
            "pyright",
            "pyright-langserver",
            &["--stdio"],
            exts(&[(".py", "python"), (".pyi", "python")]),
            Some("npm install -g pyright"),
            None,
        ),
        mk(
            "gopls",
            "gopls",
            &[],
            exts(&[(".go", "go")]),
            Some("go install golang.org/x/tools/gopls@latest"),
            None,
        ),
        mk(
            "clangd",
            "clangd",
            &[],
            exts(&[
                (".c", "c"),
                (".h", "c"),
                (".cc", "cpp"),
                (".cpp", "cpp"),
                (".cxx", "cpp"),
                (".hpp", "cpp"),
                (".hh", "cpp"),
            ]),
            None,
            Some(
                "Install clangd with your system's package manager (e.g. `apt install clangd`, `brew install llvm`).",
            ),
        ),
    ]
}

fn toml_to_json(v: &Option<toml::Value>) -> Value {
    v.as_ref()
        .and_then(|t| serde_json::to_value(t).ok())
        .unwrap_or(Value::Null)
}

/// Built-ins plus `[lsp.servers]` (same name replaces the built-in), minus disabled ones.
pub fn specs(cfg: &pigeon_config::LspConfig) -> Vec<ServerSpec> {
    let mut out = builtins();
    for (name, e) in &cfg.servers {
        let base = out.iter().find(|s| &s.name == name).cloned();
        let Some(command) = e
            .command
            .clone()
            .or_else(|| base.as_ref().map(|b| b.command.clone()))
        else {
            continue;
        };
        let spec = ServerSpec {
            name: name.clone(),
            command,
            args: if e.args.is_empty() {
                base.as_ref().map(|b| b.args.clone()).unwrap_or_default()
            } else {
                e.args.clone()
            },
            extensions: if e.extensions.is_empty() {
                base.as_ref()
                    .map(|b| b.extensions.clone())
                    .unwrap_or_default()
            } else {
                e.extensions.clone()
            },
            env: e.env.clone(),
            initialization_options: toml_to_json(&e.initialization_options),
            settings: toml_to_json(&e.settings),
            startup_timeout: Duration::from_secs(e.startup_timeout.unwrap_or(30)),
            request_timeout: Duration::from_secs(e.request_timeout.unwrap_or(60)),
            diagnostics: e.diagnostics.unwrap_or(true),
            install: base.as_ref().and_then(|b| b.install.clone()),
            install_note: base.as_ref().and_then(|b| b.install_note.clone()),
        };
        out.retain(|s| &s.name != name);
        out.push(spec);
    }
    out.retain(|s| !cfg.disabled.contains(&s.name));
    out
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ServerState {
    NotStarted,
    Running,
    /// The command isn't installed.
    Missing {
        install: Option<String>,
        note: Option<String>,
    },
    Failed {
        error: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerStatus {
    pub name: String,
    pub command: String,
    pub extensions: Vec<String>,
    pub state: ServerState,
}

struct Slot {
    client: Option<Arc<LspClient>>,
    state: ServerState,
    restarts: u32,
}

pub struct LspHub {
    specs: Vec<ServerSpec>,
    root: PathBuf,
    wait: Duration,
    slots: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Slot>>>>,
    /// Problems seen so far, to report only new ones after an edit.
    seen: Mutex<HashMap<String, Vec<DiagItem>>>,
    states: Mutex<HashMap<String, ServerState>>,
    /// Servers we already offered to install.
    offered: Mutex<std::collections::HashSet<String>>,
}

/// A server isn't available for a file.
#[derive(Debug)]
pub enum Unavailable {
    NoServer,
    Missing {
        name: String,
        install: Option<String>,
        note: Option<String>,
    },
    Failed(String),
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unavailable::NoServer => write!(f, "no language server is set up for this file type"),
            Unavailable::Missing {
                name,
                install,
                note,
            } => {
                write!(f, "the language server {name} isn't installed")?;
                if let Some(c) = install {
                    write!(f, " (install with `{c}`)")?;
                }
                if let Some(n) = note {
                    write!(f, ". {n}")?;
                }
                Ok(())
            }
            Unavailable::Failed(e) => write!(f, "the language server failed: {e}"),
        }
    }
}

fn severity(n: Option<u64>) -> &'static str {
    match n {
        Some(1) => "error",
        Some(2) => "warning",
        Some(3) => "info",
        _ => "hint",
    }
}

impl LspHub {
    pub fn new(specs: Vec<ServerSpec>, root: PathBuf, wait: Duration) -> Self {
        Self {
            specs,
            root,
            wait,
            slots: Mutex::new(HashMap::new()),
            seen: Mutex::new(HashMap::new()),
            states: Mutex::new(HashMap::new()),
            offered: Mutex::new(Default::default()),
        }
    }

    /// From the agent's config; `None` when language servers are turned off.
    pub fn from_config(cfg: &pigeon_config::Config, root: &Path) -> Option<Arc<Self>> {
        if cfg.lsp.enabled == Some(false) {
            return None;
        }
        Some(Arc::new(Self::new(
            specs(&cfg.lsp),
            root.to_path_buf(),
            Duration::from_millis(cfg.lsp.diagnostics_wait_ms.unwrap_or(1500)),
        )))
    }

    pub fn spec_for(&self, path: &Path) -> Option<&ServerSpec> {
        let ext = format!(".{}", path.extension()?.to_string_lossy());
        self.specs.iter().find(|s| s.extensions.contains_key(&ext))
    }

    pub fn statuses(&self) -> Vec<ServerStatus> {
        let states = self.states.lock().unwrap();
        self.specs
            .iter()
            .map(|s| ServerStatus {
                name: s.name.clone(),
                command: s.command.clone(),
                extensions: s.extensions.keys().cloned().collect(),
                state: states
                    .get(&s.name)
                    .cloned()
                    .unwrap_or(ServerState::NotStarted),
            })
            .collect()
    }

    pub fn specs_list(&self) -> &[ServerSpec] {
        &self.specs
    }

    /// The running server for `path`, starting it if needed.
    pub async fn client_for(&self, path: &Path) -> Result<Arc<LspClient>, Unavailable> {
        let spec = self.spec_for(path).ok_or(Unavailable::NoServer)?.clone();
        let slot = self
            .slots
            .lock()
            .unwrap()
            .entry(spec.name.clone())
            .or_insert_with(|| {
                Arc::new(tokio::sync::Mutex::new(Slot {
                    client: None,
                    state: ServerState::NotStarted,
                    restarts: 0,
                }))
            })
            .clone();
        let mut s = slot.lock().await;
        if let Some(c) = &s.client {
            if c.is_alive() {
                return Ok(c.clone());
            }
            s.client = None;
            s.restarts += 1;
        }
        if s.restarts > 3 {
            return Err(Unavailable::Failed(format!("{} keeps crashing", spec.name)));
        }
        if let ServerState::Missing { install, note } = &s.state {
            return Err(Unavailable::Missing {
                name: spec.name.clone(),
                install: install.clone(),
                note: note.clone(),
            });
        }
        let r = LspClient::start(&spec, &self.root).await;
        let (state, result) = match r {
            Ok(c) => {
                s.client = Some(c.clone());
                (ServerState::Running, Ok(c))
            }
            Err(e) => {
                let missing = e
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound);
                if missing {
                    let st = ServerState::Missing {
                        install: spec.install.clone(),
                        note: spec.install_note.clone(),
                    };
                    (
                        st,
                        Err(Unavailable::Missing {
                            name: spec.name.clone(),
                            install: spec.install.clone(),
                            note: spec.install_note.clone(),
                        }),
                    )
                } else {
                    let msg = format!("{e:#}");
                    (
                        ServerState::Failed { error: msg.clone() },
                        Err(Unavailable::Failed(msg)),
                    )
                }
            }
        };
        s.state = state.clone();
        self.states.lock().unwrap().insert(spec.name.clone(), state);
        result
    }

    /// Like `client_for`, but when the server isn't installed and has an install
    /// command, ask the user (once) whether to install it now, and do so.
    pub async fn client_with_install(
        &self,
        path: &Path,
        ctx: &pigeon_core::ToolCtx,
    ) -> Result<Arc<LspClient>, Unavailable> {
        match self.client_for(path).await {
            Err(Unavailable::Missing {
                name,
                install: Some(cmd),
                note,
            }) => {
                if self.offer_install(&name, &cmd, ctx).await {
                    self.reset(&name).await;
                    self.client_for(path).await
                } else {
                    Err(Unavailable::Missing {
                        name,
                        install: Some(cmd),
                        note,
                    })
                }
            }
            other => other,
        }
    }

    /// Ask once per server; run the install command only when the user says so.
    async fn offer_install(&self, name: &str, cmd: &str, ctx: &pigeon_core::ToolCtx) -> bool {
        let Some(services) = &ctx.services else {
            return false;
        };
        if ctx.settings.contains_key(pigeon_core::tool::UNATTENDED)
            || !services.interactive
            || !self.offered.lock().unwrap().insert(name.to_string())
        {
            return false;
        }
        let q = pigeon_core::Question {
            // The tool call's id, so UIs show the question under that step.
            id: services.call_id.clone(),
            question: format!(
                "The language server {name} isn't installed. Install it now with `{cmd}`?"
            ),
            options: vec![
                pigeon_core::QuestionOption {
                    label: "Install".into(),
                    description: format!("Runs `{cmd}` (no sudo)"),
                },
                pigeon_core::QuestionOption {
                    label: "Not now".into(),
                    description: "Work without it; you won't be asked again this session".into(),
                },
            ],
            multi_select: false,
        };
        let Some(pigeon_core::QuestionReply::Chosen { labels }) =
            services.ask(q, &ctx.cancel).await
        else {
            return false;
        };
        if labels.first().map(String::as_str) != Some("Install") {
            return false;
        }
        crate::install::run(cmd, ctx).await.is_ok()
    }

    /// Forget that a server was missing (after installing it).
    pub async fn reset(&self, name: &str) {
        let slot = self.slots.lock().unwrap().get(name).cloned();
        if let Some(slot) = slot {
            let mut s = slot.lock().await;
            s.state = ServerState::NotStarted;
            s.restarts = 0;
        }
        self.states.lock().unwrap().remove(name);
    }

    pub async fn shutdown(&self) {
        let slots: Vec<_> = self.slots.lock().unwrap().values().cloned().collect();
        for slot in slots {
            let c = slot.lock().await.client.take();
            if let Some(c) = c {
                c.shutdown().await;
            }
        }
    }

    fn display(&self, p: &Path) -> String {
        p.strip_prefix(&self.root)
            .map(|r| r.display().to_string())
            .unwrap_or_else(|_| p.display().to_string())
    }

    fn items(&self, all: &HashMap<String, Vec<Value>>) -> Vec<DiagItem> {
        let mut out = Vec::new();
        for (uri, list) in all {
            let file = self.display(&path_of(uri));
            for d in list {
                let sev = severity(d.get("severity").and_then(Value::as_u64));
                if sev != "error" && sev != "warning" {
                    continue;
                }
                out.push(DiagItem {
                    file: file.clone(),
                    line: d["range"]["start"]["line"].as_u64().unwrap_or(0) as u32 + 1,
                    column: d["range"]["start"]["character"].as_u64().unwrap_or(0) as u32 + 1,
                    severity: sev.into(),
                    message: d
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_string(),
                    source: d.get("source").and_then(Value::as_str).map(String::from),
                });
            }
        }
        out.sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));
        out
    }
}

#[async_trait]
impl CodeIntel for LspHub {
    async fn after_write(
        &self,
        ctx: &pigeon_core::ToolCtx,
        path: &Path,
        text: &str,
    ) -> Option<(String, Vec<DiagItem>)> {
        let spec = self.spec_for(path)?;
        if !spec.diagnostics {
            return None;
        }
        let client = self.client_with_install(path, ctx).await.ok()?;
        let before = client
            .generations()
            .get(&crate::client::uri(path))
            .copied()
            .unwrap_or(0);
        client.sync(path, text, true);
        // A server that just started is still indexing; give it longer the first time.
        let young = client.started.elapsed() < Duration::from_secs(30);
        let (wait, quiet) = if young {
            (
                self.wait.max(Duration::from_secs(20)),
                Duration::from_secs(3),
            )
        } else {
            (self.wait, Duration::from_millis(600))
        };
        client.wait_for(path, before, wait, quiet).await;
        let items = self.items(&client.all_diagnostics());
        // Report what's new compared with the last report (by file and message).
        let key = |d: &DiagItem| (d.file.clone(), d.severity.clone(), d.message.clone());
        let mut seen = self.seen.lock().unwrap();
        let prev = seen
            .insert(spec.name.clone(), items.clone())
            .unwrap_or_default();
        let prev_keys: Vec<_> = prev.iter().map(key).collect();
        let new: Vec<&DiagItem> = items
            .iter()
            .filter(|d| !prev_keys.contains(&key(d)))
            .collect();
        let this_file = self.display(path);
        let had_here = prev.iter().any(|d| d.file == this_file);
        let has_here = items.iter().any(|d| d.file == this_file);
        let note = if !new.is_empty() {
            let files: std::collections::BTreeSet<&str> =
                new.iter().map(|d| d.file.as_str()).collect();
            let mut s = format!(
                "\n\n[diagnostics] {} new problem{} in {} file{}:",
                new.len(),
                if new.len() == 1 { "" } else { "s" },
                files.len(),
                if files.len() == 1 { "" } else { "s" }
            );
            for d in new.iter().take(20) {
                s.push_str(&format!(
                    "\n- {}:{}:{} {}: {}{}",
                    d.file,
                    d.line,
                    d.column,
                    d.severity,
                    d.message,
                    d.source
                        .as_ref()
                        .map(|x| format!(" ({x})"))
                        .unwrap_or_default()
                ));
            }
            if new.len() > 20 {
                s.push_str(&format!("\n- … and {} more", new.len() - 20));
            }
            s
        } else if had_here && !has_here {
            format!("\n\n[diagnostics] No problems left in {this_file}.")
        } else {
            return Some((String::new(), items));
        };
        Some((note, items))
    }
}
