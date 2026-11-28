//! A small SQLite log of spend, tool calls and permission decisions. It feeds
//! "spend today", rule hit counts and "asked often" in the desktop app.

use std::path::Path;
use std::sync::Mutex;

use anyhow::Result;
use pigeon_core::Usage;
use pigeon_protocol::{AskedOften, LedgerSummary};
use rusqlite::{Connection, params};

pub struct Ledger {
    db: Mutex<Connection>,
}

fn now() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

fn since_days(days: i64) -> String {
    (chrono::Local::now() - chrono::Duration::days(days))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

fn start_of_today() -> String {
    let d = chrono::Local::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    d.and_local_timezone(chrono::Local)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

fn start_of_month() -> String {
    use chrono::Datelike;
    let t = chrono::Local::now().date_naive();
    let d = chrono::NaiveDate::from_ymd_opt(t.year(), t.month(), 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    d.and_local_timezone(chrono::Local)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

impl Ledger {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(c: Connection) -> Result<Self> {
        c.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS log (
                 ts TEXT NOT NULL,
                 agent_id TEXT NOT NULL,
                 project TEXT NOT NULL,
                 kind TEXT NOT NULL,          -- usage | tool | decision
                 tool TEXT, subject TEXT, detail TEXT,
                 model TEXT, input INTEGER, output INTEGER, cache_read INTEGER, cache_write INTEGER,
                 cost REAL
             );
             CREATE INDEX IF NOT EXISTS log_ts ON log(ts);
             CREATE INDEX IF NOT EXISTS log_kind ON log(kind, ts);",
        )?;
        Ok(Self { db: Mutex::new(c) })
    }

    pub fn usage(&self, agent: &str, project: &str, model: &str, u: &Usage, cost: Option<f64>) {
        let r = self.db.lock().unwrap().execute(
            "INSERT INTO log (ts, agent_id, project, kind, model, input, output, cache_read, cache_write, cost)
             VALUES (?1, ?2, ?3, 'usage', ?4, ?5, ?6, ?7, ?8, ?9)",
            params![now(), agent, project, model, u.input as i64, u.output as i64, u.cache_read as i64, u.cache_write as i64, cost],
        );
        if let Err(e) = r {
            tracing::warn!("ledger: {e}");
        }
    }

    pub fn tool(&self, agent: &str, project: &str, tool: &str, subject: &str, is_error: bool) {
        let r = self.db.lock().unwrap().execute(
            "INSERT INTO log (ts, agent_id, project, kind, tool, subject, detail) VALUES (?1, ?2, ?3, 'tool', ?4, ?5, ?6)",
            params![now(), agent, project, tool, subject, if is_error { "error" } else { "ok" }],
        );
        if let Err(e) = r {
            tracing::warn!("ledger: {e}");
        }
    }

    pub fn decision(&self, agent: &str, project: &str, tool: &str, subject: &str, decision: &str) {
        let r = self.db.lock().unwrap().execute(
            "INSERT INTO log (ts, agent_id, project, kind, tool, subject, detail) VALUES (?1, ?2, ?3, 'decision', ?4, ?5, ?6)",
            params![now(), agent, project, tool, subject, decision],
        );
        if let Err(e) = r {
            tracing::warn!("ledger: {e}");
        }
    }

    pub fn spend_today(&self) -> f64 {
        let db = self.db.lock().unwrap();
        db.query_row(
            "SELECT COALESCE(SUM(cost), 0) FROM log WHERE kind='usage' AND ts >= ?1",
            params![start_of_today()],
            |r| r.get(0),
        )
        .unwrap_or(0.0)
    }

    /// How often each rule allowed or blocked a call (from the decision text).
    pub fn rule_hits(&self, rule: &str) -> u64 {
        let db = self.db.lock().unwrap();
        db.query_row(
            "SELECT COUNT(*) FROM log WHERE kind='decision' AND (detail = ?1 OR detail = ?2)",
            params![
                format!("allowed by rule {rule}"),
                format!("denied (blocked by rule {rule})")
            ],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n as u64)
        .unwrap_or(0)
    }

    pub fn summary(&self) -> LedgerSummary {
        let db = self.db.lock().unwrap();
        let today = start_of_today();
        let f = |sql: &str, p: &str| -> f64 {
            db.query_row(sql, params![p], |r| r.get(0)).unwrap_or(0.0)
        };
        let n = |sql: &str, p: &str| -> u64 {
            db.query_row(sql, params![p], |r| r.get::<_, i64>(0))
                .map(|v| v as u64)
                .unwrap_or(0)
        };
        let spend_today = f(
            "SELECT COALESCE(SUM(cost), 0) FROM log WHERE kind='usage' AND ts >= ?1",
            &today,
        );
        let spend_month = f(
            "SELECT COALESCE(SUM(cost), 0) FROM log WHERE kind='usage' AND ts >= ?1",
            &start_of_month(),
        );
        let model_calls_today = n(
            "SELECT COUNT(*) FROM log WHERE kind='usage' AND ts >= ?1 AND input > 0",
            &today,
        );
        let tool_calls_today = n(
            "SELECT COUNT(*) FROM log WHERE kind='tool' AND ts >= ?1",
            &today,
        );
        let denied_today = n(
            "SELECT COUNT(*) FROM log WHERE kind='decision' AND detail LIKE 'denied%' AND ts >= ?1",
            &today,
        );
        let mut asked_often = Vec::new();
        if let Ok(mut st) = db.prepare(
            "SELECT tool, subject, COUNT(*) AS c, COUNT(DISTINCT project) FROM log
             WHERE kind='decision' AND (detail = 'allowed once' OR detail = 'allowed for session') AND ts >= ?1
             GROUP BY tool, subject HAVING c >= 2 ORDER BY c DESC LIMIT 10",
        )
            && let Ok(rows) = st.query_map(params![since_days(7)], |r| {
                Ok(AskedOften {
                    tool: r.get(0)?,
                    subject: r.get(1)?,
                    count: r.get::<_, i64>(2)? as u64,
                    projects: r.get::<_, i64>(3)? as u64,
                })
            }) {
                asked_often = rows.flatten().collect();
            }
        LedgerSummary {
            spend_today,
            spend_month,
            model_calls_today,
            tool_calls_today,
            denied_today,
            tokens_today: 0,
            asked_often,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_summarizes() {
        let l = Ledger::in_memory().unwrap();
        l.usage(
            "a",
            "/p",
            "anthropic:x",
            &Usage {
                input: 1000,
                output: 10,
                ..Default::default()
            },
            Some(0.25),
        );
        l.usage(
            "b",
            "/p",
            "ollama:y",
            &Usage {
                input: 5,
                ..Default::default()
            },
            None,
        );
        l.tool("a", "/p", "shell", "cargo test", false);
        l.decision("a", "/p", "shell", "git status", "allowed once");
        l.decision("a", "/q", "shell", "git status", "allowed once");
        l.decision(
            "a",
            "/p",
            "shell",
            "cargo test",
            "allowed by rule shell:cargo test*",
        );
        l.decision(
            "a",
            "/p",
            "shell",
            "rm -rf x",
            "denied (blocked by rule shell:rm -rf*)",
        );
        let s = l.summary();
        assert!((s.spend_today - 0.25).abs() < 1e-9);
        assert_eq!(s.model_calls_today, 2);
        assert_eq!(s.tool_calls_today, 1);
        assert_eq!(s.denied_today, 1);
        assert_eq!(s.asked_often.len(), 1);
        assert_eq!((s.asked_often[0].count, s.asked_often[0].projects), (2, 2));
        assert_eq!(l.rule_hits("shell:cargo test*"), 1);
        assert_eq!(l.rule_hits("shell:rm -rf*"), 1);
    }
}
