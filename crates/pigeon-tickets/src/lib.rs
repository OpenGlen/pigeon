//! The ticket database. Only `pigeond` writes it.

mod runs;

pub use runs::{Claim, Outcome, RunStart, overlap};

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use pigeon_core::plan::PlanDraft;
use pigeon_protocol::tickets::{Blocker, Lane, Ticket, TicketKind, TicketRun, TicketStatus};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

const VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE tickets (
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    number INTEGER NOT NULL,
    parent INTEGER REFERENCES tickets(id) ON DELETE CASCADE,
    root INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('plan','step','substep')),
    position INTEGER NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    acceptance TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open',
    note TEXT NOT NULL DEFAULT '',
    created TEXT NOT NULL,
    updated TEXT NOT NULL,
    -- main tickets
    draft_id TEXT UNIQUE,
    working INTEGER NOT NULL DEFAULT 0,
    run_mode TEXT,
    run_model TEXT,
    UNIQUE (project, number)
);
CREATE INDEX tickets_root ON tickets(root);
CREATE TABLE deps (
    ticket INTEGER NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
    depends_on INTEGER NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
    PRIMARY KEY (ticket, depends_on)
);
CREATE TABLE blockers (
    id INTEGER PRIMARY KEY,
    ticket INTEGER NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
    text TEXT NOT NULL,
    resolved INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE files (
    ticket INTEGER NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    PRIMARY KEY (ticket, path)
);
CREATE TABLE runs (
    id TEXT PRIMARY KEY,
    ticket INTEGER NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
    agent_id TEXT, session_id TEXT, session_path TEXT,
    mode TEXT NOT NULL, model TEXT,
    started TEXT NOT NULL, ended TEXT, result TEXT
);
-- At most one attempt at a time.
CREATE UNIQUE INDEX runs_live ON runs(ticket) WHERE ended IS NULL;
";

fn now() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

pub struct Tickets {
    db: Mutex<Connection>,
}

/// Where an open ticket stands. Everything else follows from its status.
pub fn lane(status: TicketStatus, open_blockers: usize, waiting_for: usize) -> Lane {
    match status {
        TicketStatus::Open if open_blockers > 0 || waiting_for > 0 => Lane::Blocked,
        TicketStatus::Open => Lane::Ready,
        TicketStatus::Starting | TicketStatus::Running => Lane::InProgress,
        TicketStatus::NeedsYou => Lane::NeedsYou,
        TicketStatus::Done | TicketStatus::Cancelled => Lane::Done,
    }
}

fn kind_name(k: TicketKind) -> &'static str {
    match k {
        TicketKind::Plan => "plan",
        TicketKind::Step => "step",
        TicketKind::Substep => "substep",
    }
}

