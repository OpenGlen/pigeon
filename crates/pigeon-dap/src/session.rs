//! A debug session: one adapter, one or more connections (js-debug opens a
//! child connection per debuggee), breakpoints, and where the program stopped.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pigeon_lsp::framing::{read_message, write_message};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite};
use tokio::sync::{Notify, mpsc, oneshot};

/// How to start and reach a debug adapter.
#[derive(Clone, Debug)]
pub enum Adapter {
    /// DAP over the adapter's stdin/stdout.
    Stdio {
        command: String,
        args: Vec<String>,
        cwd: PathBuf,
    },
    /// DAP over TCP. `port_line`: a prefix of the stdout line that ends with the
    /// port (`host:port`), or `None` when the port was passed in `args` as `port`.
    Tcp {
        command: String,
        args: Vec<String>,
        cwd: PathBuf,
        port: Option<u16>,
        port_line: Option<String>,
    },
}

/// One DAP connection.
pub struct Conn {
    pub index: usize,
    out: mpsc::UnboundedSender<Value>,
    pending: Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>>,
    seq: AtomicI64,
    initialized: Arc<Notify>,
    initialized_seen: Arc<std::sync::atomic::AtomicBool>,
}

/// What the event loop learns from the adapter.
pub(crate) enum Incoming {
    Event(usize, Value),
    /// `startDebugging` from connection `usize`: open a child session.
    StartChild(Value),
    Closed(usize),
}

