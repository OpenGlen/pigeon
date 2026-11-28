//! Change Pigeon's own MCP settings in config.toml (comments are kept), and
//! the ready-made browser servers.

use std::path::Path;

use pigeon_config::McpServerEntry;
use serde::{Deserialize, Serialize};
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, Value};

fn load(file: &Path) -> anyhow::Result<DocumentMut> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    Ok(text.parse::<DocumentMut>()?)
}

fn save(file: &Path, doc: &DocumentMut) -> anyhow::Result<()> {
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(file, doc.to_string())?;
    Ok(())
}

fn table<'a>(parent: &'a mut Table, key: &str) -> anyhow::Result<&'a mut Table> {
    if !parent.contains_key(key) {
        let mut t = Table::new();
        t.set_implicit(true);
        parent.insert(key, Item::Table(t));
    }
    parent[key]
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("`{key}` in config.toml isn't a table"))
}

fn strings(v: &[String]) -> Value {
    Value::Array(v.iter().map(|s| s.as_str()).collect::<Array>())
}

fn map(m: &std::collections::BTreeMap<String, String>) -> Value {
    let mut t = InlineTable::new();
    for (k, v) in m {
        t.insert(k, v.as_str().into());
    }
    Value::InlineTable(t)
}

/// Add or replace `[mcp.servers.<name>]`.
pub fn set_server(file: &Path, name: &str, e: &McpServerEntry) -> anyhow::Result<()> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        anyhow::bail!("server names use letters, digits, - and _");
    }
    if e.command.is_none() == e.url.is_none() {
        anyhow::bail!("give either a command or a url");
    }
    let mut doc = load(file)?;
    let servers = table(table(doc.as_table_mut(), "mcp")?, "servers")?;
    let mut t = Table::new();
    if let Some(c) = &e.command {
        t["command"] = toml_edit::value(c.as_str());
        if !e.args.is_empty() {
            t["args"] = Item::Value(strings(&e.args));
        }
        if !e.env.is_empty() {
            t["env"] = Item::Value(map(&e.env));
        }
        if let Some(cwd) = &e.cwd {
            t["cwd"] = toml_edit::value(cwd.as_str());
        }
    }
    if let Some(u) = &e.url {
        t["url"] = toml_edit::value(u.as_str());
        if !e.headers.is_empty() {
            t["headers"] = Item::Value(map(&e.headers));
        }
        if e.oauth == Some(true) {
            t["oauth"] = toml_edit::value(true);
        }
    }
    if let Some(s) = e.timeout {
        t["timeout"] = toml_edit::value(s as i64);
    }
    servers.insert(name, Item::Table(t));
    save(file, &doc)
}

/// Remove `[mcp.servers.<name>]`; returns whether it was there.
pub fn remove_server(file: &Path, name: &str) -> anyhow::Result<bool> {
    let mut doc = load(file)?;
    let removed = doc
        .get_mut("mcp")
        .and_then(|m| m.get_mut("servers"))
        .and_then(Item::as_table_mut)
        .and_then(|t| t.remove(name))
        .is_some();
    if removed {
        save(file, &doc)?;
    }
    Ok(removed)
}

/// Switch any server (also Claude Code's) on or off via `[mcp] disabled`.
pub fn set_enabled(file: &Path, name: &str, enabled: bool) -> anyhow::Result<()> {
    let mut doc = load(file)?;
    let mcp = table(doc.as_table_mut(), "mcp")?;
    let mut list: Vec<String> = mcp
        .get("disabled")
        .and_then(Item::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    list.retain(|n| n != name);
    if !enabled {
        list.push(name.to_string());
    }
    mcp["disabled"] = Item::Value(strings(&list));
    save(file, &doc)
}

/// A ready-made server setup.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub entry: McpServerEntry,
}

/// Browser control. `--isolated` because every agent starts its own browser
/// and the default profile can only be used by one at a time.
pub fn presets(headless: bool) -> Vec<Preset> {
    let mk = |id: &str, name: &str, description: &str, pkg: &str| {
        let mut args = vec!["-y".to_string(), pkg.to_string(), "--isolated".to_string()];
        if headless {
            args.push("--headless".into());
        }
        Preset {
            id: id.into(),
            name: name.into(),
            description: description.into(),
            entry: McpServerEntry {
                command: Some("npx".into()),
                args,
                ..Default::default()
            },
        }
    };
    vec![
        mk(
            "playwright",
            "Playwright",
            "Browser automation: open pages, read them as text, click, fill forms, take screenshots (Microsoft's @playwright/mcp).",
            "@playwright/mcp@latest",
        ),
        mk(
            "chrome-devtools",
            "Chrome DevTools",
            "Drive Chrome with DevTools: console, network requests, performance traces, screenshots (Google's chrome-devtools-mcp).",
            "chrome-devtools-mcp@latest",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_keep_comments() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("config.toml");
        std::fs::write(&f, "# mine\nmodel = \"x\"\n").unwrap();
        let p = presets(true)
            .into_iter()
            .find(|p| p.id == "playwright")
            .unwrap();
        set_server(&f, "playwright", &p.entry).unwrap();
        let mut env = std::collections::BTreeMap::new();
        env.insert("TOKEN".into(), "${keychain:gh}".into());
        set_server(
            &f,
            "gh",
            &McpServerEntry {
                url: Some("https://api.example/mcp".into()),
                headers: env,
                oauth: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        set_enabled(&f, "railway", false).unwrap();
        let cfg = pigeon_config::read_file(&f).unwrap();
        assert_eq!(
            cfg.mcp.servers["playwright"].args,
            vec!["-y", "@playwright/mcp@latest", "--isolated", "--headless"]
        );
        assert_eq!(cfg.mcp.servers["gh"].oauth, Some(true));
        assert_eq!(cfg.mcp.disabled, vec!["railway"]);
        assert!(std::fs::read_to_string(&f).unwrap().starts_with("# mine\n"));
        set_enabled(&f, "railway", true).unwrap();
        assert!(remove_server(&f, "gh").unwrap());
        assert!(!remove_server(&f, "gh").unwrap());
        let cfg = pigeon_config::read_file(&f).unwrap();
        assert!(cfg.mcp.disabled.is_empty() && !cfg.mcp.servers.contains_key("gh"));
        assert!(set_server(&f, "bad name", &p.entry).is_err());
    }
}
