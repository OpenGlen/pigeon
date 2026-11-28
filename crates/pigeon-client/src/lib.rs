//! Talks to `pigeond`: requests, responses and the event stream.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use pigeon_protocol::{
    EventEnvelope, Request, Response, ServerMessage, Subscribe, encode, methods,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

type Waiters = Arc<Mutex<HashMap<u64, oneshot::Sender<Response>>>>;

pub struct Client {
    out: mpsc::UnboundedSender<String>,
    waiters: Waiters,
    next: AtomicU64,
    events: Mutex<Option<mpsc::UnboundedReceiver<EventEnvelope>>>,
    endpoint: PathBuf,
    reader: tokio::task::AbortHandle,
}

impl Drop for Client {
    fn drop(&mut self) {
        // The writer shuts the socket down once `out` is dropped; stop the reader too.
        self.reader.abort();
    }
}

impl Client {
    /// Connect to a running `pigeond`.
    pub async fn connect(endpoint: &Path) -> Result<Self> {
        #[cfg(unix)]
        let stream = tokio::net::UnixStream::connect(endpoint)
            .await
            .with_context(|| format!("pigeond is not running at {}", endpoint.display()))?;
        #[cfg(windows)]
        let stream = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(endpoint)
            .with_context(|| format!("pigeond is not running at {}", endpoint.display()))?;
        Ok(Self::from_stream(stream, endpoint))
    }

    /// Connect, starting `pigeond` first if it isn't running.
    pub async fn connect_or_start(endpoint: &Path) -> Result<Self> {
        if let Ok(c) = Self::connect(endpoint).await {
            return Ok(c);
        }
        start_daemon(endpoint)?;
        let mut last = None;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            match Self::connect(endpoint).await {
                Ok(c) => return Ok(c),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| anyhow!("pigeond did not start"))).context(
            "started pigeond, but could not connect to it (see its log in Pigeon's logs folder)",
        )
    }

    fn from_stream<S: AsyncRead + AsyncWrite + Send + 'static>(stream: S, endpoint: &Path) -> Self {
        let (r, mut w) = tokio::io::split(stream);
        let (out, mut out_rx) = mpsc::unbounded_channel::<String>();
        let waiters: Waiters = Arc::new(Mutex::new(HashMap::new()));
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(line) = out_rx.recv().await {
                if w.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                let _ = w.flush().await;
            }
            // Tell pigeond we're gone.
            let _ = w.shutdown().await;
        });
        let w2 = waiters.clone();
        let reader = tokio::spawn(async move {
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                match serde_json::from_str::<ServerMessage>(&line) {
                    Ok(ServerMessage::Response(resp)) => {
                        if let Some(tx) = w2.lock().unwrap().remove(&resp.id) {
                            let _ = tx.send(resp);
                        }
                    }
                    Ok(ServerMessage::Notification(n)) => {
                        let _ = ev_tx.send(n.params);
                    }
                    Err(e) => tracing::warn!("bad message from pigeond: {e}"),
                }
            }
            // Connection closed: fail everyone still waiting.
            w2.lock().unwrap().clear();
        });
        Self {
            out,
            waiters,
            next: AtomicU64::new(1),
            events: Mutex::new(Some(ev_rx)),
            endpoint: endpoint.to_path_buf(),
            reader: reader.abort_handle(),
        }
    }

    pub fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    /// Call a method and decode its result.
    pub async fn call<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: P,
    ) -> Result<R> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.waiters.lock().unwrap().insert(id, tx);
        let req = Request::new(id, method, serde_json::to_value(params)?);
        self.out
            .send(encode(&req))
            .map_err(|_| anyhow!("connection to pigeond closed"))?;
        let resp = rx
            .await
            .map_err(|_| anyhow!("connection to pigeond closed"))?;
        if let Some(e) = resp.error {
            bail!("{}", e.message);
        }
        Ok(serde_json::from_value(resp.result.unwrap_or(Value::Null))?)
    }

    /// Start receiving events. Can be called once per connection.
    pub async fn subscribe(
        &self,
        sub: Subscribe,
    ) -> Result<mpsc::UnboundedReceiver<EventEnvelope>> {
        let rx = self
            .events
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| anyhow!("already subscribed on this connection"))?;
        let _: Value = self.call(methods::EVENTS_SUBSCRIBE, sub).await?;
        Ok(rx)
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// How to start the daemon: `pigeond` next to this program or on PATH, else
/// `pigeon daemon run`.
fn daemon_command() -> Option<(PathBuf, Vec<&'static str>)> {
    let exe_ext = if cfg!(windows) { ".exe" } else { "" };
    let dir = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.to_path_buf()));
    let near = |n: &str| {
        dir.as_ref()
            .map(|d| d.join(format!("{n}{exe_ext}")))
            .filter(|p| p.is_file())
    };
    if let Some(p) = near("pigeond").or_else(|| which(&format!("pigeond{exe_ext}"))) {
        return Some((p, vec![]));
    }
    near("pigeon")
        .or_else(|| which(&format!("pigeon{exe_ext}")))
        .map(|p| (p, vec!["daemon", "run"]))
}

/// Start `pigeond` in the background, detached from this terminal.
pub fn start_daemon(endpoint: &Path) -> Result<()> {
    let (bin, args) = daemon_command().ok_or_else(|| anyhow!("could not find pigeond or pigeon to start the agent service; install them with cargo install"))?;
    let mut cmd = std::process::Command::new(&bin);
    cmd.args(&args)
        .arg("--socket")
        .arg(endpoint)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // New session: not killed when the terminal or the app that started it closes.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn()
        .with_context(|| format!("could not start {}", bin.display()))?;
    Ok(())
}
