//! The usage log: one JSON line per model call in `<state>/usage/YYYY-MM-DD.jsonl`,
//! written by every Pigeon process (TUI, headless, pigeond). Daily budgets and
//! `pigeon usage` read it.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use pigeon_core::Usage;
use pigeon_core::budget::{UsageSink, weighted};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub ts: String,
    pub project: String,
    pub model: String,
    pub session: String,
    #[serde(flatten)]
    pub usage: Usage,
}

pub struct FileUsage {
    pub dir: PathBuf,
    pub project: String,
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

pub fn usage_dir(dirs: &crate::Dirs) -> PathBuf {
    dirs.state.join("usage")
}

fn read_day(dir: &Path, day: &str) -> Vec<Entry> {
    std::fs::read_to_string(dir.join(format!("{day}.jsonl")))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

impl FileUsage {
    pub fn new(dirs: &crate::Dirs, project: &Path) -> Self {
        Self {
            dir: usage_dir(dirs),
            project: project.display().to_string(),
        }
    }
}

impl UsageSink for FileUsage {
    fn record(&self, model: &str, session: &str, usage: &Usage) -> u64 {
        let e = Entry {
            ts: chrono::Local::now().to_rfc3339(),
            project: self.project.clone(),
            model: model.into(),
            session: session.into(),
            usage: usage.clone(),
        };
        if std::fs::create_dir_all(&self.dir).is_ok()
            && let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.dir.join(format!("{}.jsonl", today())))
            && let Ok(line) = serde_json::to_string(&e)
        {
            // One short append per call: whole lines even with several writers.
            let _ = f.write_all(format!("{line}\n").as_bytes());
        }
        self.today()
    }
    fn today(&self) -> u64 {
        read_day(&self.dir, &today())
            .iter()
            .map(|e| weighted(&e.usage))
            .sum()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Row {
    pub key: String,
    pub calls: u64,
    pub usage: Usage,
    /// Budget-weighted tokens.
    pub tokens: u64,
}

/// Usage of the last `days` days (today included), grouped by `day`,
/// `project`, `model` or `session`; most tokens first (days in order).
pub fn report(dir: &Path, days: u32, by: &str) -> Vec<Row> {
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();
    for back in 0..days.max(1) {
        let day = (chrono::Local::now() - chrono::Duration::days(back as i64))
            .format("%Y-%m-%d")
            .to_string();
        for e in read_day(dir, &day) {
            let key = match by {
                "project" => e.project.clone(),
                "model" => e.model.clone(),
                "session" | "agent" => e.session.clone(),
                _ => day.clone(),
            };
            let r = rows.entry(key.clone()).or_insert_with(|| Row {
                key,
                ..Default::default()
            });
            // Several usage events can belong to one call; count calls by output.
            if e.usage.output > 0 {
                r.calls += 1;
            }
            r.usage.add(&e.usage);
            r.tokens += weighted(&e.usage);
        }
    }
    let mut v: Vec<Row> = rows.into_values().collect();
    if by == "day" || by.is_empty() {
        v.sort_by(|a, b| a.key.cmp(&b.key));
    } else {
        v.sort_by_key(|r| std::cmp::Reverse(r.tokens));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_today_and_report() {
        let t = tempfile::tempdir().unwrap();
        let a = FileUsage {
            dir: t.path().to_path_buf(),
            project: "/p/a".into(),
        };
        let b = FileUsage {
            dir: t.path().to_path_buf(),
            project: "/p/b".into(),
        };
        let u = |i, o| Usage {
            input: i,
            output: o,
            cache_read: 0,
            cache_write: 0,
        };
        a.record("x:m1", "s1", &u(100, 10));
        a.record("x:m1", "s1", &u(200, 20));
        let total = b.record("x:m2", "s2", &u(50, 5));
        assert_eq!(total, 385, "both writers count towards today");
        assert_eq!(a.today(), 385);
        let by_project = report(t.path(), 7, "project");
        assert_eq!(by_project[0].key, "/p/a");
        assert_eq!((by_project[0].calls, by_project[0].tokens), (2, 330));
        let by_day = report(t.path(), 1, "day");
        assert_eq!(by_day.len(), 1);
        assert_eq!(by_day[0].tokens, 385);
        assert_eq!(report(t.path(), 7, "model").len(), 2);
    }
}
