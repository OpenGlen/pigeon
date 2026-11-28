//! Add and remove permission rules in a config file, keeping its formatting.

use std::path::Path;

use anyhow::{Context, Result, bail};
use toml_edit::{Array, DocumentMut, Item, Table, value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Allow,
    Deny,
}

impl Effect {
    fn key(&self) -> &'static str {
        match self {
            Effect::Allow => "allow",
            Effect::Deny => "deny",
        }
    }
}

fn load(file: &Path) -> Result<DocumentMut> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    text.parse::<DocumentMut>()
        .with_context(|| format!("parsing {}", file.display()))
}

fn save(file: &Path, doc: &DocumentMut) -> Result<()> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(file, doc.to_string()).with_context(|| format!("writing {}", file.display()))
}

/// Add `rule` (e.g. `shell:cargo test*`) to `[permissions].allow|deny` in `file`.
/// Returns false if it was already there.
pub fn add_rule(file: &Path, effect: Effect, rule: &str) -> Result<bool> {
    let mut doc = load(file)?;
    if !doc.contains_key("permissions") {
        doc["permissions"] = Item::Table(Table::new());
    }
    let perms = doc["permissions"]
        .as_table_mut()
        .context("[permissions] is not a table")?;
    if !perms.contains_key(effect.key()) {
        perms[effect.key()] = value(Array::new());
    }
    let arr = perms[effect.key()]
        .as_array_mut()
        .context("permissions list is not an array")?;
    if arr.iter().any(|v| v.as_str() == Some(rule)) {
        return Ok(false);
    }
    arr.push(rule);
    save(file, &doc)?;
    Ok(true)
}

/// Remove `rule` from `[permissions].allow|deny`. Returns false if it wasn't there.
pub fn remove_rule(file: &Path, effect: Effect, rule: &str) -> Result<bool> {
    let mut doc = load(file)?;
    let Some(arr) = doc
        .get_mut("permissions")
        .and_then(|p| p.get_mut(effect.key()))
        .and_then(|a| a.as_array_mut())
    else {
        return Ok(false);
    };
    let before = arr.len();
    arr.retain(|v| v.as_str() != Some(rule));
    if arr.len() == before {
        return Ok(false);
    }
    save(file, &doc)?;
    Ok(true)
}

/// Set (or remove, with `None`) a top-level or `table.key` setting, keeping formatting.
pub fn set_setting(file: &Path, key: &str, value: Option<toml_edit::Value>) -> Result<()> {
    let mut doc = load(file)?;
    let (table, k) = match key.split_once('.') {
        Some((t, k)) => (Some(t), k),
        None => (None, key),
    };
    let target = match table {
        Some(t) => {
            if !doc.contains_key(t) {
                doc[t] = Item::Table(Table::new());
            }
            doc[t]
                .as_table_mut()
                .with_context(|| format!("[{t}] is not a table"))?
        }
        None => doc.as_table_mut(),
    };
    match value {
        Some(v) => {
            target[k] = Item::Value(v);
        }
        None => {
            // Comments written above the key belong to it in toml_edit; keep them.
            let prefix = target
                .key(k)
                .and_then(|key| key.leaf_decor().prefix())
                .and_then(|p| p.as_str())
                .map(String::from)
                .filter(|p| p.contains('#'));
            let keys: Vec<String> = target.iter().map(|(name, _)| name.to_string()).collect();
            let next = keys.iter().skip_while(|n| n.as_str() != k).nth(1).cloned();
            target.remove(k);
            if let Some(prefix) = prefix {
                match next.and_then(|n| target.key_mut(&n)) {
                    Some(mut key) => {
                        let old = key
                            .leaf_decor()
                            .prefix()
                            .and_then(|p| p.as_str())
                            .unwrap_or("")
                            .to_string();
                        key.leaf_decor_mut().set_prefix(format!("{prefix}{old}"));
                    }
                    None => {
                        let trailing = doc.trailing().as_str().unwrap_or("").to_string();
                        doc.set_trailing(format!("{trailing}{prefix}"));
                    }
                }
            }
        }
    }
    save(file, &doc)
}

/// Validate a rule string before saving it.
pub fn check_rule(rule: &str) -> Result<()> {
    let r = rule.trim();
    if r.is_empty() || r.starts_with(':') {
        bail!("a rule looks like `tool` or `tool:pattern`, e.g. `shell:cargo test*`");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_comments_and_deduplicates() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("config.toml");
        std::fs::write(&f, "# my settings\nmodel = \"x\" # inline\n").unwrap();
        assert!(add_rule(&f, Effect::Allow, "shell:cargo test*").unwrap());
        assert!(!add_rule(&f, Effect::Allow, "shell:cargo test*").unwrap());
        assert!(add_rule(&f, Effect::Deny, "shell:rm -rf*").unwrap());
        let t = std::fs::read_to_string(&f).unwrap();
        assert!(t.contains("# my settings") && t.contains("# inline"));
        let cfg: crate::Config = toml::from_str(&t).unwrap();
        assert_eq!(cfg.permissions.allow, vec!["shell:cargo test*"]);
        assert_eq!(cfg.permissions.deny, vec!["shell:rm -rf*"]);
        assert!(remove_rule(&f, Effect::Allow, "shell:cargo test*").unwrap());
        assert!(!remove_rule(&f, Effect::Allow, "nope").unwrap());
        set_setting(&f, "model", Some("ollama:x".into())).unwrap();
        set_setting(&f, "web_search.searxng_url", Some("http://s".into())).unwrap();
        let cfg: crate::Config = toml::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(cfg.model.as_deref(), Some("ollama:x"));
        assert_eq!(cfg.web_search.searxng_url.as_deref(), Some("http://s"));
        set_setting(&f, "model", None).unwrap();
        assert!(!std::fs::read_to_string(&f).unwrap().contains("ollama:x"));
        assert!(
            std::fs::read_to_string(&f)
                .unwrap()
                .contains("# my settings")
        );
    }
}
