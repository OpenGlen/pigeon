//! Tickets worked on by sessions. A scripted provider waits at gates, so order
//! is checked without guessing at times.
#![cfg(unix)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pigeon_client::Client;
use pigeon_core::testing::MockProvider;
use pigeon_core::{Event, EventStream, Provider, ProviderRequest, StopReason};
use pigeon_daemon::{Daemon, Options, server};
use pigeon_protocol::tickets::{Lane, Ticket, TicketKind, TicketStatus};
use pigeon_protocol::{AgentInfo, AgentStatus, ApprovalInfo, methods};
use serde_json::{Value, json};
use tokio::sync::Notify;

/// What a ticket's session does, by the ticket's title.
#[derive(Clone, Copy, PartialEq)]
enum Act {
    /// Reports every sub-step, then ends.
    Work,
    /// Ends without reporting.
    Forget,
    /// Writes its report in the answer instead of calling the tool.
    Writes,
    /// Reports only when it can do nothing else.
    Stubborn,
    /// Reports only when reminded.
    Forgetful,
    /// Its answer is cut off.
    CutOff,
    Crash,
    Error,
    /// Reports a blocker.
    Blocked,
    /// Writes to a file (path) before ending.
    Write(&'static str),
    /// Runs a command that writes when it starts and ends to `log`.
    Command,
    /// Leaves a command running.
    Background,
    /// Reports on a sub-step that isn't its own.
    Meddle,
}

#[derive(Default)]
struct Script {
    acts: Mutex<HashMap<String, Act>>,
    /// Titles that wait until they're let go.
    gated: Mutex<HashSet<String>>,
    gate: Notify,
    /// Titles in the order their sessions asked the model for the first time.
    started: Mutex<Vec<String>>,
    /// Requests seen per title.
    seen: Mutex<HashMap<String, Vec<ProviderRequest>>>,
}

impl Script {
    fn act(&self, title: &str, a: Act) {
        self.acts.lock().unwrap().insert(title.into(), a);
    }
    fn hold(&self, title: &str) {
        self.gated.lock().unwrap().insert(title.into());
    }
    fn release(&self, title: &str) {
        self.gated.lock().unwrap().remove(title);
        self.gate.notify_waiters();
    }
    fn started(&self) -> Vec<String> {
        self.started.lock().unwrap().clone()
    }
}

struct Scripted(Arc<Script>, Mutex<usize>);

fn title_of(system: &str) -> String {
    system
        .split("# Your ticket: ")
        .nth(1)
        .and_then(|s| s.lines().next())
        .and_then(|l| l.split_once(' '))
        .map(|(_, t)| t.to_string())
        .unwrap_or_default()
}

fn sub_steps(system: &str) -> Vec<i64> {
    system
        .split("Its sub-steps, in order:\n")
        .nth(1)
        .unwrap_or("")
        .lines()
        .take_while(|l| l.starts_with("- #"))
        .filter_map(|l| l[3..].split(' ').next()?.parse().ok())
        .collect()
}

#[async_trait::async_trait]
impl Provider for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }
    async fn stream(&self, req: ProviderRequest) -> anyhow::Result<EventStream> {
        let title = title_of(&req.system);
        let subs = sub_steps(&req.system);
        let n = {
            let mut n = self.1.lock().unwrap();
            *n += 1;
            *n
        };
        if n == 1 {
            self.0.started.lock().unwrap().push(title.clone());
        }
        self.0
            .seen
            .lock()
            .unwrap()
            .entry(title.clone())
            .or_default()
            .push(req.clone());
        loop {
            let wait = self.0.gate.notified();
            tokio::pin!(wait);
            wait.as_mut().enable();
            if !self.0.gated.lock().unwrap().contains(&title) {
                break;
            }
            wait.await;
        }
        let act = self
            .0
            .acts
            .lock()
            .unwrap()
            .get(&title)
            .copied()
            .unwrap_or(Act::Work);
        let report = || {
            MockProvider::tool_call(
                "u1",
                "ticket_update",
                json!({"done": subs, "note": format!("{title} is finished")}),
            )
        };
        // After a tool result it ends; after a user message it acts.
        let acting = req.messages.last().is_some_and(|m| {
            m.content
                .iter()
                .any(|b| matches!(b, pigeon_core::Block::Text { .. }))
        });
        let events = match (act, acting) {
            (Act::Stubborn, true) if req.tools.len() == 1 => report(),
            (Act::Writes, true) => {
                MockProvider::text(&format!("ticket_update: {}", json!({"done": subs})))
            }
            (Act::Work, true) => report(),
            (Act::Forgetful, true)
                if req
                    .messages
                    .last()
                    .is_some_and(|m| m.text().contains("without reporting")) =>
            {
                report()
            }
            (Act::Blocked, true) => MockProvider::tool_call(
                "u1",
                "ticket_update",
                json!({"done": subs, "blocked": "an API key"}),
            ),
            (Act::Meddle, true) => {
                MockProvider::tool_call("u1", "ticket_update", json!({"done": [1, 2, 3]}))
            }
            (Act::Write(p), true) => MockProvider::tool_calls(&[
                ("w1", "write_file", json!({"path": p, "content": title})),
                ("u1", "ticket_update", json!({"done": subs})),
            ]),
            (Act::Command, true) => MockProvider::tool_calls(&[
                (
                    "c1",
                    "shell",
                    json!({"command": "echo start >> log; sleep 0.15; echo end >> log"}),
                ),
                ("u1", "ticket_update", json!({"done": subs})),
            ]),
            (Act::Background, true) => MockProvider::tool_calls(&[
                (
                    "c1",
                    "shell",
                    json!({"command": "touch ran; sleep 5", "run_in_background": true}),
                ),
                ("u1", "ticket_update", json!({"done": subs})),
            ]),
            (Act::CutOff, _) => {
                let mut e = MockProvider::text("cut");
                if let Some(Event::Stop { reason }) = e.last_mut() {
                    *reason = StopReason::MaxTokens;
                }
                e
            }
            (Act::Crash, _) => panic!("crash on purpose"),
            (Act::Error, _) => anyhow::bail!("HTTP 500: broken on purpose"),
            _ => MockProvider::text("done"),
        };
        MockProvider::new(vec![events]).stream(req).await
    }
}