impl Conn {
    fn open<R, W>(
        index: usize,
        r: R,
        w: W,
        tx: mpsc::UnboundedSender<Incoming>,
        children: Arc<Mutex<Vec<tokio::process::Child>>>,
    ) -> Arc<Self>
    where
        R: AsyncBufRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out, mut out_rx) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            let mut w = w;
            while let Some(m) = out_rx.recv().await {
                if write_message(&mut w, &m).await.is_err() {
                    break;
                }
            }
        });
        let conn = Arc::new(Self {
            index,
            out: out.clone(),
            pending: Arc::new(Mutex::new(HashMap::new())),
            seq: AtomicI64::new(1),
            initialized: Arc::new(Notify::new()),
            initialized_seen: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        let (pending, init, seen) = (
            conn.pending.clone(),
            conn.initialized.clone(),
            conn.initialized_seen.clone(),
        );
        tokio::spawn(async move {
            let mut r = r;
            let mut my_seq = 1_000_000i64;
            while let Ok(Some(m)) = read_message(&mut r).await {
                match m["type"].as_str() {
                    Some("response") => {
                        if let Some(id) = m["request_seq"].as_i64()
                            && let Some(tx) = pending.lock().unwrap().remove(&id)
                        {
                            let _ = tx.send(m);
                        }
                    }
                    Some("event") => {
                        if m["event"] == "initialized" {
                            seen.store(true, Ordering::SeqCst);
                            init.notify_waiters();
                        }
                        let _ = tx.send(Incoming::Event(index, m));
                    }
                    Some("request") => {
                        my_seq += 1;
                        let cmd = m["command"].as_str().unwrap_or("").to_string();
                        let reply = |success: bool, body: Value, message: Option<&str>| {
                            let mut r = json!({"seq": my_seq, "type": "response", "request_seq": m["seq"], "command": cmd, "success": success, "body": body});
                            if let Some(msg) = message {
                                r["message"] = json!(msg);
                            }
                            r
                        };
                        match cmd.as_str() {
                            "startDebugging" => {
                                let _ = out.send(reply(true, Value::Null, None));
                                let _ = tx.send(Incoming::StartChild(m["arguments"].clone()));
                            }
                            "runInTerminal" => {
                                // Start the program ourselves (no terminal needed).
                                let a = &m["arguments"];
                                let argv: Vec<String> = a["args"]
                                    .as_array()
                                    .map(|x| {
                                        x.iter()
                                            .filter_map(|v| v.as_str().map(String::from))
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                let mut c = tokio::process::Command::new(
                                    argv.first().cloned().unwrap_or_default(),
                                );
                                c.args(argv.iter().skip(1))
                                    .kill_on_drop(true)
                                    .stdin(Stdio::null());
                                if let Some(cwd) = a["cwd"].as_str() {
                                    c.current_dir(cwd);
                                }
                                if let Some(env) = a["env"].as_object() {
                                    for (k, v) in env {
                                        match v.as_str() {
                                            Some(s) => {
                                                c.env(k, s);
                                            }
                                            None => {
                                                c.env_remove(k);
                                            }
                                        }
                                    }
                                }
                                match c.spawn() {
                                    Ok(child) => {
                                        let pid = child.id();
                                        children.lock().unwrap().push(child);
                                        let _ =
                                            out.send(reply(true, json!({"processId": pid}), None));
                                    }
                                    Err(e) => {
                                        let _ = out.send(reply(
                                            false,
                                            Value::Null,
                                            Some(&e.to_string()),
                                        ));
                                    }
                                }
                            }
                            _ => {
                                let _ = out.send(reply(
                                    false,
                                    Value::Null,
                                    Some("not supported by Pigeon"),
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }
            pending.lock().unwrap().clear();
            init.notify_waiters();
            let _ = tx.send(Incoming::Closed(index));
        });
        conn
    }

    /// Send a request; the receiver gets the whole response.
    pub fn send(&self, command: &str, arguments: Value) -> oneshot::Receiver<Value> {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(seq, tx);
        let _ = self.out.send(
            json!({"seq": seq, "type": "request", "command": command, "arguments": arguments}),
        );
        rx
    }

    /// Send a request and wait for a successful response's body.
    pub async fn request(
        &self,
        command: &str,
        arguments: Value,
        timeout: Duration,
    ) -> anyhow::Result<Value> {
        let rx = self.send(command, arguments);
        let m = tokio::time::timeout(timeout, rx)
            .await
            .map_err(|_| anyhow::anyhow!("the debugger didn't answer `{command}` in time"))?
            .map_err(|_| anyhow::anyhow!("the debug adapter closed the connection"))?;
        if m["success"] == false {
            anyhow::bail!("{}", error_text(&m));
        }
        Ok(m.get("body").cloned().unwrap_or(Value::Null))
    }

    async fn wait_initialized(&self, timeout: Duration) -> bool {
        let n = self.initialized.notified();
        if self.initialized_seen.load(Ordering::SeqCst) {
            return true;
        }
        tokio::time::timeout(timeout, n).await.is_ok()
            && self.initialized_seen.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Debug)]
pub struct Breakpoint {
    pub line: u32,
    pub condition: Option<String>,
}

/// Where things are after a command.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Stopped {
        reason: String,
    },
    Exited {
        code: Option<i64>,
    },
    /// Still running after the wait (e.g. waiting for input or a long loop).
    Running,
}

struct State {
    /// (connection, thread) of the last stop.
    stopped: Option<(usize, i64)>,
    finished: Option<Option<i64>>,
    output: String,
}

pub struct Session {
    pub language: String,
    adapter: Mutex<Option<tokio::process::Child>>,
    tcp: Option<SocketAddr>,
    conns: Mutex<Vec<Arc<Conn>>>,
    incoming: tokio::sync::Mutex<mpsc::UnboundedReceiver<Incoming>>,
    tx: mpsc::UnboundedSender<Incoming>,
    breakpoints: Mutex<BTreeMap<PathBuf, Vec<Breakpoint>>>,
    state: Mutex<State>,
    children: Arc<Mutex<Vec<tokio::process::Child>>>,
    adapter_id: String,
    pub timeout: Duration,
}

/// The message of a failed response: the detailed `body.error.format` when
/// there is one (with `{name}` placeholders filled in), else `message`.
fn error_text(m: &Value) -> String {
    let short = m["message"].as_str().unwrap_or("request failed");
    let Some(fmt) = m["body"]["error"]["format"].as_str() else {
        return short.to_string();
    };
    let mut s = fmt.to_string();
    if let Some(vars) = m["body"]["error"]["variables"].as_object() {
        for (k, v) in vars {
            s = s.replace(&format!("{{{k}}}"), v.as_str().unwrap_or(""));
        }
    }
    if s.contains(short) || short == "request failed" {
        s
    } else {
        format!("{short}: {s}")
    }
}

/// Run the adapter in a session of its own, without our terminal: debuggees
/// it starts must not take over the terminal (and the keyboard) from the TUI.
fn detach(c: &mut tokio::process::Command) {
    #[cfg(unix)]
    // SAFETY: setsid is async-signal-safe and touches no memory.
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    #[cfg(not(unix))]
    let _ = c;
}

/// Kill the adapter and everything it started (its session's process group).
fn kill_tree(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: plain syscall on a pid we own.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    let _ = child.start_kill();
}

/// A free TCP port on 127.0.0.1.
pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(0)
}

impl Session {
    /// Start the adapter and connect. Doesn't launch the program yet.
    pub async fn connect(
        adapter: &Adapter,
        language: &str,
        adapter_id: &str,
    ) -> anyhow::Result<Arc<Self>> {
        let (tx, rx) = mpsc::unbounded_channel();
        let children = Arc::new(Mutex::new(Vec::new()));
        let (child, conn, tcp) = match adapter {
            Adapter::Stdio { command, args, cwd } => {
                let mut c = tokio::process::Command::new(command);
                c.args(args)
                    .current_dir(cwd)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                detach(&mut c);
                let mut child = c
                    .spawn()
                    .map_err(|e| anyhow::anyhow!("starting {command}: {e}"))?;
                let r = tokio::io::BufReader::new(child.stdout.take().unwrap());
                let w = child.stdin.take().unwrap();
                (
                    child,
                    Conn::open(0, r, w, tx.clone(), children.clone()),
                    None,
                )
            }
            Adapter::Tcp {
                command,
                args,
                cwd,
                port,
                port_line,
            } => {
                let mut c = tokio::process::Command::new(command);
                c.args(args)
                    .current_dir(cwd)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                detach(&mut c);
                let mut child = c
                    .spawn()
                    .map_err(|e| anyhow::anyhow!("starting {command}: {e}"))?;
                // Find the port: given, or printed on stdout/stderr.
                let addr: SocketAddr = match (port, port_line) {
                    (Some(p), _) => {
                        // Wait for the server to listen.
                        let mut lines =
                            tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
                        let _ =
                            tokio::time::timeout(Duration::from_secs(15), lines.next_line()).await;
                        tokio::spawn(
                            async move { while let Ok(Some(_)) = lines.next_line().await {} },
                        );
                        format!("127.0.0.1:{p}").parse()?
                    }
                    (None, Some(prefix)) => {
                        let prefix = prefix.clone();
                        let mut out =
                            tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
                        let mut err =
                            tokio::io::BufReader::new(child.stderr.take().unwrap()).lines();
                        let find = async {
                            loop {
                                let line = tokio::select! {
                                    l = out.next_line() => l,
                                    l = err.next_line() => l,
                                };
                                match line {
                                    Ok(Some(l)) if l.contains(&prefix) => {
                                        let tail = l
                                            .rsplit(char::is_whitespace)
                                            .next()
                                            .unwrap_or("")
                                            .trim();
                                        return tail.parse::<SocketAddr>().ok().or_else(|| {
                                            let port =
                                                tail.rsplit(':').next()?.parse::<u16>().ok()?;
                                            Some(SocketAddr::from(([127, 0, 0, 1], port)))
                                        });
                                    }
                                    Ok(Some(_)) => continue,
                                    _ => return None,
                                }
                            }
                        };
                        let a = tokio::time::timeout(Duration::from_secs(30), find)
                            .await
                            .ok()
                            .flatten()
                            .ok_or_else(|| {
                                anyhow::anyhow!("{command} didn't say where it listens")
                            })?;
                        tokio::spawn(
                            async move { while let Ok(Some(_)) = out.next_line().await {} },
                        );
                        a
                    }
                    (None, None) => anyhow::bail!("no port for the debug adapter"),
                };
                let mut sock = None;
                for _ in 0..50 {
                    if let Ok(s) = tokio::net::TcpStream::connect(addr).await {
                        sock = Some(s);
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                let sock = sock.ok_or_else(|| {
                    anyhow::anyhow!("can't connect to the debug adapter at {addr}")
                })?;
                let (r, w) = sock.into_split();
                (
                    child,
                    Conn::open(
                        0,
                        tokio::io::BufReader::new(r),
                        w,
                        tx.clone(),
                        children.clone(),
                    ),
                    Some(addr),
                )
            }
        };
        Ok(Arc::new(Self {
            language: language.into(),
            adapter: Mutex::new(Some(child)),
            tcp,
            conns: Mutex::new(vec![conn]),
            incoming: tokio::sync::Mutex::new(rx),
            tx,
            breakpoints: Mutex::new(BTreeMap::new()),
            state: Mutex::new(State {
                stopped: None,
                finished: None,
                output: String::new(),
            }),
            children,
            adapter_id: adapter_id.into(),
            timeout: Duration::from_secs(30),
        }))
    }

    fn conn(&self, i: usize) -> Option<Arc<Conn>> {
        self.conns.lock().unwrap().get(i).cloned()
    }

    /// initialize → launch/attach → (initialized) → breakpoints → configurationDone.
    async fn configure(&self, conn: &Arc<Conn>, request: &str, args: Value) -> anyhow::Result<()> {
        conn.request(
            "initialize",
            json!({"clientID": "pigeon", "clientName": "Pigeon", "adapterID": self.adapter_id, "linesStartAt1": true, "columnsStartAt1": true,
                   "pathFormat": "path", "supportsRunInTerminalRequest": true, "supportsStartDebuggingRequest": true, "supportsVariableType": true}),
            self.timeout,
        )
        .await?;
        // Some adapters answer `launch` only after configurationDone: don't wait for it here.
        let launch = conn.send(request, args);
        if !conn.wait_initialized(self.timeout).await {
            // The launch may have failed before `initialized`; report its error.
            if let Ok(Ok(m)) = tokio::time::timeout(Duration::from_millis(500), launch).await
                && m["success"] == false
            {
                anyhow::bail!("{}", error_text(&m));
            }
            anyhow::bail!("the debugger didn't get ready");
        }
        let bps = self.breakpoints.lock().unwrap().clone();
        for (file, list) in &bps {
            Self::send_breakpoints(conn, file, list, self.timeout).await?;
        }
        let _ = conn
            .request(
                "setExceptionBreakpoints",
                json!({"filters": []}),
                self.timeout,
            )
            .await;
        conn.request("configurationDone", json!({}), self.timeout)
            .await?;
        // Errors in the launch itself (e.g. no such program) come back here.
        tokio::spawn(async move {
            let _ = launch.await;
        });
        Ok(())
    }

    async fn send_breakpoints(
        conn: &Conn,
        file: &Path,
        list: &[Breakpoint],
        timeout: Duration,
    ) -> anyhow::Result<()> {
        let bps: Vec<Value> = list
            .iter()
            .map(|b| match &b.condition {
                Some(c) => json!({"line": b.line, "condition": c}),
                None => json!({"line": b.line}),
            })
            .collect();
        conn.request(
            "setBreakpoints",
            json!({"source": {"path": file.display().to_string()}, "breakpoints": bps}),
            timeout,
        )
        .await?;
        Ok(())
    }

    /// Launch the program and wait until it stops, exits, or the wait ends.
    pub async fn launch(self: &Arc<Self>, args: Value, wait: Duration) -> anyhow::Result<Outcome> {
        let conn = self.conn(0).unwrap();
        self.configure(&conn, "launch", args).await?;
        Ok(self.wait(wait).await)
    }

    /// Record breakpoints to send during the launch handshake.
    pub fn preset_breakpoints(&self, file: &Path, list: Vec<Breakpoint>) {
        self.breakpoints
            .lock()
            .unwrap()
            .insert(file.to_path_buf(), list);
    }

    pub async fn set_breakpoints(&self, file: &Path, list: Vec<Breakpoint>) -> anyhow::Result<()> {
        self.breakpoints
            .lock()
            .unwrap()
            .insert(file.to_path_buf(), list.clone());
        let conns: Vec<_> = self.conns.lock().unwrap().clone();
        for c in conns {
            Self::send_breakpoints(&c, file, &list, self.timeout).await?;
        }
        Ok(())
    }

    /// Process adapter messages until the program stops or ends (or `wait` passes).
    pub async fn wait(self: &Arc<Self>, wait: Duration) -> Outcome {
        let deadline = tokio::time::Instant::now() + wait;
        let mut rx = self.incoming.lock().await;
        loop {
            let msg = match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(m)) => m,
                Ok(None) | Err(_) => return Outcome::Running,
            };
            match msg {
                Incoming::Event(i, e) => match e["event"].as_str().unwrap_or("") {
                    "stopped" => {
                        let thread = e["body"]["threadId"].as_i64().unwrap_or(1);
                        self.state.lock().unwrap().stopped = Some((i, thread));
                        return Outcome::Stopped {
                            reason: e["body"]["reason"]
                                .as_str()
                                .unwrap_or("stopped")
                                .to_string(),
                        };
                    }
                    "output" => {
                        let cat = e["body"]["category"].as_str().unwrap_or("console");
                        let text = e["body"]["output"].as_str().unwrap_or("");
                        // js-debug's own notice, not the program's.
                        if cat != "telemetry"
                            && !text.starts_with("Waiting for the debugger to disconnect")
                        {
                            let mut s = self.state.lock().unwrap();
                            if s.output.len() < 200_000 {
                                s.output.push_str(text);
                            }
                        }
                    }
                    "exited" => {
                        self.state.lock().unwrap().finished = Some(e["body"]["exitCode"].as_i64());
                    }
                    "terminated"
                        // js-debug: a child ending isn't the end while the parent lives.
                        if (i == 0
                            || self.conns.lock().unwrap().len() <= 1
                            || !self.any_child_alive(i))
                        => {
                            let code = self.state.lock().unwrap().finished.unwrap_or(None);
                            self.state.lock().unwrap().finished = Some(code);
                            self.state.lock().unwrap().stopped = None;
                            return Outcome::Exited { code };
                        }
                    _ => {}
                },
                Incoming::StartChild(args) => {
                    if let Err(e) = self.open_child(args).await {
                        tracing::warn!("debug child session: {e:#}");
                    }
                }
                Incoming::Closed(i) => {
                    if i == 0 {
                        let code = self.state.lock().unwrap().finished.unwrap_or(None);
                        return Outcome::Exited { code };
                    }
                }
            }
        }
    }

    fn any_child_alive(&self, ending: usize) -> bool {
        self.conns
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.index != 0 && c.index != ending)
    }

    /// js-debug: a new connection for the target in `startDebugging`.
    async fn open_child(self: &Arc<Self>, args: Value) -> anyhow::Result<()> {
        let addr = self
            .tcp
            .ok_or_else(|| anyhow::anyhow!("child sessions need a TCP adapter"))?;
        let sock = tokio::net::TcpStream::connect(addr).await?;
        let (r, w) = sock.into_split();
        let index = self.conns.lock().unwrap().len();
        let conn = Conn::open(
            index,
            tokio::io::BufReader::new(r),
            w,
            self.tx.clone(),
            self.children.clone(),
        );
        self.conns.lock().unwrap().push(conn.clone());
        let request = args["request"].as_str().unwrap_or("launch").to_string();
        let me = self.clone();
        // Configure in the background: its `initialized` arrives through the
        // event loop we are running in.
        tokio::spawn(async move {
            if let Err(e) = me
                .configure(&conn, &request, args["configuration"].clone())
                .await
            {
                tracing::warn!("debug child session: {e:#}");
            }
        });
        Ok(())
    }

    fn active(&self) -> anyhow::Result<(Arc<Conn>, i64)> {
        let st = self.state.lock().unwrap();
        if st.finished.is_some() && st.stopped.is_none() {
            anyhow::bail!("the program has finished");
        }
        let (i, t) = st.stopped.ok_or_else(|| {
            anyhow::anyhow!(
                "the program is running, not stopped (use pause, or wait for a breakpoint)"
            )
        })?;
        drop(st);
        Ok((
            self.conn(i)
                .ok_or_else(|| anyhow::anyhow!("lost the debug connection"))?,
            t,
        ))
    }

    /// continue / next / stepIn / stepOut, then wait for the next stop.
    pub async fn resume(
        self: &Arc<Self>,
        command: &str,
        wait: Duration,
    ) -> anyhow::Result<Outcome> {
        let (conn, thread) = self.active()?;
        self.state.lock().unwrap().stopped = None;
        conn.request(command, json!({"threadId": thread}), self.timeout)
            .await?;
        Ok(self.wait(wait).await)
    }

    pub async fn pause(self: &Arc<Self>, wait: Duration) -> anyhow::Result<Outcome> {
        let conn = {
            let conns = self.conns.lock().unwrap();
            conns
                .last()
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("no debug connection"))?
        };
        let threads = conn.request("threads", json!({}), self.timeout).await?;
        let t = threads["threads"][0]["id"].as_i64().unwrap_or(1);
        conn.request("pause", json!({"threadId": t}), self.timeout)
            .await?;
        Ok(self.wait(wait).await)
    }

    /// The stack of the stopped thread: (frame id, function, file, line).
    pub async fn stack(&self) -> anyhow::Result<Vec<(i64, String, String, i64)>> {
        let (conn, thread) = self.active()?;
        let st = conn
            .request(
                "stackTrace",
                json!({"threadId": thread, "startFrame": 0, "levels": 30}),
                self.timeout,
            )
            .await?;
        Ok(st["stackFrames"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| {
                (
                    f["id"].as_i64().unwrap_or(0),
                    f["name"].as_str().unwrap_or("?").to_string(),
                    f["source"]["path"]
                        .as_str()
                        .or_else(|| f["source"]["name"].as_str())
                        .unwrap_or("")
                        .to_string(),
                    f["line"].as_i64().unwrap_or(0),
                )
            })
            .collect())
    }

    /// Variables of frame `frame` (index in the stack): (scope, name, value, type), expanding `depth` levels.
    pub async fn variables(
        &self,
        frame: usize,
        depth: usize,
    ) -> anyhow::Result<Vec<(String, String, String, String)>> {
        let (conn, _) = self.active()?;
        let stack = self.stack().await?;
        let fid = stack
            .get(frame)
            .map(|f| f.0)
            .ok_or_else(|| anyhow::anyhow!("no frame {frame}"))?;
        let scopes = conn
            .request("scopes", json!({"frameId": fid}), self.timeout)
            .await?;
        let mut out = Vec::new();
        for s in scopes["scopes"].as_array().into_iter().flatten() {
            if s["expensive"] == true {
                continue;
            }
            let name = s["name"].as_str().unwrap_or("").to_string();
            let r = s["variablesReference"].as_i64().unwrap_or(0);
            self.collect(&conn, &name, "", r, depth, &mut out).await;
            if out.len() > 200 {
                break;
            }
        }
        Ok(out)
    }

    fn collect<'a>(
        &'a self,
        conn: &'a Conn,
        scope: &'a str,
        prefix: &'a str,
        reference: i64,
        depth: usize,
        out: &'a mut Vec<(String, String, String, String)>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            if reference == 0 {
                return;
            }
            let Ok(v) = conn
                .request(
                    "variables",
                    json!({"variablesReference": reference}),
                    self.timeout,
                )
                .await
            else {
                return;
            };
            for var in v["variables"].as_array().into_iter().flatten().take(100) {
                let name = format!("{prefix}{}", var["name"].as_str().unwrap_or(""));
                if name.starts_with("special variables")
                    || name.starts_with("function variables")
                    || name.starts_with("__")
                {
                    continue;
                }
                out.push((
                    scope.to_string(),
                    name.clone(),
                    var["value"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(300)
                        .collect(),
                    var["type"].as_str().unwrap_or("").to_string(),
                ));
                let child = var["variablesReference"].as_i64().unwrap_or(0);
                if depth > 0 && child != 0 {
                    self.collect(conn, scope, &format!("{name}."), child, depth - 1, out)
                        .await;
                }
            }
        })
    }

    pub async fn evaluate(&self, expression: &str, frame: usize) -> anyhow::Result<String> {
        let (conn, _) = self.active()?;
        let stack = self.stack().await?;
        let fid = stack.get(frame).map(|f| f.0);
        // LLDB's REPL runs debugger commands (`s` = step); `watch` evaluates.
        let context = if matches!(self.language.as_str(), "rust" | "c" | "cpp") {
            "watch"
        } else {
            "repl"
        };
        let mut args = json!({"expression": expression, "context": context});
        if let Some(f) = fid {
            args["frameId"] = json!(f);
        }
        let r = conn.request("evaluate", args, self.timeout).await?;
        Ok(r["result"].as_str().unwrap_or("").to_string())
    }

    /// Output the program wrote since the last call.
    pub fn take_output(&self) -> String {
        std::mem::take(&mut self.state.lock().unwrap().output)
    }

    pub fn is_finished(&self) -> bool {
        self.state.lock().unwrap().finished.is_some()
            && self.state.lock().unwrap().stopped.is_none()
    }

    /// End the session: disconnect (terminating the program) and stop the adapter.
    pub async fn stop(&self) {
        let conns: Vec<_> = self.conns.lock().unwrap().clone();
        for c in conns.iter().rev() {
            let _ = c
                .request(
                    "disconnect",
                    json!({"terminateDebuggee": true}),
                    Duration::from_secs(2),
                )
                .await;
        }
        let adapter = self.adapter.lock().unwrap().take();
        if let Some(mut a) = adapter {
            // Give it a moment to end the debuggee itself, then end the whole group.
            tokio::time::sleep(Duration::from_millis(200)).await;
            kill_tree(&mut a);
        }
        for mut c in std::mem::take(&mut *self.children.lock().unwrap()) {
            let _ = c.start_kill();
        }
    }
}
