//! One language server process: requests, notifications, open files, diagnostics.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::framing::{read_message, write_message};
use crate::hub::ServerSpec;

pub fn uri(path: &Path) -> String {
    url::Url::from_file_path(path)
        .map(|u| u.to_string())
        .unwrap_or_else(|_| format!("file://{}", path.display()))
}

pub fn path_of(uri: &str) -> PathBuf {
    url::Url::parse(uri)
        .ok()
        .and_then(|u| u.to_file_path().ok())
        .unwrap_or_else(|| PathBuf::from(uri.trim_start_matches("file://")))
}

#[derive(Default)]
struct Diags {
    /// uri -> (times published, latest diagnostics)
    by_uri: HashMap<String, (u64, Vec<Value>)>,
}

pub struct LspClient {
    pub name: String,
    out: mpsc::UnboundedSender<Value>,
    pending: Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>>,
    next: AtomicI64,
    diags: Arc<Mutex<Diags>>,
    published: Arc<Notify>,
    docs: Mutex<HashMap<String, i32>>,
    request_timeout: Duration,
    alive: Arc<AtomicBool>,
    child: Mutex<Option<tokio::process::Child>>,
    languages: std::collections::BTreeMap<String, String>,
    /// When the server started (a new one needs time to index before it reports).
    pub started: std::time::Instant,
}