impl Tickets {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let c = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        Self::init(c)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut c: Connection) -> Result<Self> {
        c.busy_timeout(Duration::from_secs(5))?;
        c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let v: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        match v {
            0 => {
                tx.execute_batch(SCHEMA)?;
                tx.pragma_update(None, "user_version", VERSION)?;
            }
            VERSION => {}
            v => bail!("tickets.db was made by a newer Pigeon (version {v})"),
        }
        tx.commit()?;
        Ok(Self { db: Mutex::new(c) })
    }

    /// Run `f` in one transaction that takes the write lock at once.
    fn write<T>(&self, f: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        let mut db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let r = f(&tx)?;
        tx.commit()?;
        Ok(r)
    }

    /// Create the tickets of an approved plan and return the main ticket's id.
    /// Approving the same plan again returns the tickets it already has.
    pub fn create(&self, project: &str, draft: &PlanDraft) -> Result<i64> {
        self.write(|tx| {
            if let Some(id) = tx
                .query_row(
                    "SELECT id FROM tickets WHERE draft_id = ?1",
                    [&draft.id],
                    |r| r.get(0),
                )
                .optional()?
            {
                return Ok(id);
            }
            let ts = now();
            let mut number: i64 = tx.query_row(
                "SELECT COALESCE(MAX(number), 0) FROM tickets WHERE project = ?1",
                [project],
                |r| r.get(0),
            )?;
            let mut add = |parent: Option<i64>,
                           root: i64,
                           kind: TicketKind,
                           position: usize,
                           title: &str,
                           body: &str,
                           acceptance: &str,
                           draft_id: Option<&str>|
             -> Result<i64> {
                number += 1;
                tx.execute(
                    "INSERT INTO tickets (project, number, parent, root, kind, position, title, body, acceptance, created, updated, draft_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11)",
                    params![project, number, parent, root, kind_name(kind), position as i64, title, body, acceptance, ts, draft_id],
                )?;
                Ok(tx.last_insert_rowid())
            };
            let root = add(
                None,
                0,
                TicketKind::Plan,
                0,
                &draft.title,
                &draft.plan,
                "",
                Some(&draft.id),
            )?;
            let mut by_key: BTreeMap<&str, i64> = BTreeMap::new();
            for (i, s) in draft.steps.iter().enumerate() {
                let id = add(
                    Some(root),
                    root,
                    TicketKind::Step,
                    i,
                    &s.title,
                    &s.details,
                    &s.acceptance,
                    None,
                )?;
                by_key.insert(&s.key, id);
                for (j, sub) in s.substeps.iter().enumerate() {
                    add(
                        Some(id),
                        root,
                        TicketKind::Substep,
                        j,
                        &sub.title,
                        &sub.details,
                        "",
                        None,
                    )?;
                }
            }
            tx.execute("UPDATE tickets SET root = ?1 WHERE id = ?1", [root])?;
            for s in &draft.steps {
                let id = by_key[s.key.as_str()];
                for d in &s.depends_on {
                    let dep = by_key
                        .get(d.as_str())
                        .with_context(|| format!("step {} depends on unknown {d}", s.key))?;
                    tx.execute("INSERT INTO deps VALUES (?1, ?2)", [id, *dep])?;
                }
                for b in &s.blockers {
                    tx.execute(
                        "INSERT INTO blockers (ticket, text) VALUES (?1, ?2)",
                        params![id, b],
                    )?;
                }
                for f in &s.files {
                    tx.execute("INSERT INTO files VALUES (?1, ?2)", params![id, f])?;
                }
            }
            Ok(root)
        })
    }

    /// Tickets of one project or all, in board order (newest plan first).
    pub fn list(&self, project: Option<&str>) -> Result<Vec<Ticket>> {
        self.select("?1 IS NULL OR project = ?1", project)
    }

    /// A main ticket and everything under it.
    pub fn tree(&self, root: i64) -> Result<Vec<Ticket>> {
        self.select("root = CAST(?1 AS INTEGER)", Some(&root.to_string()))
    }

    pub fn get(&self, id: i64) -> Result<Ticket> {
        self.select("id = CAST(?1 AS INTEGER)", Some(&id.to_string()))?
            .pop()
            .with_context(|| format!("there's no ticket with id {id}"))
    }

    fn select(&self, filter: &str, arg: Option<&str>) -> Result<Vec<Ticket>> {
        let mut db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        // One snapshot for all the queries.
        let tx = db.transaction()?;
        let pairs = |sql: &str| -> Result<BTreeMap<i64, Vec<i64>>> {
            let mut m: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
            let mut st = tx.prepare(sql)?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                m.entry(r.get(0)?).or_default().push(r.get(1)?);
            }
            Ok(m)
        };
        let deps = pairs("SELECT ticket, depends_on FROM deps ORDER BY depends_on")?;
        let unfinished: BTreeSet<i64> = {
            let mut st =
                tx.prepare("SELECT id FROM tickets WHERE status NOT IN ('done','cancelled')")?;
            st.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut files: BTreeMap<i64, Vec<String>> = BTreeMap::new();
        {
            let mut st = tx.prepare("SELECT ticket, path FROM files ORDER BY path")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                files.entry(r.get(0)?).or_default().push(r.get(1)?);
            }
        }
        let mut blockers: BTreeMap<i64, Vec<Blocker>> = BTreeMap::new();
        {
            let mut st =
                tx.prepare("SELECT ticket, id, text, resolved FROM blockers ORDER BY id")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                blockers.entry(r.get(0)?).or_default().push(Blocker {
                    id: r.get(1)?,
                    text: r.get(2)?,
                    resolved: r.get(3)?,
                });
            }
        }
        let mut runs: BTreeMap<i64, Vec<TicketRun>> = BTreeMap::new();
        {
            let mut st = tx.prepare(
                "SELECT ticket, id, agent_id, session_id, session_path, mode, model, started, ended, result
                 FROM runs ORDER BY rowid",
            )?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                runs.entry(r.get(0)?).or_default().push(TicketRun {
                    id: r.get(1)?,
                    agent_id: r.get(2)?,
                    session_id: r.get(3)?,
                    session_path: r.get(4)?,
                    mode: r.get(5)?,
                    model: r.get(6)?,
                    started: r.get(7)?,
                    ended: r.get(8)?,
                    result: r.get(9)?,
                });
            }
        }
        let mut st = tx.prepare(&format!(
            "SELECT id, project, number, kind, parent, root, title, body, acceptance, status, note, created, updated, working
             FROM tickets WHERE {filter} ORDER BY root DESC, number"
        ))?;
        let out = st
            .query_map(params![arg], |r| {
                let id: i64 = r.get(0)?;
                let kind: String = r.get(3)?;
                let status: String = r.get(9)?;
                let status = TicketStatus::parse(&status).unwrap_or(TicketStatus::NeedsYou);
                let depends_on = deps.get(&id).cloned().unwrap_or_default();
                let blockers = blockers.get(&id).cloned().unwrap_or_default();
                let lane = lane(
                    status,
                    blockers.iter().filter(|b| !b.resolved).count(),
                    depends_on.iter().filter(|d| unfinished.contains(d)).count(),
                );
                Ok(Ticket {
                    id,
                    project: r.get(1)?,
                    number: r.get(2)?,
                    kind: match kind.as_str() {
                        "plan" => TicketKind::Plan,
                        "step" => TicketKind::Step,
                        _ => TicketKind::Substep,
                    },
                    parent: r.get(4)?,
                    root: r.get(5)?,
                    title: r.get(6)?,
                    body: r.get(7)?,
                    acceptance: r.get(8)?,
                    status,
                    lane,
                    note: r.get(10)?,
                    files: files.get(&id).cloned().unwrap_or_default(),
                    depends_on,
                    blockers,
                    runs: runs.get(&id).cloned().unwrap_or_default(),
                    created: r.get(11)?,
                    updated: r.get(12)?,
                    working: r.get(13)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(out)
    }

    /// The user moves a ticket: `open`, `done` or `cancelled`. Returns its main
    /// ticket. Finishing or cancelling takes what's under it along.
    pub fn set_status(&self, id: i64, status: TicketStatus) -> Result<i64> {
        if !matches!(
            status,
            TicketStatus::Open | TicketStatus::Done | TicketStatus::Cancelled
        ) {
            bail!("a ticket can be set to open, done or cancelled");
        }
        self.write(|tx| {
            let (root, kind): (i64, String) = tx
                .query_row("SELECT root, kind FROM tickets WHERE id = ?1", [id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?
                .with_context(|| format!("there's no ticket with id {id}"))?;
            // The ticket and everything under it.
            let under = "id = ?1 OR parent = ?1 OR parent IN (SELECT id FROM tickets WHERE parent = ?1)";
            let busy: i64 = tx.query_row(
                &format!("SELECT COUNT(*) FROM runs WHERE ended IS NULL AND ticket IN (SELECT id FROM tickets WHERE {under})"),
                [id],
                |r| r.get(0),
            )?;
            if busy > 0 {
                bail!("a session is working on it; stop that first");
            }
            if kind == "plan" && status == TicketStatus::Done {
                bail!("a main ticket is done when its steps are");
            }
            let ts = now();
            if status == TicketStatus::Open {
                // Only this one (and the tickets above it) open again.
                tx.execute(
                    "UPDATE tickets SET status = 'open', note = '', updated = ?2 WHERE id = ?1",
                    params![id, ts],
                )?;
                tx.execute(
                    "UPDATE tickets SET status = 'open', updated = ?2
                     WHERE kind = 'step' AND status IN ('done','cancelled') AND id = (SELECT parent FROM tickets WHERE id = ?1)",
                    params![id, ts],
                )?;
                tx.execute(
                    "UPDATE tickets SET status = 'open', updated = ?2 WHERE id = ?1 AND status IN ('done','cancelled')",
                    params![root, ts],
                )?;
                if kind == "plan" {
                    // Reopening a cancelled plan brings back what was cancelled with it.
                    tx.execute(
                        "UPDATE tickets SET status = 'open', updated = ?2 WHERE root = ?1 AND status = 'cancelled'",
                        params![root, ts],
                    )?;
                }
            } else {
                tx.execute(
                    &format!("UPDATE tickets SET status = ?2, updated = ?3 WHERE ({under}) AND (id = ?1 OR status NOT IN ('done','cancelled'))"),
                    params![id, status.name(), ts],
                )?;
                if kind == "plan" {
                    tx.execute("UPDATE tickets SET working = 0 WHERE id = ?1", [id])?;
                }
            }
            settle_root(tx, root)?;
            Ok(root)
        })
    }

    /// Returns the main ticket of the blocker's ticket.
    pub fn resolve_blocker(&self, blocker: i64, resolved: bool) -> Result<i64> {
        self.write(|tx| {
            let root: i64 = tx
                .query_row(
                    "SELECT t.root FROM blockers b JOIN tickets t ON t.id = b.ticket WHERE b.id = ?1",
                    [blocker],
                    |r| r.get(0),
                )
                .optional()?
                .context("there's no such blocker")?;
            tx.execute(
                "UPDATE blockers SET resolved = ?2 WHERE id = ?1",
                params![blocker, resolved],
            )?;
            Ok(root)
        })
    }

    /// A ticket by its number (`#12`) in a project.
    pub fn by_number(&self, project: &str, number: i64) -> Result<Option<i64>> {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        Ok(db
            .query_row(
                "SELECT id FROM tickets WHERE project = ?1 AND number = ?2",
                params![project, number],
                |r| r.get(0),
            )
            .optional()?)
    }
}

/// A main ticket is done when all its steps are over (and not all cancelled).
fn settle_root(tx: &Transaction, root: i64) -> Result<()> {
    let (steps, over, done): (i64, i64, i64) = tx.query_row(
        "SELECT COUNT(*), COALESCE(SUM(status IN ('done','cancelled')), 0), COALESCE(SUM(status = 'done'), 0)
         FROM tickets WHERE root = ?1 AND kind = 'step'",
        [root],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if steps > 0 && steps == over {
        tx.execute(
            "UPDATE tickets SET status = ?2, working = 0, updated = ?3 WHERE id = ?1 AND status NOT IN ('done','cancelled')",
            params![root, if done > 0 { "done" } else { "cancelled" }, now()],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn draft() -> PlanDraft {
        PlanDraft::from_input(&json!({"title": "Add dark mode", "plan": "# The complete plan", "steps": [
            {"key": "tokens", "title": "Theme tokens", "details": "d", "files": ["src/tokens.rs"],
             "substeps": ["dark values", "contrast test"]},
            {"key": "toggle", "title": "Settings toggle", "depends_on": ["tokens"]},
            {"key": "logo", "title": "Logo variant", "blockers": ["the dark logo file"]},
        ]}))
        .unwrap()
        .following(None)
    }

    fn find<'a>(t: &'a [Ticket], title: &str) -> &'a Ticket {
        t.iter().find(|t| t.title == title).unwrap()
    }

    #[test]
    fn a_plan_becomes_a_tree() {
        let db = Tickets::in_memory().unwrap();
        let root = db.create("/p", &draft()).unwrap();
        let t = db.tree(root).unwrap();
        let shape: Vec<(i64, TicketKind, &str, Lane)> = t
            .iter()
            .map(|t| (t.number, t.kind, t.title.as_str(), t.lane))
            .collect();
        use TicketKind::*;
        assert_eq!(
            shape,
            vec![
                (1, Plan, "Add dark mode", Lane::Ready),
                (2, Step, "Theme tokens", Lane::Ready),
                (3, Substep, "dark values", Lane::Ready),
                (4, Substep, "contrast test", Lane::Ready),
                (5, Step, "Settings toggle", Lane::Blocked),
                (6, Step, "Logo variant", Lane::Blocked),
                (7, Step, "Verify", Lane::Blocked),
            ]
        );
        assert_eq!(t[0].body, "# The complete plan");
        assert_eq!(t[2].parent, Some(t[1].id));
        assert_eq!(t[1].files, ["src/tokens.rs"]);
        assert_eq!(t[4].depends_on, [t[1].id]);
        assert_eq!(t[6].depends_on, [t[1].id, t[4].id, t[5].id]);
        assert!(t.iter().all(|x| x.root == root));
        // Approving again changes nothing.
        assert_eq!(db.create("/p", &draft_like(&db, root)).unwrap(), root);
        assert_eq!(db.list(None).unwrap().len(), 7);
        // Numbers are per project; another plan goes on counting.
        let other = db.create("/other", &draft()).unwrap();
        assert_eq!(db.get(other).unwrap().number, 1);
        let second = db.create("/p", &draft()).unwrap();
        assert_eq!(db.get(second).unwrap().number, 8);
        assert_eq!(db.list(Some("/other")).unwrap().len(), 7);
        assert_eq!(db.by_number("/p", 8).unwrap(), Some(second));
        assert_eq!(db.by_number("/p", 80).unwrap(), None);
    }

    fn draft_like(db: &Tickets, root: i64) -> PlanDraft {
        let id: String = db
            .db
            .lock()
            .unwrap()
            .query_row("SELECT draft_id FROM tickets WHERE id = ?1", [root], |r| {
                r.get(0)
            })
            .unwrap();
        PlanDraft { id, ..draft() }
    }

    #[test]
    fn lanes() {
        use TicketStatus::*;
        for (s, b, d, want) in [
            (Open, 0, 0, Lane::Ready),
            (Open, 1, 0, Lane::Blocked),
            (Open, 0, 1, Lane::Blocked),
            (Starting, 1, 1, Lane::InProgress),
            (Running, 0, 0, Lane::InProgress),
            (NeedsYou, 1, 1, Lane::NeedsYou),
            (Done, 1, 1, Lane::Done),
            (Cancelled, 0, 0, Lane::Done),
        ] {
            assert_eq!(lane(s, b, d), want, "{s:?} {b} {d}");
        }
        for s in TicketStatus::ALL {
            assert_eq!(TicketStatus::parse(s.name()), Some(s));
        }
    }

    #[test]
    fn finishing_opens_what_waited() {
        let db = Tickets::in_memory().unwrap();
        let root = db.create("/p", &draft()).unwrap();
        let at = |title: &str| find(&db.tree(root).unwrap(), title).clone();
        db.set_status(at("Theme tokens").id, TicketStatus::Done)
            .unwrap();
        assert_eq!(at("dark values").status, TicketStatus::Done);
        assert_eq!(at("Settings toggle").lane, Lane::Ready);
        assert_eq!(at("Logo variant").lane, Lane::Blocked);
        let b = at("Logo variant").blockers[0].id;
        db.resolve_blocker(b, true).unwrap();
        assert_eq!(at("Logo variant").lane, Lane::Ready);
        db.resolve_blocker(b, false).unwrap();
        assert_eq!(at("Logo variant").lane, Lane::Blocked);
        // A cancelled step is one the user doesn't need: nothing waits for it.
        db.set_status(at("Logo variant").id, TicketStatus::Cancelled)
            .unwrap();
        db.set_status(at("Settings toggle").id, TicketStatus::Done)
            .unwrap();
        assert_eq!(at("Verify").lane, Lane::Ready);
        assert_eq!(at("Add dark mode").status, TicketStatus::Open);
        db.set_status(at("Verify").id, TicketStatus::Done).unwrap();
        assert_eq!(at("Add dark mode").status, TicketStatus::Done);
        // Opening a step again opens the plan.
        db.set_status(at("Verify").id, TicketStatus::Open).unwrap();
        assert_eq!(at("Add dark mode").status, TicketStatus::Open);
        // Opening a sub-step opens its step.
        db.set_status(at("dark values").id, TicketStatus::Open)
            .unwrap();
        assert_eq!(at("Theme tokens").status, TicketStatus::Open);
        assert_eq!(at("contrast test").status, TicketStatus::Done);
        assert_eq!(at("Verify").lane, Lane::Blocked);
    }

    #[test]
    fn cancelling_a_plan_and_refusals() {
        let db = Tickets::in_memory().unwrap();
        let root = db.create("/p", &draft()).unwrap();
        assert!(db.set_status(root, TicketStatus::Done).is_err());
        assert!(db.set_status(root, TicketStatus::Running).is_err());
        assert!(db.set_status(999, TicketStatus::Open).is_err());
        assert!(db.resolve_blocker(999, true).is_err());
        assert!(db.get(999).is_err());
        let tokens = find(&db.tree(root).unwrap(), "Theme tokens").id;
        db.set_status(tokens, TicketStatus::Done).unwrap();
        db.set_status(root, TicketStatus::Cancelled).unwrap();
        let t = db.tree(root).unwrap();
        assert_eq!(find(&t, "Theme tokens").status, TicketStatus::Done);
        assert_eq!(find(&t, "Verify").status, TicketStatus::Cancelled);
        assert_eq!(t[0].status, TicketStatus::Cancelled);
        db.set_status(root, TicketStatus::Open).unwrap();
        assert_eq!(
            find(&db.tree(root).unwrap(), "Verify").status,
            TicketStatus::Open
        );
    }

    #[test]
    fn concurrent_approvals_and_reopening_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x/tickets.db");
        let a = Tickets::open(&path).unwrap();
        let b = Tickets::open(&path).unwrap();
        let same = draft();
        std::thread::scope(|s| {
            for db in [&a, &b] {
                let same = &same;
                s.spawn(move || {
                    for _ in 0..10 {
                        db.create("/p", &draft()).unwrap();
                        db.create("/p", same).unwrap();
                    }
                });
            }
        });
        let all = a.list(Some("/p")).unwrap();
        assert_eq!(all.len(), 21 * 7, "20 plans and the shared one");
        let numbers: BTreeSet<i64> = all.iter().map(|t| t.number).collect();
        assert_eq!(numbers.len(), all.len());
        drop((a, b));
        assert_eq!(Tickets::open(&path).unwrap().list(None).unwrap().len(), 147);
        // A database from the future is left alone.
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", 99)
            .unwrap();
        assert!(Tickets::open(&path).is_err());
    }
}