struct Env {
    dir: tempfile::TempDir,
    daemon: Daemon,
    c: Client,
    s: Arc<Script>,
    project: String,
}

fn options(dir: &std::path::Path, s: &Arc<Script>, sock: &str) -> Options {
    let s = s.clone();
    Options {
        dirs: pigeon_config::Dirs {
            config: dir.join("cfg"),
            data: dir.join("data"),
            state: dir.join("state"),
        },
        endpoint: dir.join(sock),
        idle: None,
        provider_factory: Some(Arc::new(move |_: &str| -> Arc<dyn Provider> {
            Arc::new(Scripted(s.clone(), Mutex::new(0)))
        })),
        memory_ledger: false,
    }
}

async fn connect(dir: &std::path::Path, sock: &str) -> Client {
    for _ in 0..200 {
        if let Ok(c) = Client::connect(&dir.join(sock)).await {
            return c;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("pigeond did not start");
}

async fn start() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(dir.path().join("cfg")).unwrap();
    std::fs::write(
        dir.path().join("cfg/config.toml"),
        "model = \"mock:m\"\n[mcp]\nimport_claude = false\n",
    )
    .unwrap();
    let s = Arc::new(Script::default());
    let daemon = Daemon::new(options(dir.path(), &s, "a.sock")).unwrap();
    tokio::spawn(server::serve(daemon.clone()));
    let c = connect(dir.path(), "a.sock").await;
    Env {
        project: project.canonicalize().unwrap().display().to_string(),
        dir,
        daemon,
        c,
        s,
    }
}

impl Env {
    async fn plan(&self, steps: Value) -> i64 {
        let d = pigeon_core::plan::PlanDraft::from_input(
            &json!({"title": "P", "plan": "the plan", "steps": steps}),
        )
        .unwrap()
        .following(None);
        let t: Ticket = self
            .c
            .call(
                methods::TICKETS_APPROVE,
                json!({"draft_id": d.id, "revision": d.revision, "draft": d, "project": self.project}),
            )
            .await
            .unwrap();
        t.id
    }
    async fn begin(&self, id: i64) -> anyhow::Result<Ticket> {
        self.c
            .call(
                methods::TICKETS_START,
                json!({"id": id, "mode": "accept-edits"}),
            )
            .await
    }
    async fn tree(&self, root: i64) -> Vec<Ticket> {
        self.c
            .call(methods::TICKETS_GET, json!({"id": root}))
            .await
            .unwrap()
    }
    async fn get(&self, root: i64, title: &str) -> Ticket {
        self.tree(root)
            .await
            .into_iter()
            .find(|t| t.title == title)
            .unwrap()
    }
    async fn until(&self, root: i64, title: &str, s: TicketStatus) -> Ticket {
        let mut last = None;
        for _ in 0..500 {
            let t = self.get(root, title).await;
            if t.status == s {
                return t;
            }
            last = Some(t);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{title} never became {s:?}: {last:?}");
    }
    /// Until these, and only these, have started.
    async fn until_started(&self, want: &[&str]) {
        for _ in 0..500 {
            if self.s.started().len() >= want.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Anything that shouldn't start has had its chance.
        tokio::time::sleep(Duration::from_millis(80)).await;
        let mut got = self.s.started();
        let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
        got.sort();
        want.sort();
        assert_eq!(got, want);
    }
    async fn end(self) {
        for t in self.s.gated.lock().unwrap().drain() {
            drop(t);
        }
        self.s.gate.notify_waiters();
        self.daemon.stop_all().await;
        self.daemon.0.shutdown.cancel();
    }
}

fn chain() -> Value {
    json!([
        {"key": "a", "title": "A", "files": ["a"], "substeps": ["a one", "a two"]},
        {"key": "b", "title": "B", "files": ["b"], "depends_on": ["a"]},
        {"key": "v", "title": "Verify"}
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_is_worked_through_in_order() {
    let e = start().await;
    let root = e.plan(chain()).await;
    // Approving alone starts nothing.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(e.s.started().is_empty());
    e.begin(root).await.unwrap();
    e.until(root, "P", TicketStatus::Done).await;
    assert_eq!(e.s.started(), ["A", "B", "Verify"]);
    let t = e.get(root, "A").await;
    assert_eq!(t.note, "A is finished");
    assert_eq!(t.runs.len(), 1);
    assert_eq!(t.runs[0].mode, "accept-edits");
    assert_eq!(t.runs[0].result.as_deref(), Some("done"));
    // B was told what A reported, in its instructions.
    let first = e.s.seen.lock().unwrap()["B"][0].clone();
    assert!(first.system.contains("A is finished"));
    assert!(first.tools.iter().any(|t| t.name == "ticket_update"));
    // Its session says which ticket it's for.
    let all: Vec<AgentInfo> = e.c.call(methods::AGENTS_LIST, json!({})).await.unwrap();
    let a = all.iter().find(|a| a.title.ends_with(" A")).unwrap();
    assert_eq!(a.ticket.as_ref().unwrap().root_title, "P");
    assert_eq!(a.mode, "accept-edits");
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_goes_wrong_needs_the_user_and_starts_nothing_after_it() {
    for (act, why) in [
        (Act::Forget, "sub-steps left"),
        (Act::CutOff, "cut off"),
        (Act::Crash, "crashed"),
        (Act::Error, "error"),
        (Act::Blocked, "an API key"),
        (Act::Meddle, "sub-steps left"),
    ] {
        let e = start().await;
        e.s.act("A", act);
        let root = e.plan(chain()).await;
        e.begin(root).await.unwrap();
        let t = e.until(root, "A", TicketStatus::NeedsYou).await;
        assert!(t.note.contains(why), "{} / {why}", t.note);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(e.s.started(), ["A"]);
        // Trying again in a new session works, and the plan goes on.
        e.s.act("A", Act::Work);
        for b in t.open_blockers() {
            assert!(e.begin(t.id).await.is_err(), "still blocked");
            let _: Value =
                e.c.call(
                    methods::TICKETS_RESOLVE,
                    json!({"blocker": b.id, "resolved": true}),
                )
                .await
                .unwrap();
        }
        e.begin(t.id).await.unwrap();
        e.until(root, "P", TicketStatus::Done).await;
        assert_eq!(e.get(root, "A").await.runs.len(), 2);
        e.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_and_continuing_in_the_same_session() {
    let e = start().await;
    e.s.hold("A");
    let root = e.plan(chain()).await;
    e.begin(root).await.unwrap();
    e.until(root, "A", TicketStatus::Running).await;
    e.until_started(&["A"]).await;
    // A running ticket can't be moved or started again.
    let a = e.get(root, "A").await;
    assert!(e.begin(a.id).await.is_err());
    assert!(
        e.c.call::<_, Ticket>(
            methods::TICKETS_UPDATE,
            json!({"id": a.id, "status": "done"})
        )
        .await
        .is_err()
    );
    let agent = a.runs[0].agent_id.clone().unwrap();
    let _: Value =
        e.c.call(methods::AGENTS_STOP, json!({"agent_id": agent}))
            .await
            .unwrap();
    let t = e.until(root, "A", TicketStatus::NeedsYou).await;
    assert!(t.note.contains("stopped"), "{}", t.note);
    e.s.release("A");
    let info: AgentInfo =
        e.c.call(methods::TICKETS_CONTINUE, json!({"id": t.id}))
            .await
            .unwrap();
    assert_eq!(info.id, agent, "the same session");
    e.until(root, "P", TicketStatus::Done).await;
    assert_eq!(e.get(root, "A").await.runs.len(), 2);
    assert!(
        e.c.call::<_, AgentInfo>(methods::TICKETS_CONTINUE, json!({"id": t.id}))
            .await
            .is_err()
    );
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn writing_to_its_session_continues_a_ticket() {
    let e = start().await;
    e.s.act("A", Act::Forget);
    let root = e.plan(chain()).await;
    e.begin(root).await.unwrap();
    let t = e.until(root, "A", TicketStatus::NeedsYou).await;
    e.s.act("A", Act::Work);
    let agent = t.runs[0].agent_id.clone().unwrap();
    // Back to ready by hand: then it's for a new session, not for this one.
    let _: Value =
        e.c.call(methods::TICKETS_PAUSE, json!({"id": root}))
            .await
            .unwrap();
    let _: Ticket =
        e.c.call(
            methods::TICKETS_UPDATE,
            json!({"id": t.id, "status": "open"}),
        )
        .await
        .unwrap();
    let _: Value =
        e.c.call(
            methods::AGENTS_SEND,
            json!({"agent_id": agent, "text": "hello"}),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let a = e.get(root, "A").await;
    assert_eq!((a.status, a.runs.len()), (TicketStatus::Open, 1));
    e.s.act("A", Act::Forget);
    e.begin(a.id).await.unwrap();
    let t = e.until(root, "A", TicketStatus::NeedsYou).await;
    e.begin(root).await.unwrap();
    e.s.act("A", Act::Work);
    let agent = t.runs[1].agent_id.clone().unwrap();
    let _: Value =
        e.c.call(
            methods::AGENTS_SEND,
            json!({"agent_id": agent, "text": "you forgot the report"}),
        )
        .await
        .unwrap();
    e.until(root, "P", TicketStatus::Done).await;
    // Writing to it once it's done doesn't open it again.
    let _: Value =
        e.c.call(
            methods::AGENTS_SEND,
            json!({"agent_id": agent, "text": "thanks"}),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let a = e.get(root, "A").await;
    assert_eq!((a.status, a.runs.len()), (TicketStatus::Done, 3));
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_a_session_at_work_frees_its_ticket() {
    let e = start().await;
    e.s.hold("A");
    let root = e.plan(chain()).await;
    e.begin(root).await.unwrap();
    e.until_started(&["A"]).await;
    let agent = e.get(root, "A").await.runs[0].agent_id.clone().unwrap();
    let _: Value =
        e.c.call(methods::AGENTS_ARCHIVE, json!({"agent_id": agent}))
            .await
            .unwrap();
    e.until(root, "A", TicketStatus::NeedsYou).await;
    e.s.release("A");
    // Continuing brings the archived session back, still in the ticket's mode.
    let t = e.get(root, "A").await;
    let info: AgentInfo =
        e.c.call(methods::TICKETS_CONTINUE, json!({"id": t.id}))
            .await
            .unwrap();
    assert_eq!(info.mode, "accept-edits");
    e.until(root, "P", TicketStatus::Done).await;
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pausing_starts_nothing_new() {
    let e = start().await;
    e.s.hold("A");
    let root = e.plan(chain()).await;
    e.begin(root).await.unwrap();
    e.until_started(&["A"]).await;
    let _: Value =
        e.c.call(methods::TICKETS_PAUSE, json!({"id": root}))
            .await
            .unwrap();
    e.s.release("A");
    e.until(root, "A", TicketStatus::Done).await;
    e.until_started(&["A"]).await;
    assert_eq!(e.get(root, "B").await.lane, Lane::Ready);
    e.begin(root).await.unwrap();
    e.until(root, "P", TicketStatus::Done).await;
    // With `stop`, what's at work stops too.
    let root = e.plan(chain()).await;
    e.s.hold("A");
    e.begin(root).await.unwrap();
    e.until(root, "A", TicketStatus::Running).await;
    let _: Value =
        e.c.call(methods::TICKETS_PAUSE, json!({"id": root, "stop": true}))
            .await
            .unwrap();
    e.until(root, "A", TicketStatus::NeedsYou).await;
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_requests() {
    let e = start().await;
    let root = e.plan(chain()).await;
    for mode in ["bypass", "plan", "nonsense"] {
        for id in [root, e.get(root, "A").await.id] {
            let r =
                e.c.call::<_, Ticket>(methods::TICKETS_START, json!({"id": id, "mode": mode}))
                    .await;
            assert!(r.is_err(), "{mode}");
        }
    }
    let sub = e.get(root, "a one").await;
    assert_eq!(sub.kind, TicketKind::Substep);
    assert!(e.begin(sub.id).await.is_err());
    assert!(
        e.begin(e.get(root, "B").await.id).await.is_err(),
        "its dependency isn't done"
    );
    assert!(e.begin(9999).await.is_err());
    assert!(e.s.started().is_empty());
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_leaves_tickets_to_the_user_and_a_second_service_changes_nothing() {
    let e = start().await;
    e.s.hold("A");
    let root = e.plan(chain()).await;
    e.begin(root).await.unwrap();
    e.until(root, "A", TicketStatus::Running).await;
    // Another service on the same data that can't get the socket.
    let second = Daemon::new(options(e.dir.path(), &e.s, "a.sock")).unwrap();
    assert!(server::serve(second).await.is_err());
    assert_eq!(e.get(root, "A").await.status, TicketStatus::Running);
    assert!(!e.daemon.is_idle(), "a ticket is being worked on");
    // The service dies without cleaning up (as if killed), another takes over.
    let third = Daemon::new(options(e.dir.path(), &e.s, "b.sock")).unwrap();
    tokio::spawn(server::serve(third.clone()));
    let c = connect(e.dir.path(), "b.sock").await;
    let mut t: Vec<Ticket> = vec![];
    for _ in 0..200 {
        t = c
            .call(methods::TICKETS_GET, json!({"id": root}))
            .await
            .unwrap();
        if t[1].status == TicketStatus::NeedsYou {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(t[1].status, TicketStatus::NeedsYou);
    assert!(t[1].note.contains("closed"), "{}", t[1].note);
    assert_eq!(e.s.started(), ["A"], "nothing is run again by itself");
    // The old run's end doesn't count any more.
    e.s.release("A");
    tokio::time::sleep(Duration::from_millis(150)).await;
    let t: Vec<Ticket> = c
        .call(methods::TICKETS_GET, json!({"id": root}))
        .await
        .unwrap();
    assert_eq!(t[1].status, TicketStatus::NeedsYou);
    third.0.shutdown.cancel();
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_asks_in_ask_first_mode() {
    let e = start().await;
    e.s.act("A", Act::Write("a"));
    let root = e
        .plan(json!([{"key": "a", "title": "A", "files": ["a"]}]))
        .await;
    let _: Ticket =
        e.c.call(
            methods::TICKETS_START,
            json!({"id": root, "mode": "default"}),
        )
        .await
        .unwrap();
    let mut waits = vec![];
    for _ in 0..300 {
        waits =
            e.c.call::<_, Vec<ApprovalInfo>>(methods::APPROVALS_LIST, json!({}))
                .await
                .unwrap();
        if !waits.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(waits.len(), 1);
    assert_eq!(
        e.daemon.agent_info(&waits[0].agent_id).unwrap().status,
        AgentStatus::Waiting
    );
    let _: Value =
        e.c.call(
            methods::APPROVALS_ANSWER,
            json!({"approval_id": waits[0].id, "answer": "allow_once"}),
        )
        .await
        .unwrap();
    e.until(root, "A", TicketStatus::Done).await;
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_forgets_to_report_is_reminded_once() {
    let e = start().await;
    e.s.act("A", Act::Forgetful);
    let root = e.plan(chain()).await;
    e.begin(root).await.unwrap();
    e.until(root, "P", TicketStatus::Done).await;
    assert_eq!(
        e.get(root, "A").await.runs.len(),
        1,
        "in the same session and run"
    );
    e.s.act("A", Act::Writes);
    let root = e.plan(chain()).await;
    e.begin(root).await.unwrap();
    e.until(root, "P", TicketStatus::Done).await;
    // Reminded in vain, it's left with nothing but the report.
    e.s.act("A", Act::Stubborn);
    let root = e.plan(chain()).await;
    e.begin(root).await.unwrap();
    e.until(root, "P", TicketStatus::Done).await;
    {
        let seen = e.s.seen.lock().unwrap();
        let last = seen["A"].iter().rev().take(2).collect::<Vec<_>>();
        assert!(
            last.iter()
                .all(|r| r.tools.len() == 1 && r.tools[0].name == "ticket_update")
        );
        // After that it has its tools again.
        assert!(seen["B"].last().unwrap().tools.len() > 5);
    }
    // One that goes on forgetting is reminded, then it's the user's turn.
    e.s.act("A", Act::Forget);
    let before = e.s.seen.lock().unwrap()["A"].len();
    let root = e.plan(chain()).await;
    e.begin(root).await.unwrap();
    e.until(root, "A", TicketStatus::NeedsYou).await;
    assert_eq!(e.s.seen.lock().unwrap()["A"].len() - before, 3);
    e.end().await;
}

fn wide() -> Value {
    json!([
        {"key": "a", "title": "A", "files": ["src/a"], "substeps": ["a one"]},
        {"key": "b", "title": "B", "files": ["src/b"]},
        {"key": "c", "title": "C", "files": ["src"]},
        {"key": "d", "title": "D", "files": ["docs"], "depends_on": ["a"]},
        {"key": "v", "title": "Verify"}
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn independent_steps_run_together_and_overlapping_ones_do_not() {
    let e = start().await;
    for t in ["A", "B", "C", "D"] {
        e.s.hold(t);
    }
    let root = e.plan(wide()).await;
    e.begin(root).await.unwrap();
    // C's folder holds A's and B's files; D waits for A.
    e.until_started(&["A", "B"]).await;
    e.s.release("A");
    e.until(root, "A", TicketStatus::Done).await;
    e.until_started(&["A", "B", "D"]).await;
    e.s.release("B");
    e.until(root, "B", TicketStatus::Done).await;
    e.until_started(&["A", "B", "D", "C"]).await;
    e.s.release("C");
    e.s.release("D");
    e.until(root, "P", TicketStatus::Done).await;
    assert_eq!(e.s.started().last().unwrap(), "Verify");
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn at_most_three_and_a_failure_stops_only_what_depends_on_it() {
    let e = start().await;
    let steps: Vec<Value> = (0..5)
        .map(|i| json!({"key": format!("s{i}"), "title": format!("S{i}"), "files": [format!("f{i}")], "substeps": ["x"]}))
        .chain([json!({"key": "after", "title": "After", "files": ["z"], "depends_on": ["s0"]})])
        .collect();
    for i in 0..5 {
        e.s.hold(&format!("S{i}"));
    }
    e.s.act("S0", Act::CutOff);
    let root = e.plan(json!(steps)).await;
    e.begin(root).await.unwrap();
    e.until_started(&["S0", "S1", "S2"]).await;
    e.s.release("S0");
    e.until(root, "S0", TicketStatus::NeedsYou).await;
    e.until_started(&["S0", "S1", "S2", "S3"]).await;
    for i in 1..5 {
        e.s.release(&format!("S{i}"));
        e.until(root, &format!("S{i}"), TicketStatus::Done).await;
    }
    e.until_started(&["S0", "S1", "S2", "S3", "S4"]).await;
    assert_eq!(e.get(root, "After").await.lane, Lane::Blocked);
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_that_must_run_alone_is_not_starved() {
    let e = start().await;
    for t in ["A", "Alone", "Late"] {
        e.s.hold(t);
    }
    let first = e
        .plan(json!([{"key": "a", "title": "A", "files": ["a"]}, {"key": "x", "title": "Alone"}]))
        .await;
    let second = e
        .plan(json!([{"key": "l", "title": "Late", "files": ["l"]}]))
        .await;
    e.begin(first).await.unwrap();
    e.until_started(&["A"]).await;
    // Late could run next to A, but Alone is older and waits for the folder.
    e.begin(second).await.unwrap();
    e.until_started(&["A"]).await;
    e.s.release("A");
    e.until_started(&["A", "Alone"]).await;
    e.s.release("Alone");
    e.s.release("Late");
    e.until(first, "P", TicketStatus::Done).await;
    e.until(second, "P", TicketStatus::Done).await;
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_cannot_write_what_another_ticket_has() {
    let e = start().await;
    let file = |p: &str| std::path::Path::new(&e.project).join(p);
    e.s.hold("A");
    e.s.act("B", Act::Write("a"));
    let root = e
        .plan(json!([{"key": "a", "title": "A", "files": ["a"]}, {"key": "b", "title": "B", "files": ["b"]}]))
        .await;
    e.begin(root).await.unwrap();
    e.until(root, "B", TicketStatus::Done).await;
    assert!(!file("a").exists(), "B wrote A's file");
    let seen = e.s.seen.lock().unwrap()["B"].last().unwrap().clone();
    let said: String = seen
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|b| match b {
            pigeon_core::Block::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        })
        .collect();
    assert!(said.contains("belongs to ticket #2"), "{said}");
    e.s.release("A");
    e.until(root, "P", TicketStatus::Done).await;
    // A file nobody has can be taken (so the check above can fail).
    e.s.act("B", Act::Write("free"));
    e.s.hold("A");
    let root = e
        .plan(json!([{"key": "a", "title": "A", "files": ["a"]}, {"key": "b", "title": "B", "files": ["b"]}]))
        .await;
    e.begin(root).await.unwrap();
    e.until(root, "B", TicketStatus::Done).await;
    assert!(file("free").exists());
    assert_eq!(e.get(root, "B").await.files, ["b", "free"]);
    e.s.release("A");
    e.until(root, "P", TicketStatus::Done).await;
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn commands_of_ticket_sessions_run_one_at_a_time() {
    let e = start().await;
    let log = std::path::Path::new(&e.project).join("log");
    std::fs::write(
        e.dir.path().join("cfg/config.toml"),
        "model = \"mock:m\"\n[mcp]\nimport_claude = false\n[permissions]\nallow = [\"shell\"]\n",
    )
    .unwrap();
    let steps: Vec<Value> = (0..3)
        .map(|i| json!({"key": format!("s{i}"), "title": format!("S{i}"), "files": [format!("f{i}")]}))
        .collect();
    for i in 0..3 {
        e.s.act(&format!("S{i}"), Act::Command);
        e.s.hold(&format!("S{i}"));
    }
    let root = e.plan(json!(steps)).await;
    e.begin(root).await.unwrap();
    e.until_started(&["S0", "S1", "S2"]).await;
    // All three ask for their command at the same moment.
    for i in 0..3 {
        e.s.gated.lock().unwrap().remove(&format!("S{i}"));
    }
    e.s.gate.notify_waiters();
    e.until(root, "P", TicketStatus::Done).await;
    let got = std::fs::read_to_string(&log).unwrap();
    assert_eq!(got, "start\nend\n".repeat(3), "they ran one after another");
    // And none can be left running.
    e.s.act("S0", Act::Background);
    let root = e
        .plan(json!([{"key": "s0", "title": "S0", "files": ["f0"]}]))
        .await;
    e.begin(root).await.unwrap();
    e.until(root, "P", TicketStatus::Done).await;
    assert!(!std::path::Path::new(&e.project).join("ran").exists());
    e.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_question_holds_up_no_other_session() {
    let e = start().await;
    e.s.act("A", Act::Command);
    e.s.act("B", Act::Command);
    let root = e
        .plan(json!([{"key": "a", "title": "A", "files": ["a"]}, {"key": "b", "title": "B", "files": ["b"]}]))
        .await;
    e.begin(root).await.unwrap();
    // Both ask to run a command. Only B's is answered.
    let mut asks: Vec<ApprovalInfo> = vec![];
    for _ in 0..500 {
        asks = e.c.call(methods::APPROVALS_LIST, json!({})).await.unwrap();
        if asks.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(asks.len(), 2);
    let b = asks.iter().find(|a| a.agent_title.ends_with(" B")).unwrap();
    let _: Value =
        e.c.call(
            methods::APPROVALS_ANSWER,
            json!({"approval_id": b.id, "answer": "allow_once"}),
        )
        .await
        .unwrap();
    e.until(root, "B", TicketStatus::Done).await;
    assert_eq!(e.get(root, "A").await.status, TicketStatus::Running);
    e.end().await;
}
