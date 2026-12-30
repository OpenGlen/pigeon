//! Which MCP servers to start: Pigeon's `[mcp.servers]` plus Claude Code's
//! `~/.claude.json` and `.mcp.json`, read-only.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pigeon_config::{Dirs, McpServerEntry};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Transport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        cwd: Option<String>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
        oauth: bool,
    },
    /// Claude Code's legacy SSE servers; rmcp 3.12 has no SSE client.
    Sse { url: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerSource {
    /// `<project>/.pigeon/config.toml`
    PigeonProject,
    /// Pigeon's global config.toml
    PigeonGlobal,
    /// `~/.claude.json`, this project's entry (Claude's "local" scope)
    ClaudeLocal,
    /// `<project>/.mcp.json`
    McpJson,
    /// `~/.claude.json`, top-level `mcpServers` (Claude's "user" scope)
    ClaudeUser,
}

impl ServerSource {
    pub fn label(&self) -> &'static str {
        match self {
            ServerSource::PigeonProject => "project",
            ServerSource::PigeonGlobal => "global",
            ServerSource::ClaudeLocal => "Claude (this project)",
            ServerSource::McpJson => ".mcp.json",
            ServerSource::ClaudeUser => "Claude (user)",
        }
    }
    /// Pigeon can edit only its own entries.
    pub fn editable(&self) -> bool {
        matches!(
            self,
            ServerSource::PigeonProject | ServerSource::PigeonGlobal
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub name: String,
    /// As written (before `${…}` expansion), for display and editing.
    pub transport: Transport,
    pub source: ServerSource,
    pub enabled: bool,
    /// Seconds a tool call may take.
    pub timeout: u64,
}

pub const DEFAULT_TIMEOUT: u64 = 120;

fn home() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf())
}

fn from_entry(e: &McpServerEntry) -> Option<Transport> {
    if let Some(cmd) = &e.command {
        return Some(Transport::Stdio {
            command: cmd.clone(),
            args: e.args.clone(),
            env: e.env.clone(),
            cwd: e.cwd.clone(),
        });
    }
    e.url.as_ref().map(|u| Transport::Http {
        url: u.clone(),
        headers: e.headers.clone(),
        oauth: e.oauth.unwrap_or(false),
    })
}

/// One entry of Claude Code's `mcpServers` object.
fn from_claude(v: &Value) -> Option<Transport> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
    let map = |k: &str| -> BTreeMap<String, String> {
        v.get(k)
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
            .unwrap_or_default()
    };
    match s("type").as_deref() {
        Some("sse") => Some(Transport::Sse { url: s("url")? }),
        Some("http") | Some("streamable-http") => Some(Transport::Http {
            url: s("url")?,
            headers: map("headers"),
            oauth: false,
        }),
        _ => {
            if let Some(command) = s("command") {
                let args = v
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                Some(Transport::Stdio {
                    command,
                    args,
                    env: map("env"),
                    cwd: s("cwd"),
                })
            } else {
                s("url").map(|url| Transport::Http {
                    url,
                    headers: map("headers"),
                    oauth: false,
                })
            }
        }
    }
}

fn claude_servers(obj: Option<&Value>) -> Vec<(String, Transport)> {
    // Sorted, so the result doesn't depend on serde_json's map ordering.
    let mut v: Vec<(String, Transport)> = obj
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| from_claude(v).map(|t| (k.clone(), t)))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

fn read_toml(path: &Path) -> Option<pigeon_config::Config> {
    path.is_file()
        .then(|| pigeon_config::read_file(path).ok())
        .flatten()
}

/// All servers for a project, highest priority first, one per name.
pub fn discover(dirs: &Dirs, cwd: &Path) -> Vec<ServerConfig> {
    discover_with_home(dirs, cwd, home().as_deref())
}

pub fn discover_with_home(dirs: &Dirs, cwd: &Path, home: Option<&Path>) -> Vec<ServerConfig> {
    let global = read_toml(&dirs.config_file()).unwrap_or_default();
    // Without trust a project can only switch servers off.
    let trusted = pigeon_config::trust::is_trusted(dirs, cwd);
    let mut project = read_toml(&cwd.join(".pigeon/config.toml")).unwrap_or_default();
    if !trusted {
        project = pigeon_config::trust::restrict(project);
    }
    let mut disabled = global.mcp.disabled.clone();
    disabled.extend(project.mcp.disabled.iter().cloned());

    let mut found: Vec<(String, Transport, ServerSource, Option<u64>)> = Vec::new();
    for (n, e) in &project.mcp.servers {
        if let Some(t) = from_entry(e) {
            found.push((n.clone(), t, ServerSource::PigeonProject, e.timeout));
        }
    }
    for (n, e) in &global.mcp.servers {
        if let Some(t) = from_entry(e) {
            found.push((n.clone(), t, ServerSource::PigeonGlobal, e.timeout));
        }
    }
    let use_claude = project
        .mcp
        .import_claude
        .or(global.mcp.import_claude)
        .unwrap_or(true);
    let home = home.filter(|_| use_claude);
    let claude: Option<Value> = home
        .map(|h| h.join(".claude.json"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok());
    if let Some(c) = &claude {
        // Claude's "local" scope: the entry for this folder (or the nearest parent).
        if let Some(projects) = c.get("projects").and_then(Value::as_object) {
            for a in cwd.ancestors() {
                if let Some(p) = projects.get(&a.display().to_string()) {
                    for (n, t) in claude_servers(p.get("mcpServers")) {
                        found.push((n, t, ServerSource::ClaudeLocal, None));
                    }
                    break;
                }
            }
        }
    }
    for a in cwd.ancestors().filter(|_| use_claude && trusted) {
        let f = a.join(".mcp.json");
        if let Ok(text) = std::fs::read_to_string(&f) {
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                for (n, t) in claude_servers(v.get("mcpServers")) {
                    found.push((n, t, ServerSource::McpJson, None));
                }
            }
            break;
        }
    }
    if let Some(c) = &claude {
        for (n, t) in claude_servers(c.get("mcpServers")) {
            found.push((n, t, ServerSource::ClaudeUser, None));
        }
    }
    let mut out: Vec<ServerConfig> = Vec::new();
    for (name, transport, source, timeout) in found {
        if out.iter().any(|s| s.name == name) {
            continue;
        }
        out.push(ServerConfig {
            enabled: !disabled.contains(&name),
            name,
            transport,
            source,
            timeout: timeout.unwrap_or(DEFAULT_TIMEOUT),
        });
    }
    out
}

