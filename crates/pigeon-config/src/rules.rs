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
    }
}