impl LspClient {
    /// Start the server and run the `initialize` handshake.
    pub async fn start(spec: &ServerSpec, root: &Path) -> anyhow::Result<Arc<Self>> {
        let mut cmd = tokio::process::Command::new(&spec.command);
        cmd.args(&spec.args)
            .envs(&spec.env)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn()?;
        // Keep the start of stderr: it explains failures (e.g. rustup's
        // "Unknown binary" when the component isn't installed).
        let stderr_text = Arc::new(Mutex::new(String::new()));
        if let Some(err) = child.stderr.take() {
            let buf = stderr_text.clone();
            tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let mut err = err;
                let mut chunk = vec![0u8; 4096];
                while let Ok(n) = err.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    let mut b = buf.lock().unwrap();
                    if b.len() < 8192 {
                        b.push_str(&String::from_utf8_lossy(&chunk[..n]));
                    }
                }
            });
        }
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (out, mut out_rx) = mpsc::unbounded_channel::<Value>();
        let alive = Arc::new(AtomicBool::new(true));
        // Writer.
        tokio::spawn(async move {
            let mut w = stdin;
            while let Some(m) = out_rx.recv().await {
                if write_message(&mut w, &m).await.is_err() {
                    break;
                }
            }
        });
        let client = Arc::new(Self {
            name: spec.name.clone(),
            out: out.clone(),
            pending: Arc::new(Mutex::new(HashMap::new())),
            next: AtomicI64::new(1),
            diags: Arc::new(Mutex::new(Diags::default())),
            published: Arc::new(Notify::new()),
            docs: Mutex::new(HashMap::new()),
            request_timeout: spec.request_timeout,
            alive: alive.clone(),
            child: Mutex::new(Some(child)),
            languages: spec.extensions.clone(),
            started: std::time::Instant::now(),
        });
        // Reader: responses, server requests, diagnostics.
        let (pending, diags, published, settings) = (
            client.pending.clone(),
            client.diags.clone(),
            client.published.clone(),
            spec.settings.clone(),
        );
        tokio::spawn(async move {
            let mut r = tokio::io::BufReader::new(stdout);
            while let Ok(Some(m)) = read_message(&mut r).await {
                let method = m.get("method").and_then(Value::as_str);
                match (method, m.get("id")) {
                    (None, Some(id)) => {
                        if let Some(id) = id.as_i64()
                            && let Some(tx) = pending.lock().unwrap().remove(&id)
                        {
                            let _ = tx.send(m);
                        }
                    }
                    (Some(method), Some(id)) => {
                        // The server asks us something; answer so it never waits.
                        let result = match method {
                            "workspace/configuration" => {
                                let items =
                                    m["params"]["items"].as_array().cloned().unwrap_or_default();
                                Value::Array(
                                    items
                                        .iter()
                                        .map(|it| match it.get("section").and_then(Value::as_str) {
                                            Some(sec) => {
                                                sec.split('.').fold(settings.clone(), |v, k| {
                                                    v.get(k).cloned().unwrap_or(Value::Null)
                                                })
                                            }
                                            None => settings.clone(),
                                        })
                                        .collect(),
                                )
                            }
                            _ => Value::Null,
                        };
                        let _ = out.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
                    }
                    (Some("textDocument/publishDiagnostics"), None) => {
                        let u = m["params"]["uri"].as_str().unwrap_or("").to_string();
                        let list = m["params"]["diagnostics"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default();
                        {
                            let mut d = diags.lock().unwrap();
                            let e = d.by_uri.entry(u).or_default();
                            e.0 += 1;
                            e.1 = list;
                        }
                        published.notify_waiters();
                    }
                    _ => {}
                }
            }
            alive.store(false, Ordering::SeqCst);
            published.notify_waiters();
            // Fail whatever is still waiting.
            pending.lock().unwrap().clear();
        });
        let root_uri = uri(root);
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": {"name": "pigeon", "version": env!("CARGO_PKG_VERSION")},
            "rootUri": root_uri,
            "rootPath": root.display().to_string(),
            "workspaceFolders": [{"uri": root_uri, "name": name}],
            "initializationOptions": spec.initialization_options,
            "capabilities": {
                "textDocument": {
                    "synchronization": {"didSave": true, "dynamicRegistration": false},
                    "publishDiagnostics": {"relatedInformation": false, "versionSupport": true},
                    "definition": {"linkSupport": true},
                    "implementation": {"linkSupport": true},
                    "references": {},
                    "hover": {"contentFormat": ["markdown", "plaintext"]},
                    "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                    "callHierarchy": {}
                },
                "workspace": {"symbol": {}, "configuration": true, "workspaceFolders": true},
                "window": {"workDoneProgress": true},
                "general": {"positionEncodings": ["utf-16"]}
            }
        });
        let init = tokio::time::timeout(
            spec.startup_timeout,
            client.request_raw("initialize", params),
        )
        .await;
        match init {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let err = stderr_text.lock().unwrap().trim().to_string();
                if crate::hub::looks_missing(&err) {
                    return Err(std::io::Error::new(std::io::ErrorKind::NotFound, err).into());
                }
                anyhow::bail!(
                    "{} didn't start: {e:#}{}",
                    spec.name,
                    if err.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", err.lines().next().unwrap_or(""))
                    }
                )
            }
            Err(_) => anyhow::bail!(
                "{} didn't answer within {} s",
                spec.name,
                spec.startup_timeout.as_secs()
            ),
        }
        client.notify("initialized", json!({}));
        if !spec.settings.is_null() {
            client.notify(
                "workspace/didChangeConfiguration",
                json!({"settings": spec.settings}),
            );
        }
        Ok(client)
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn notify(&self, method: &str, params: Value) {
        let _ = self
            .out
            .send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    async fn request_raw(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        self.out
            .send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .map_err(|_| anyhow::anyhow!("{} has stopped", self.name))?;
        let m = rx
            .await
            .map_err(|_| anyhow::anyhow!("{} has stopped", self.name))?;
        if let Some(e) = m.get("error") {
            anyhow::bail!(
                "{}: {}",
                self.name,
                e.get("message").and_then(Value::as_str).unwrap_or("error")
            );
        }
        Ok(m.get("result").cloned().unwrap_or(Value::Null))
    }

    /// A request with the configured timeout.
    pub async fn request(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        match tokio::time::timeout(self.request_timeout, self.request_raw(method, params)).await {
            Ok(r) => r,
            Err(_) => anyhow::bail!(
                "{} didn't answer {method} within {} s",
                self.name,
                self.request_timeout.as_secs()
            ),
        }
    }

    fn language(&self, path: &Path) -> String {
        let ext = path
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        self.languages
            .get(&ext)
            .cloned()
            .unwrap_or_else(|| ext.trim_start_matches('.').to_string())
    }

    /// Tell the server about the file's current text (open it the first time).
    pub fn sync(&self, path: &Path, text: &str, save: bool) {
        let u = uri(path);
        let mut docs = self.docs.lock().unwrap();
        match docs.get_mut(&u) {
            None => {
                docs.insert(u.clone(), 1);
                self.notify(
                    "textDocument/didOpen",
                    json!({"textDocument": {"uri": u, "languageId": self.language(path), "version": 1, "text": text}}),
                );
            }
            Some(v) => {
                *v += 1;
                self.notify(
                    "textDocument/didChange",
                    json!({"textDocument": {"uri": u, "version": *v}, "contentChanges": [{"text": text}]}),
                );
            }
        }
        drop(docs);
        if save {
            self.notify(
                "textDocument/didSave",
                json!({"textDocument": {"uri": u}, "text": text}),
            );
        }
    }

    /// Open the file from disk if the server hasn't seen it yet.
    pub fn ensure_open(&self, path: &Path) -> anyhow::Result<()> {
        if !self.docs.lock().unwrap().contains_key(&uri(path)) {
            let text = std::fs::read_to_string(path)?;
            self.sync(path, &text, false);
        }
        Ok(())
    }

    /// How many times diagnostics were published, per file.
    pub fn generations(&self) -> HashMap<String, u64> {
        self.diags
            .lock()
            .unwrap()
            .by_uri
            .iter()
            .map(|(k, v)| (k.clone(), v.0))
            .collect()
    }

    /// Wait until `path` gets new diagnostics (compared with `before`), then keep
    /// listening while the server keeps publishing (servers often send a quick
    /// empty list and the real results a moment later) until `quiet` passes
    /// without news, or `timeout` in total.
    pub async fn wait_for(&self, path: &Path, before: u64, timeout: Duration, quiet: Duration) {
        let u = uri(path);
        let deadline = tokio::time::Instant::now() + timeout;
        let current = |c: &Self| {
            c.diags
                .lock()
                .unwrap()
                .by_uri
                .get(&u)
                .map(|e| e.0)
                .unwrap_or(0)
        };
        // First publish for this file.
        loop {
            let notified = self.published.notified();
            if current(self) > before || !self.is_alive() {
                break;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return;
            }
        }
        // Then until it settles.
        loop {
            let seen = current(self);
            let notified = self.published.notified();
            let until = (tokio::time::Instant::now() + quiet).min(deadline);
            if tokio::time::timeout_at(until, notified).await.is_err() || !self.is_alive() {
                return;
            }
            if current(self) == seen {
                // News for another file; keep waiting for this one to settle.
                continue;
            }
        }
    }

    /// All current diagnostics, by file.
    pub fn all_diagnostics(&self) -> HashMap<String, Vec<Value>> {
        self.diags
            .lock()
            .unwrap()
            .by_uri
            .iter()
            .map(|(k, v)| (k.clone(), v.1.clone()))
            .collect()
    }

    pub async fn shutdown(&self) {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            self.request_raw("shutdown", Value::Null),
        )
        .await;
        self.notify("exit", Value::Null);
        let child = self.child.lock().unwrap().take();
        if let Some(mut c) = child {
            let _ = tokio::time::timeout(Duration::from_secs(1), c.wait()).await;
            let _ = c.start_kill();
        }
    }
}
