//! Agent memory: facts the agent (or the user, with `#`) saves between
//! sessions. A folder per scope holds one Markdown file per memory and an
//! index, MEMORY.md, that goes into the system prompt.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

pub const INDEX: &str = "MEMORY.md";
/// Lines of each index loaded into the system prompt.
pub const INDEX_LINES: usize = 200;
pub const TYPES: &[&str] = &["user", "feedback", "project", "reference"];

#[derive(Clone, Debug, PartialEq)]
pub struct Memory {
    pub name: String,
    pub description: String,
    pub kind: String,
    pub body: String,
    pub path: PathBuf,
}

/// One memory folder (project or global).
#[derive(Clone, Debug)]
pub struct MemoryStore {
    pub dir: PathBuf,
    /// `project` or `global`, for messages.
    pub scope: String,
}

/// Names are file names: lowercase letters, digits and dashes.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
}

/// A name from free text: `Prefers tabs!` → `prefers-tabs`.
pub fn slug(text: &str) -> String {
    let mut s = String::new();
    for w in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(6)
    {
        if !s.is_empty() {
            s.push('-');
        }
        s.push_str(&w.to_lowercase());
    }
    let s: String = s
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
        .take(48)
        .collect();
    if s.is_empty() {
        "note".into()
    } else {
        s.trim_end_matches('-').to_string()
    }
}

fn parse(path: &Path, text: &str) -> Memory {
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let mut m = Memory {
        name,
        description: String::new(),
        kind: String::new(),
        body: text.trim().to_string(),
        path: path.to_path_buf(),
    };
    if let Some(rest) = text.strip_prefix("---\n")
        && let Some(end) = rest.find("\n---")
    {
        for line in rest[..end].lines() {
            if let Some((k, v)) = line.split_once(':') {
                let v = v.trim().trim_matches('"').to_string();
                match k.trim() {
                    "name" if !v.is_empty() => m.name = v,
                    "description" => m.description = v,
                    "type" => m.kind = v,
                    _ => {}
                }
            }
        }
        m.body = rest[end + 4..].trim().to_string();
    }
    m
}

impl MemoryStore {
    pub fn new(dir: PathBuf, scope: &str) -> Self {
        Self {
            dir,
            scope: scope.into(),
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.md"))
    }

    /// The index text (first lines), if any.
    pub fn index(&self) -> Option<String> {
        let t = std::fs::read_to_string(self.dir.join(INDEX)).ok()?;
        let lines: Vec<&str> = t.lines().take(INDEX_LINES).collect();
        let s = lines.join("\n");
        (!s.trim().is_empty()).then_some(s)
    }

    pub fn list(&self) -> Vec<Memory> {
        let mut out: Vec<Memory> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension().is_some_and(|x| x == "md")
                    && p.file_name().is_some_and(|n| n != INDEX)
            })
            .filter_map(|p| std::fs::read_to_string(&p).ok().map(|t| parse(&p, &t)))
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn get(&self, name: &str) -> Option<Memory> {
        let p = self.file(name);
        std::fs::read_to_string(&p).ok().map(|t| parse(&p, &t))
    }

    /// Create or replace a memory and keep the index in step.
    pub fn save(&self, name: &str, description: &str, kind: &str, body: &str) -> Result<PathBuf> {
        if !valid_name(name) {
            bail!("memory names use lowercase letters, digits and dashes (got '{name}')");
        }
        if !TYPES.contains(&kind) {
            bail!("type must be one of {}", TYPES.join(", "));
        }
        let description = description.replace('\n', " ");
        if description.trim().is_empty() || body.trim().is_empty() {
            bail!("a memory needs a description and content");
        }
        std::fs::create_dir_all(&self.dir)?;
        let path = self.file(name);
        std::fs::write(
            &path,
            format!(
                "---\nname: {name}\ndescription: {}\ntype: {kind}\n---\n\n{}\n",
                description.trim(),
                body.trim()
            ),
        )?;
        self.reindex(name, Some(description.trim()))?;
        Ok(path)
    }

    pub fn delete(&self, name: &str) -> Result<()> {
        let p = self.file(name);
        if !p.exists() {
            bail!("there's no {} memory named '{name}'", self.scope);
        }
        std::fs::remove_file(p)?;
        self.reindex(name, None)
    }

