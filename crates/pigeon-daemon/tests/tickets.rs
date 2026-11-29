//! Tickets through pigeond: a session's plan, approved over the socket.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use pigeon_client::Client;
use pigeon_core::Provider;
use pigeon_core::testing::MockProvider;
use pigeon_daemon::{Daemon, Options, server};
use pigeon_protocol::tickets::{Lane, Ticket, TicketKind, TicketStatus};
use pigeon_protocol::{AgentInfo, Subscribe, kinds, methods};
use serde_json::{Value, json};

fn plan(title: &str) -> Value {
    json!({"title": title, "plan": "the whole plan", "steps": [
        {"key": "a", "title": "A", "details": "do a", "files": ["a.txt"], "depends_on": [], "substeps": [{"title": "a1"}]},
        {"key": "b", "title": "B", "details": "do b", "files": ["b.txt"], "depends_on": ["a"], "substeps": [], "blockers": ["a key"]}
    ]})
}

async fn start(dir: &std::path::Path) -> (Daemon, Client, String) {
    let project = dir.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(dir.join("cfg")).unwrap();
    std::fs::write(
        dir.join("cfg/config.toml"),
        "[mcp]\nimport_claude = false\n",
    )
    .unwrap();
    let factory: pigeon_daemon::ProviderFactory = Arc::new(|_: &str| -> Arc<dyn Provider> {
        Arc::new(MockProvider::new(vec![
            MockProvider::tool_call("p1", "submit_plan", plan("First")),
            MockProvider::text("a plan"),
            MockProvider::tool_call("p2", "submit_plan", plan("Second")),
            MockProvider::text("a better plan"),
        ]))
    });
    let endpoint = dir.join("pigeond.sock");
    let daemon = Daemon::new(Options {
        dirs: pigeon_config::Dirs {
            config: dir.join("cfg"),
            data: dir.join("data"),
            state: dir.join("state"),
        },
        endpoint: endpoint.clone(),
        idle: None,
        provider_factory: Some(factory),
        memory_ledger: false,
    })
    .unwrap();
    tokio::spawn(server::serve(daemon.clone()));
    for _ in 0..100 {
        if let Ok(c) = Client::connect(&endpoint).await {
            return (daemon, c, project.display().to_string());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("pigeond did not start");
}

/// Poll until the session rests with a plan of this revision.
async fn planned(c: &Client, id: &str, revision: u32) -> AgentInfo {
    for _ in 0..200 {
        let all: Vec<AgentInfo> = c.call(methods::AGENTS_LIST, json!({})).await.unwrap();
        let a = all.into_iter().find(|a| a.id == id).unwrap();
        if a.plan.as_ref().is_some_and(|p| p.revision == revision) && !a.status.is_active() {
            return a;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no plan with revision {revision}");
}

async fn approve(c: &Client, agent: &str, draft: &str, rev: u32) -> anyhow::Result<Ticket> {
    // The session may need a moment to come to rest after its last event.
    let mut last = None;
    for _ in 0..50 {
        match c
            .call(
                methods::TICKETS_APPROVE,
                json!({"agent_id": agent, "draft_id": draft, "revision": rev}),
            )
            .await
        {
            Err(e) if format!("{e}").contains("working") || format!("{e}").contains("busy") => {
                last = Some(e);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            r => return r,
        }
    }
    Err(last.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_plan_becomes_tickets_when_approved() {
    let dir = tempfile::tempdir().unwrap();
    let (daemon, c, project) = start(dir.path()).await;
    let mut events = c.subscribe(Subscribe::default()).await.unwrap();
    let a: AgentInfo = c
        .call(
            methods::AGENTS_CREATE,
            json!({"project": project, "prompt": "plan it", "mode": "plan", "model": "mock:p"}),
        )
        .await
        .unwrap();
    let first = planned(&c, &a.id, 1).await.plan.unwrap();
    // Nothing exists before the user approves.
    let none: Vec<Ticket> = c.call(methods::TICKETS_LIST, json!({})).await.unwrap();
    assert!(none.is_empty());
    let _: Value = c
        .call(
            methods::AGENTS_SEND,
            json!({"agent_id": a.id, "text": "better"}),
        )
        .await
        .unwrap();
    let second = planned(&c, &a.id, 2).await.plan.unwrap();
    assert_eq!(first.id, second.id);
    // What the user saw first is out of date.
    let e = approve(&c, &a.id, &first.id, 1).await.unwrap_err();
    assert!(format!("{e}").contains("changed"), "{e}");
    let main = approve(&c, &a.id, &second.id, 2).await.unwrap();
    assert_eq!(
        (main.title.as_str(), main.kind),
        ("Second", TicketKind::Plan)
    );
    assert_eq!(main.body, "the whole plan");
    // Approved: the session has nothing waiting any more.
    assert!(approve(&c, &a.id, &second.id, 2).await.is_err());
    let tree: Vec<Ticket> = c
        .call(methods::TICKETS_GET, json!({"id": main.id}))
        .await
        .unwrap();
    let lanes: Vec<(&str, Lane)> = tree.iter().map(|t| (t.title.as_str(), t.lane)).collect();
    assert_eq!(
        lanes,
        [
            ("Second", Lane::Ready),
            ("A", Lane::Ready),
            ("a1", Lane::Ready),
            ("B", Lane::Blocked),
            ("Verify", Lane::Blocked)
        ]
    );
    // By hand: finish A, resolve B's blocker.
    let done: Ticket = c
        .call(
            methods::TICKETS_UPDATE,
            json!({"id": tree[1].id, "status": "done"}),
        )
        .await
        .unwrap();
    assert_eq!(done.status, TicketStatus::Done);
    let _: Value = c
        .call(
            methods::TICKETS_RESOLVE,
            json!({"blocker": tree[3].blockers[0].id, "resolved": true}),
        )
        .await
        .unwrap();
    let mine: Vec<Ticket> = c
        .call(methods::TICKETS_LIST, json!({"project": project}))
        .await
        .unwrap();
    assert_eq!(mine[3].lane, Lane::Ready);
    assert!(
        c.call::<_, Ticket>(
            methods::TICKETS_UPDATE,
            json!({"id": tree[1].id, "status": "running"})
        )
        .await
        .is_err()
    );
    let mut changed = 0;
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(200), events.recv()).await {
        if e.kind == kinds::TICKET_UPDATED {
            assert_eq!(e.data["root"], json!(main.id));
            changed += 1;
        }
    }
    assert_eq!(changed, 3, "approve, done, resolve");
    daemon.0.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_from_a_session_outside_the_service() {
    let dir = tempfile::tempdir().unwrap();
    let (daemon, c, project) = start(dir.path()).await;
    let draft = pigeon_core::plan::PlanDraft::from_input(&plan("Local"))
        .unwrap()
        .following(None);
    let req = |rev: u32, project: Option<&str>| json!({"draft_id": draft.id, "revision": rev, "draft": draft, "project": project});
    assert!(
        c.call::<_, Ticket>(methods::TICKETS_APPROVE, req(2, Some(&project)))
            .await
            .is_err()
    );
    assert!(
        c.call::<_, Ticket>(methods::TICKETS_APPROVE, req(1, None))
            .await
            .is_err()
    );
    assert!(
        c.call::<_, Ticket>(methods::TICKETS_APPROVE, req(1, Some("/no/such")))
            .await
            .is_err()
    );
    let t: Ticket = c
        .call(methods::TICKETS_APPROVE, req(1, Some(&project)))
        .await
        .unwrap();
    let again: Ticket = c
        .call(methods::TICKETS_APPROVE, req(1, Some(&project)))
        .await
        .unwrap();
    assert_eq!(t.id, again.id);
    let all: Vec<Ticket> = c.call(methods::TICKETS_LIST, json!({})).await.unwrap();
    assert_eq!(all.len(), 5);
    daemon.0.shutdown.cancel();
}
