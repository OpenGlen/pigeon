//! Attempts at tickets: who may start, and how it ended.

use std::collections::BTreeSet;

use anyhow::{Context, Result, bail};
use pigeon_protocol::tickets::{Lane, Ticket, TicketKind, TicketStatus};
use rusqlite::{OptionalExtension, Transaction, params};

use crate::{Tickets, lane, now, settle_root};

/// Do two paths (files or folders) touch the same files? Upper and lower case
/// count as the same: they are on macOS and Windows.
pub fn overlap(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let under = |x: &str, y: &str| {
        x.strip_prefix(y)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    under(&a, &b) || under(&b, &a)
}

/// No files means it could touch anything.
fn files_overlap(a: &[String], b: &[String]) -> bool {
    a.is_empty() || b.is_empty() || a.iter().any(|x| b.iter().any(|y| overlap(x, y)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Claim {
    Taken,
    /// Not now, and why.
    No(String),
}

/// What to start a run with.
#[derive(Clone, Debug)]
pub struct RunStart {
    pub run_id: String,
    pub ticket: i64,
    pub mode: String,
    pub model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The turn ended normally; done if every sub-step is. With what it
    /// reported at the end, kept as the note if there's none.
    Ended(String),
    /// It needs the user, and why.
    NeedsYou(String),
}

pub(crate) fn check_mode(mode: &str) -> Result<()> {
    if !matches!(mode, "default" | "accept-edits") {
        bail!("tickets run with \"ask first\" or \"accept edits\", not {mode}");
    }
    Ok(())
}

struct Row {
    project: String,
    status: TicketStatus,
}

fn step(tx: &Transaction, id: i64) -> Result<Row> {
    let (project, status, kind): (String, String, String) = tx
        .query_row(
            "SELECT project, status, kind FROM tickets WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .with_context(|| format!("there's no ticket with id {id}"))?;
    if kind != "step" {
        bail!("only step tickets are worked on by a session");
    }
    Ok(Row {
        project,
        status: TicketStatus::parse(&status).context("unknown status")?,
    })
}

fn files(tx: &Transaction, id: i64) -> Result<Vec<String>> {
    let mut st = tx.prepare("SELECT path FROM files WHERE ticket = ?1")?;
    Ok(st
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// (ticket, root) of a run that's going on.
fn live(tx: &Transaction, run: &str) -> Result<Option<(i64, i64)>> {
    Ok(tx
        .query_row(
            "SELECT t.id, t.root FROM runs r JOIN tickets t ON t.id = r.ticket WHERE r.id = ?1 AND r.ended IS NULL",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

impl Tickets {
    /// Work on a plan: its steps start as they become ready.
    pub fn start_plan(&self, root: i64, mode: &str, model: Option<&str>) -> Result<()> {
        check_mode(mode)?;
        self.write(|tx| {
            let n = tx.execute(
                "UPDATE tickets SET working = 1, run_mode = ?2, run_model = ?3, updated = ?4
                 WHERE id = ?1 AND kind = 'plan' AND status NOT IN ('done','cancelled')",
                params![root, mode, model, now()],
            )?;
            if n == 0 {
                bail!("that isn't an open main ticket");
            }
            Ok(())
        })
    }

    pub fn pause_plan(&self, root: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE tickets SET working = 0 WHERE id = ?1", [root])?;
            Ok(())
        })
    }

    /// Ready steps of plans being worked on, oldest plan first, with how to run them.
    pub fn waiting(&self) -> Result<Vec<(Ticket, String, Option<String>)>> {
        let all = self.list(None)?;
        let how: Vec<(i64, String, Option<String>)> = {
            let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
            let mut st = db.prepare(
                "SELECT id, COALESCE(run_mode, 'default'), run_model FROM tickets
                 WHERE kind = 'plan' AND working = 1 AND status NOT IN ('done','cancelled')",
            )?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut out: Vec<(Ticket, String, Option<String>)> = all
            .into_iter()
            .filter(|t| t.kind == TicketKind::Step && t.lane == Lane::Ready)
            .filter_map(|t| {
                let (_, mode, model) = how.iter().find(|h| h.0 == t.root)?;
                Some((t, mode.clone(), model.clone()))
            })
            .collect();
        out.sort_by_key(|(t, _, _)| (t.root, t.number));
        Ok(out)
    }

    /// Take a step for a run, if nothing stands in the way: at most `parallel`
    /// at a time in a project, and no two that touch the same files.
    pub fn claim(&self, r: &RunStart, parallel: usize) -> Result<Claim> {
        check_mode(&r.mode)?;
        self.write(|tx| {
            let t = step(tx, r.ticket)?;
            if !matches!(t.status, TicketStatus::Open | TicketStatus::NeedsYou) {
                return Ok(Claim::No(format!("it's {}", t.status.name())));
            }
            let open: i64 = tx.query_row(
                "SELECT COUNT(*) FROM blockers WHERE ticket = ?1 AND resolved = 0",
                [r.ticket],
                |x| x.get(0),
            )?;
            let waits: i64 = tx.query_row(
                "SELECT COUNT(*) FROM deps d JOIN tickets t ON t.id = d.depends_on
                 WHERE d.ticket = ?1 AND t.status NOT IN ('done','cancelled')",
                [r.ticket],
                |x| x.get(0),
            )?;
            if lane(TicketStatus::Open, open as usize, waits as usize) != Lane::Ready {
                return Ok(Claim::No(if open > 0 {
                    "it's blocked".into()
                } else {
                    "it waits for other tickets".into()
                }));
            }
            let running: Vec<(i64, i64)> = {
                let mut st = tx.prepare(
                    "SELECT t.id, t.number FROM runs r JOIN tickets t ON t.id = r.ticket
                     WHERE r.ended IS NULL AND t.project = ?1",
                )?;
                st.query_map([&t.project], |x| Ok((x.get(0)?, x.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?
            };
            let mine = files(tx, r.ticket)?;
            for (id, number) in &running {
                if files_overlap(&mine, &files(tx, *id)?) {
                    return Ok(Claim::No(format!("#{number} may change the same files")));
                }
            }
            if running.len() >= parallel {
                return Ok(Claim::No(format!(
                    "{} tickets are being worked on already",
                    running.len()
                )));
            }
            tx.execute(
                "INSERT INTO runs (id, ticket, mode, model, started) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![r.run_id, r.ticket, r.mode, r.model, now()],
            )?;
            tx.execute(
                "UPDATE tickets SET status = 'starting', note = '', updated = ?2 WHERE id = ?1",
                params![r.ticket, now()],
            )?;
            Ok(Claim::Taken)
        })
    }

    /// The run's session exists. False if the run is over by now.
    pub fn attach(&self, run: &str, agent: &str, session: &str, path: &str) -> Result<bool> {
        self.write(|tx| {
            let Some((ticket, _)) = live(tx, run)? else {
                return Ok(false);
            };
            tx.execute(
                "UPDATE runs SET agent_id = ?2, session_id = ?3, session_path = ?4 WHERE id = ?1",
                params![run, agent, session, path],
            )?;
            tx.execute(
                "UPDATE tickets SET status = 'running', updated = ?2 WHERE id = ?1",
                params![ticket, now()],
            )?;
            Ok(true)
        })
    }

    /// A run is over. Returns the main ticket, or `None` if it was over already.
    pub fn finish(&self, run: &str, outcome: Outcome) -> Result<Option<i64>> {
        self.write(|tx| {
            let Some((ticket, root)) = live(tx, run)? else {
                return Ok(None);
            };
            let ts = now();
            let open: Vec<String> = {
                let mut st = tx.prepare(
                    "SELECT '#' || number FROM tickets WHERE parent = ?1 AND status NOT IN ('done','cancelled') ORDER BY number",
                )?;
                st.query_map([ticket], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?
            };
            let blocked: Option<String> = tx
                .query_row(
                    "SELECT text FROM blockers WHERE ticket = ?1 AND resolved = 0 ORDER BY id LIMIT 1",
                    [ticket],
                    |r| r.get(0),
                )
                .optional()?;
            let (status, result, note) = match outcome {
                Outcome::NeedsYou(why) => ("needs_you", why.clone(), Some(why)),
                Outcome::Ended(_) if blocked.is_some() => {
                    let why = format!("It's blocked: {}", blocked.unwrap_or_default());
                    ("needs_you", why.clone(), Some(why))
                }
                Outcome::Ended(_) if !open.is_empty() => {
                    let why = format!("It stopped with sub-steps left: {}", open.join(", "));
                    ("needs_you", why.clone(), Some(why))
                }
                Outcome::Ended(report) => {
                    let has: String =
                        tx.query_row("SELECT note FROM tickets WHERE id = ?1", [ticket], |r| {
                            r.get(0)
                        })?;
                    let note = has.is_empty().then(|| report.chars().take(2000).collect());
                    ("done", "done".to_string(), note)
                }
            };
            tx.execute(
                "UPDATE runs SET ended = ?2, result = ?3 WHERE id = ?1",
                params![run, ts, result],
            )?;
            tx.execute(
                "UPDATE tickets SET status = ?2, note = COALESCE(?3, note), updated = ?4 WHERE id = ?1",
                params![ticket, status, note, ts],
            )?;
            settle_root(tx, root)?;
            Ok(Some(root))
        })
    }

    /// What a session reports about its own ticket. Refused once its run is over.
    pub fn report(
        &self,
        run: &str,
        substeps: &[(i64, bool)],
        note: Option<&str>,
        blocked: Option<&str>,
    ) -> Result<i64> {
        self.write(|tx| {
            let (ticket, root) =
                live(tx, run)?.context("this session isn't working on the ticket any more")?;
            for (number, done) in substeps {
                let n = tx.execute(
                    "UPDATE tickets SET status = ?3, updated = ?4 WHERE parent = ?1 AND number = ?2 AND status <> 'cancelled'",
                    params![ticket, number, if *done { "done" } else { "open" }, now()],
                )?;
                if n == 0 {
                    bail!("#{number} isn't a sub-step of this ticket");
                }
            }
            if let Some(n) = note {
                let n: String = n.chars().take(4000).collect();
                tx.execute(
                    "UPDATE tickets SET note = ?2, updated = ?3 WHERE id = ?1",
                    params![ticket, n, now()],
                )?;
            }
            if let Some(b) = blocked.map(str::trim).filter(|b| !b.is_empty()) {
                tx.execute(
                    "INSERT INTO blockers (ticket, text) SELECT ?1, ?2
                     WHERE NOT EXISTS (SELECT 1 FROM blockers WHERE ticket = ?1 AND text = ?2 AND resolved = 0)",
                    params![ticket, b],
                )?;
            }
            Ok(root)
        })
    }

    /// Sub-steps a run hasn't reported, unless it said it's blocked.
    pub fn unreported(&self, run: &str) -> Result<Vec<String>> {
        self.write(|tx| {
            let Some((ticket, _)) = live(tx, run)? else {
                return Ok(Vec::new());
            };
            let blocked: i64 = tx.query_row(
                "SELECT COUNT(*) FROM blockers WHERE ticket = ?1 AND resolved = 0",
                [ticket],
                |r| r.get(0),
            )?;
            if blocked > 0 {
                return Ok(Vec::new());
            }
            let mut st = tx.prepare(
                "SELECT '#' || number || ' ' || title FROM tickets
                 WHERE parent = ?1 AND status NOT IN ('done','cancelled') ORDER BY number",
            )?;
            Ok(st
                .query_map([ticket], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Which ticket a run is for, while it's going on.
    pub fn run_ticket(&self, run: &str) -> Result<Option<i64>> {
        self.write(|tx| Ok(live(tx, run)?.map(|(t, _)| t)))
    }

    /// The latest run of a saved session: (ticket, mode, model).
    pub fn of_session(&self, path: &str) -> Result<Option<(i64, String, Option<String>)>> {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        Ok(db
            .query_row(
                "SELECT ticket, mode, model FROM runs WHERE session_path = ?1 ORDER BY rowid DESC LIMIT 1",
                [path],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?)
    }

    /// Runs the service before this one left behind: they need the user.
    /// Returns the main tickets.
    pub fn reconcile(&self) -> Result<BTreeSet<i64>> {
        self.write(|tx| {
            let left: Vec<(String, i64, i64)> = {
                let mut st = tx.prepare(
                    "SELECT r.id, t.id, t.root FROM runs r JOIN tickets t ON t.id = r.ticket WHERE r.ended IS NULL",
                )?;
                st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<rusqlite::Result<_>>()?
            };
            let ts = now();
            let why = "Pigeon was closed while a session worked on it";
            for (run, ticket, _) in &left {
                tx.execute(
                    "UPDATE runs SET ended = ?2, result = ?3 WHERE id = ?1",
                    params![run, ts, why],
                )?;
                tx.execute(
                    "UPDATE tickets SET status = 'needs_you', note = ?2, updated = ?3 WHERE id = ?1",
                    params![ticket, why, ts],
                )?;
            }
            // Never left without a run.
            tx.execute(
                "UPDATE tickets SET status = 'needs_you', note = ?1 WHERE status IN ('starting','running')",
                [why],
            )?;
            Ok(left.into_iter().map(|(_, _, root)| root).collect())
        })
    }

    /// Files running tickets of a project hold: (ticket number, path).
    pub fn held_files(&self, project: &str, except: i64) -> Result<Vec<(i64, String)>> {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut st = db.prepare(
            "SELECT t.number, f.path FROM runs r JOIN tickets t ON t.id = r.ticket JOIN files f ON f.ticket = t.id
             WHERE r.ended IS NULL AND t.project = ?1 AND t.id <> ?2",
        )?;
        Ok(st
            .query_map(params![project, except], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// A session wants to change a file its ticket didn't list: it gets it,
    /// unless another running ticket holds it.
    pub fn take_file(&self, run: &str, path: &str) -> Result<std::result::Result<(), i64>> {
        self.write(|tx| {
            let (ticket, _) =
                live(tx, run)?.context("this session isn't working on the ticket any more")?;
            let mine = files(tx, ticket)?;
            // It listed the file, or a folder it's in.
            let covered = mine.iter().any(|f| {
                let (f, p) = (f.to_lowercase(), path.to_lowercase());
                p == f || p.starts_with(&format!("{f}/"))
            });
            // Without files of its own it runs alone.
            if covered || mine.is_empty() {
                return Ok(Ok(()));
            }
            let others: Vec<(i64, i64)> = {
                let mut st = tx.prepare(
                    "SELECT o.id, o.number FROM runs r JOIN tickets o ON o.id = r.ticket
                     JOIN tickets me ON me.id = ?1
                     WHERE r.ended IS NULL AND o.project = me.project AND o.id <> ?1",
                )?;
                st.query_map([ticket], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?
            };
            for (id, number) in others {
                if files_overlap(&[path.to_string()], &files(tx, id)?) {
                    return Ok(Err(number));
                }
            }
            tx.execute(
                "INSERT OR IGNORE INTO files VALUES (?1, ?2)",
                params![ticket, path],
            )?;
            Ok(Ok(()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pigeon_core::plan::PlanDraft;
    use serde_json::json;

    fn db(steps: serde_json::Value) -> (Tickets, i64, Vec<i64>) {
        let db = Tickets::in_memory().unwrap();
        let d = PlanDraft::from_input(&json!({"title": "P", "plan": "p", "steps": steps}))
            .unwrap()
            .following(None);
        let root = db.create("/p", &d).unwrap();
        let ids = db
            .tree(root)
            .unwrap()
            .iter()
            .filter(|t| t.kind == TicketKind::Step)
            .map(|t| t.id)
            .collect();
        (db, root, ids)
    }

    fn run(n: &str, ticket: i64) -> RunStart {
        RunStart {
            run_id: n.into(),
            ticket,
            mode: "default".into(),
            model: None,
        }
    }

    fn status(db: &Tickets, id: i64) -> TicketStatus {
        db.get(id).unwrap().status
    }

    #[test]
    fn overlaps() {
        for (a, b, want) in [
            ("src/a.rs", "src/a.rs", true),
            ("src", "src/a.rs", true),
            ("src/a.rs", "src", true),
            ("src/a", "src/a.rs", false),
            ("SRC/A.rs", "src/a.rs", true),
            ("a", "b", false),
        ] {
            assert_eq!(overlap(a, b), want, "{a} {b}");
        }
        assert!(files_overlap(&[], &["a".into()]));
    }

    #[test]
    fn claims_respect_dependencies_files_and_the_limit() {
        let (db, _, s) = db(json!([
            {"key": "a", "title": "A", "files": ["a"]},
            {"key": "b", "title": "B", "files": ["b"]},
            {"key": "a2", "title": "A2", "files": ["a/x"]},
            {"key": "c", "title": "C", "files": ["c"], "depends_on": ["a"]},
            {"key": "n", "title": "N"},
            {"key": "x", "title": "X", "files": ["x"], "blockers": ["a key"]}
        ]));
        let no = |r: Result<Claim>| matches!(r.unwrap(), Claim::No(_));
        assert_eq!(db.claim(&run("1", s[0]), 3).unwrap(), Claim::Taken);
        assert!(no(db.claim(&run("1b", s[0]), 3)), "taken");
        assert!(no(db.claim(&run("2", s[2]), 3)), "same files");
        assert!(no(db.claim(&run("3", s[3]), 3)), "dependency");
        assert!(no(db.claim(&run("4", s[4]), 3)), "no files runs alone");
        assert!(no(db.claim(&run("5", s[5]), 3)), "blocked");
        assert!(no(db.claim(&run("6", s[1]), 1)), "limit");
        assert_eq!(db.claim(&run("7", s[1]), 3).unwrap(), Claim::Taken);
        db.finish("1", Outcome::Ended("ok".into())).unwrap();
        assert_eq!(db.claim(&run("8", s[3]), 3).unwrap(), Claim::Taken);
        assert!(
            db.claim(
                &RunStart {
                    mode: "bypass".into(),
                    ..run("9", s[2])
                },
                3
            )
            .is_err()
        );
        assert!(
            db.claim(
                &RunStart {
                    mode: "plan".into(),
                    ..run("9", s[2])
                },
                3
            )
            .is_err()
        );
    }

    #[test]
    fn done_needs_a_normal_end_and_every_sub_step() {
        let (db, _, s) = db(json!([
            {"key": "a", "title": "A", "files": ["a"], "substeps": ["one", "two"]},
            {"key": "b", "title": "B", "files": ["b"], "depends_on": ["a"]}
        ]));
        let nums: Vec<i64> = db
            .tree(db.get(s[0]).unwrap().root)
            .unwrap()
            .iter()
            .filter(|t| t.parent == Some(s[0]))
            .map(|t| t.number)
            .collect();
        db.claim(&run("1", s[0]), 1).unwrap();
        assert_eq!(status(&db, s[0]), TicketStatus::Starting);
        assert!(db.attach("1", "ag", "se", "/s.jsonl").unwrap());
        assert_eq!(status(&db, s[0]), TicketStatus::Running);
        db.report("1", &[(nums[0], true)], None, None).unwrap();
        assert!(db.report("1", &[(999, true)], None, None).is_err());
        db.finish("1", Outcome::Ended("r".into())).unwrap();
        let t = db.get(s[0]).unwrap();
        assert_eq!(t.status, TicketStatus::NeedsYou);
        assert!(t.note.contains(&format!("#{}", nums[1])), "{}", t.note);
        assert_eq!(db.get(s[1]).unwrap().lane, Lane::Blocked);
        // The run is over: nothing it says counts any more.
        assert!(db.report("1", &[(nums[1], true)], None, None).is_err());
        assert_eq!(db.finish("1", Outcome::Ended("r".into())).unwrap(), None);
        assert!(!db.attach("1", "x", "x", "x").unwrap());
        // Again, finishing properly.
        assert_eq!(db.claim(&run("2", s[0]), 1).unwrap(), Claim::Taken);
        db.report("2", &[(nums[1], true)], Some("use X"), None)
            .unwrap();
        db.finish("2", Outcome::Ended("the report".into())).unwrap();
        let t = db.get(s[0]).unwrap();
        assert_eq!((t.status, t.note.as_str()), (TicketStatus::Done, "use X"));
        assert_eq!(t.runs.len(), 2);
        assert_eq!(db.get(s[1]).unwrap().lane, Lane::Ready);
        // Without a note the report is kept.
        db.claim(&run("3", s[1]), 1).unwrap();
        db.finish("3", Outcome::Ended("the report".into())).unwrap();
        assert_eq!(db.get(s[1]).unwrap().note, "the report");
    }

    #[test]
    fn a_session_can_say_it_is_blocked() {
        let (db, _, s) = db(json!([{"key": "a", "title": "A", "files": ["a"]}]));
        db.claim(&run("1", s[0]), 1).unwrap();
        db.report("1", &[], None, Some("an API key")).unwrap();
        db.report("1", &[], None, Some("an API key")).unwrap();
        db.finish("1", Outcome::Ended(String::new())).unwrap();
        let t = db.get(s[0]).unwrap();
        assert_eq!(t.status, TicketStatus::NeedsYou);
        assert_eq!(t.blockers.len(), 1);
        assert!(matches!(
            db.claim(&run("2", s[0]), 1).unwrap(),
            Claim::No(_)
        ));
        db.resolve_blocker(t.blockers[0].id, true).unwrap();
        assert_eq!(db.claim(&run("2", s[0]), 1).unwrap(), Claim::Taken);
    }

    #[test]
    fn a_restart_leaves_nothing_running() {
        let (db, root, s) = db(json!([
            {"key": "a", "title": "A", "files": ["a"]}, {"key": "b", "title": "B", "files": ["b"]}
        ]));
        db.claim(&run("1", s[0]), 3).unwrap();
        db.claim(&run("2", s[1]), 3).unwrap();
        db.attach("2", "ag", "se", "/s.jsonl").unwrap();
        assert_eq!(db.reconcile().unwrap(), [root].into());
        for id in &s[..2] {
            assert_eq!(status(&db, *id), TicketStatus::NeedsYou);
        }
        assert!(db.reconcile().unwrap().is_empty());
        assert_eq!(db.of_session("/s.jsonl").unwrap().unwrap().0, s[1]);
        assert_eq!(db.claim(&run("3", s[0]), 3).unwrap(), Claim::Taken);
    }

    #[test]
    fn only_plans_being_worked_on_wait() {
        let (db, root, s) = db(json!([
            {"key": "a", "title": "A", "files": ["a"]}, {"key": "b", "title": "B", "depends_on": ["a"], "files": ["b"]}
        ]));
        assert!(db.waiting().unwrap().is_empty());
        assert!(db.start_plan(root, "bypass", None).is_err());
        assert!(db.start_plan(s[0], "default", None).is_err());
        db.start_plan(root, "accept-edits", Some("m:x")).unwrap();
        let w = db.waiting().unwrap();
        assert_eq!(w.len(), 1);
        assert_eq!(
            (w[0].0.id, w[0].1.as_str(), w[0].2.as_deref()),
            (s[0], "accept-edits", Some("m:x"))
        );
        // A ticket that needs the user isn't started again by itself.
        db.claim(&run("1", s[0]), 1).unwrap();
        db.finish("1", Outcome::NeedsYou("x".into())).unwrap();
        assert!(db.waiting().unwrap().is_empty());
        db.set_status(s[0], TicketStatus::Done).unwrap();
        assert_eq!(db.waiting().unwrap()[0].0.id, s[1]);
        db.pause_plan(root).unwrap();
        assert!(db.waiting().unwrap().is_empty());
        // A running ticket can't be moved by hand.
        db.claim(&run("2", s[1]), 1).unwrap();
        assert!(db.set_status(s[1], TicketStatus::Done).is_err());
        assert!(db.set_status(root, TicketStatus::Cancelled).is_err());
    }

    #[test]
    fn files_not_listed_are_taken_if_free() {
        let (db, _, s) = db(json!([
            {"key": "a", "title": "A", "files": ["a"]}, {"key": "b", "title": "B", "files": ["b"]}
        ]));
        db.claim(&run("1", s[0]), 3).unwrap();
        db.claim(&run("2", s[1]), 3).unwrap();
        assert_eq!(db.take_file("1", "a/deep.rs").unwrap(), Ok(()));
        assert_eq!(
            db.take_file("1", "b").unwrap(),
            Err(db.get(s[1]).unwrap().number)
        );
        assert_eq!(
            db.take_file("1", "B/x").unwrap(),
            Err(db.get(s[1]).unwrap().number)
        );
        assert_eq!(db.take_file("1", "shared.rs").unwrap(), Ok(()));
        assert!(db.take_file("2", "shared.rs").unwrap().is_err());
        // A folder that holds another's file isn't free either.
        assert!(db.take_file("2", "Shared.rs/x").unwrap().is_err());
        db.finish("1", Outcome::Ended(String::new())).unwrap();
        assert_eq!(db.take_file("2", "shared.rs").unwrap(), Ok(()));
        assert!(db.take_file("1", "z").is_err(), "its run is over");
    }

    /// Whatever happens in whatever order, two running tickets never hold the
    /// same files, and nothing runs before what it depends on.
    #[test]
    fn never_two_on_the_same_files() {
        let mut seed: u64 = 7;
        let mut rnd = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..60 {
            let paths = ["a", "a/x", "a/y", "b", "b/z", "c", "d"];
            let steps: Vec<serde_json::Value> = (0..7)
                .map(|i| {
                    let files: Vec<&str> = (0..rnd(3)).map(|_| paths[rnd(7) as usize]).collect();
                    let deps: Vec<String> =
                        (0..i).filter(|_| rnd(4) == 0).map(|d| format!("s{d}")).collect();
                    json!({"key": format!("s{i}"), "title": format!("T{i}"), "files": files, "depends_on": deps})
                })
                .collect();
            let (db, root, ids) = db(json!(steps));
            let mut runs: Vec<(String, i64)> = Vec::new();
            for n in 0..80 {
                match rnd(4) {
                    0 | 1 => {
                        let id = ids[rnd(ids.len() as u64) as usize];
                        if db.claim(&run(&format!("r{n}"), id), 3).unwrap() == Claim::Taken {
                            runs.push((format!("r{n}"), id));
                        }
                    }
                    2 if !runs.is_empty() => {
                        let i = rnd(runs.len() as u64) as usize;
                        let _ = db.take_file(&runs[i].0, paths[rnd(7) as usize]).unwrap();
                    }
                    3 if !runs.is_empty() => {
                        let (r, _) = runs.remove(rnd(runs.len() as u64) as usize);
                        let o = if rnd(4) == 0 {
                            Outcome::NeedsYou("x".into())
                        } else {
                            Outcome::Ended(String::new())
                        };
                        db.finish(&r, o).unwrap();
                    }
                    _ => {}
                }
                let t = db.tree(root).unwrap();
                let get = |id: i64| t.iter().find(|x| x.id == id).unwrap();
                assert!(runs.len() <= 3);
                for (i, (_, a)) in runs.iter().enumerate() {
                    assert!(get(*a).depends_on.iter().all(|d| get(*d).status.over()));
                    for (_, b) in &runs[i + 1..] {
                        assert!(!files_overlap(&get(*a).files, &get(*b).files));
                    }
                }
            }
        }
    }
}