    /// Replace (or remove) the index line for `name`; other lines are kept as written.
    fn reindex(&self, name: &str, description: Option<&str>) -> Result<()> {
        let path = self.dir.join(INDEX);
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let link = format!("({name}.md)");
        let mut lines: Vec<String> = old
            .lines()
            .filter(|l| !l.contains(&link))
            .map(String::from)
            .collect();
        if let Some(d) = description {
            lines.push(format!("- [{name}]({name}.md) — {d}"));
        }
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        if lines.is_empty() {
            let _ = std::fs::remove_file(&path);
            return Ok(());
        }
        std::fs::write(&path, lines.join("\n") + "\n")?;
        Ok(())
    }
}

/// The system prompt section: how to use memory, and both indexes.
pub fn prompt_section(stores: &[MemoryStore]) -> String {
    let mut s = String::from(
        "\n# Memory\nYou have persistent memory across sessions (the `memory` tool). Each memory is one fact in its own file; the indexes below list them. \
Read a memory with the tool when it looks relevant.\n\
Save a memory when you learn something worth knowing next time that isn't in the code or the instruction files: the user's preferences and role (type user), \
corrections or confirmed ways of working with the reason (feedback), ongoing goals, decisions and deadlines (project), or where to find things outside the repo (reference). \
Don't save what the code, git history or this conversation already records, and don't save secrets. Update or delete memories that turn out to be wrong.\n",
    );
    for st in stores {
        match st.index() {
            Some(idx) => s.push_str(&format!(
                "\n## {} memory ({})\n{}\n",
                st.scope,
                st.dir.display(),
                idx
            )),
            None => s.push_str(&format!(
                "\n## {} memory ({})\n(empty)\n",
                st.scope,
                st.dir.display()
            )),
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_list_update_delete() {
        let t = tempfile::tempdir().unwrap();
        let st = MemoryStore::new(t.path().join("m"), "project");
        assert!(st.index().is_none());
        st.save(
            "prefers-tabs",
            "Uses tabs, not spaces",
            "user",
            "Indent with tabs.",
        )
        .unwrap();
        st.save(
            "deploy-day",
            "Deploys on Fridays",
            "project",
            "Deploys happen Friday 5pm.",
        )
        .unwrap();
        let idx = st.index().unwrap();
        assert!(
            idx.contains("- [prefers-tabs](prefers-tabs.md) — Uses tabs, not spaces"),
            "{idx}"
        );
        assert_eq!(st.list().len(), 2);
        let m = st.get("deploy-day").unwrap();
        assert_eq!(
            (m.kind.as_str(), m.body.as_str()),
            ("project", "Deploys happen Friday 5pm.")
        );
        // Update replaces the index line.
        st.save(
            "deploy-day",
            "Deploys on Thursdays",
            "project",
            "Thursday now.",
        )
        .unwrap();
        let idx = st.index().unwrap();
        assert_eq!(idx.matches("deploy-day.md").count(), 1);
        assert!(idx.contains("Thursdays"));
        st.delete("deploy-day").unwrap();
        assert!(!st.index().unwrap().contains("deploy-day"));
        st.delete("prefers-tabs").unwrap();
        assert!(st.index().is_none(), "empty index removed");
        assert!(st.delete("nope").is_err());
        assert!(st.save("Bad Name", "d", "user", "b").is_err());
        assert!(st.save("ok", "d", "nonsense", "b").is_err());
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Prefers tabs, not spaces!"), "prefers-tabs-not-spaces");
        assert_eq!(slug("!!!"), "note");
        assert!(valid_name(&slug("Ünïcode words here")));
    }

    #[test]
    fn prompt_lists_indexes() {
        let t = tempfile::tempdir().unwrap();
        let p = MemoryStore::new(t.path().join("p"), "project");
        let g = MemoryStore::new(t.path().join("g"), "global");
        g.save("name", "The user's name is Sam", "user", "Sam.")
            .unwrap();
        let s = prompt_section(&[p, g]);
        assert!(s.contains("## project memory") && s.contains("(empty)"));
        assert!(s.contains("The user's name is Sam"));
    }
}