/// Expand `${VAR}`, `${VAR:-default}` and `${keychain:name}` (secrets in the OS keychain).
pub fn expand(s: &str) -> String {
    expand_with(s, &|var| std::env::var(var).ok(), &|key| {
        pigeon_config::keys::keychain_get(key)
    })
}

pub fn expand_with(
    s: &str,
    env: &dyn Fn(&str) -> Option<String>,
    keychain: &dyn Fn(&str) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[i..]);
            return out;
        };
        let inner = &after[..end];
        let value = if let Some(key) = inner.strip_prefix("keychain:") {
            keychain(key).unwrap_or_default()
        } else if let Some((var, default)) = inner.split_once(":-") {
            env(var)
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| default.to_string())
        } else {
            env(inner).unwrap_or_default()
        };
        out.push_str(&value);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// `mcp__<server>__<tool>`, limited to the characters and length model APIs accept.
pub fn tool_name(server: &str, tool: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mut n = format!("mcp__{}__{}", clean(server), clean(tool));
    n.truncate(64);
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_variables() {
        let env = |v: &str| (v == "TOKEN").then(|| "abc".to_string());
        let kc = |k: &str| (k == "gh").then(|| "secret".to_string());
        assert_eq!(expand_with("Bearer ${TOKEN}", &env, &kc), "Bearer abc");
        assert_eq!(expand_with("${MISSING:-def}/x", &env, &kc), "def/x");
        assert_eq!(expand_with("${keychain:gh}", &env, &kc), "secret");
        assert_eq!(
            expand_with("a ${unterminated", &env, &kc),
            "a ${unterminated"
        );
        assert_eq!(tool_name("git hub", "get.issue"), "mcp__git_hub__get_issue");
    }

    #[test]
    fn discovery_and_priority() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let proj = home.join("work/app");
        std::fs::create_dir_all(proj.join(".pigeon")).unwrap();
        let dirs = Dirs {
            config: t.path().join("cfg"),
            data: t.path().join("d"),
            state: t.path().join("s"),
        };
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(
            dirs.config_file(),
            "[mcp]\ndisabled = [\"railway\"]\n[mcp.servers.docs]\nurl = \"https://docs.example/mcp\"\nheaders = { Authorization = \"Bearer ${keychain:docs}\" }\noauth = true\n[mcp.servers.shared]\ncommand = \"global-cmd\"\n",
        )
        .unwrap();
        std::fs::write(
            proj.join(".pigeon/config.toml"),
            "[mcp.servers.shared]\ncommand = \"project-cmd\"\ntimeout = 30\n",
        )
        .unwrap();
        std::fs::write(
            home.join(".claude.json"),
            serde_json::json!({
                "mcpServers": {
                    "railway": {"command": "npx", "args": ["railway-mcp"]},
                    "shared": {"command": "claude-cmd"},
                    "old": {"type": "sse", "url": "http://x/sse"}
                },
                "projects": {
                    proj.display().to_string(): {"mcpServers": {"gitnexus": {"command": "gitnexus", "args": ["mcp"], "env": {"A": "1"}}}}
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            proj.join(".mcp.json"),
            r#"{"mcpServers": {"web": {"type": "http", "url": "http://localhost:9/mcp"}}}"#,
        )
        .unwrap();
        // Without trust the project's servers aren't there; the user's own are.
        let s = discover_with_home(&dirs, &proj, Some(&home));
        assert!(!s.is_empty());
        assert!(s.iter().all(|x| !matches!(
            x.source,
            ServerSource::PigeonProject | ServerSource::McpJson
        )));
        let seen = pigeon_config::trust::fingerprint(&proj).unwrap();
        pigeon_config::trust::trust(&dirs, &proj, &seen).unwrap();
        let s = discover_with_home(&dirs, &proj, Some(&home));
        let summary: Vec<(&str, ServerSource, bool)> = s
            .iter()
            .map(|x| (x.name.as_str(), x.source, x.enabled))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("shared", ServerSource::PigeonProject, true),
                ("docs", ServerSource::PigeonGlobal, true),
                ("gitnexus", ServerSource::ClaudeLocal, true),
                ("web", ServerSource::McpJson, true),
                ("old", ServerSource::ClaudeUser, true),
                ("railway", ServerSource::ClaudeUser, false),
            ]
        );
        assert_eq!(s[0].timeout, 30);
        assert!(
            matches!(&s[0].transport, Transport::Stdio { command, .. } if command == "project-cmd")
        );
        assert!(matches!(
            &s[1].transport,
            Transport::Http { oauth: true, .. }
        ));
        assert!(matches!(&s[4].transport, Transport::Sse { .. }));
    }
}
