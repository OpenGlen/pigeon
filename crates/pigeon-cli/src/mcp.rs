//! `pigeon mcp …`: manage MCP servers.

use std::path::Path;

use anyhow::{Result, anyhow, bail};
use pigeon_config::{Dirs, McpServerEntry};
use pigeon_mcp::config::{Transport, discover};
use pigeon_mcp::{Status, edit};

use crate::args::McpCmd;

/// The user's own edits to a project's settings don't end its trust.
fn editing<T>(dirs: &Dirs, cwd: &Path, project: bool, f: impl FnOnce() -> Result<T>) -> Result<T> {
    if project {
        pigeon_config::trust::keeping(dirs, cwd, f)
    } else {
        f()
    }
}

fn file(dirs: &Dirs, cwd: &Path, project: bool) -> std::path::PathBuf {
    if project {
        cwd.join(".pigeon/config.toml")
    } else {
        dirs.config_file()
    }
}

fn describe(t: &Transport) -> String {
    match t {
        Transport::Stdio { command, args, .. } => {
            format!("{command} {}", args.join(" ")).trim().to_string()
        }
        Transport::Http { url, oauth, .. } => {
            format!("{url}{}", if *oauth { " (OAuth)" } else { "" })
        }
        Transport::Sse { url } => format!("{url} (SSE, not supported)"),
    }
}

/// Open a URL in the default browser.
pub fn open_url(url: &str) -> bool {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(target_os = "windows")]
    let cmd = "explorer";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let cmd = "xdg-open";
    std::process::Command::new(cmd).arg(url).spawn().is_ok()
}

pub async fn run(cmd: &Option<McpCmd>, dirs: &Dirs, cwd: &Path) -> Result<i32> {
    match cmd.as_ref().unwrap_or(&McpCmd::List) {
        McpCmd::List => {
            let servers = discover(dirs, cwd);
            if servers.is_empty() {
                println!(
                    "No MCP servers. Add one with `pigeon mcp add NAME -- COMMAND` or `pigeon mcp add-preset playwright`."
                );
                return Ok(0);
            }
            let w = servers.iter().map(|s| s.name.len()).max().unwrap_or(0);
            for s in &servers {
                println!(
                    "{:w$}  {:<4} {:<22} {}",
                    s.name,
                    if s.enabled { "on" } else { "off" },
                    s.source.label(),
                    describe(&s.transport),
                    w = w
                );
            }
            println!("\n`pigeon mcp test NAME` connects and lists its tools.");
        }
        McpCmd::Add {
            name,
            url,
            headers,
            oauth,
            env,
            timeout,
            project,
            command,
        } => {
            let mut e = McpServerEntry {
                timeout: *timeout,
                ..Default::default()
            };
            match (url, command.split_first()) {
                (Some(u), None) => {
                    e.url = Some(u.clone());
                    e.oauth = oauth.then_some(true);
                    for h in headers {
                        let (k, v) = h
                            .split_once(':')
                            .ok_or_else(|| anyhow!("headers look like \"Name: value\""))?;
                        e.headers.insert(k.trim().into(), v.trim().into());
                    }
                }
                (None, Some((c, rest))) => {
                    e.command = Some(c.clone());
                    e.args = rest.to_vec();
                    for kv in env {
                        let (k, v) = kv
                            .split_once('=')
                            .ok_or_else(|| anyhow!("env looks like KEY=value"))?;
                        e.env.insert(k.into(), v.into());
                    }
                }
                _ => bail!("give either --url URL or `-- COMMAND ARGS…`"),
            }
            let f = file(dirs, cwd, *project);
            editing(dirs, cwd, *project, || edit::set_server(&f, name, &e))?;
            println!("Added {name} to {}.", f.display());
            if e.oauth == Some(true) {
                println!("Sign in with: pigeon mcp login {name}");
            } else {
                println!("Check it with: pigeon mcp test {name}");
            }
        }
        McpCmd::AddPreset {
            preset,
            headless,
            project,
        } => {
            let p = edit::presets(*headless)
                .into_iter()
                .find(|p| &p.id == preset)
                .ok_or_else(|| anyhow!("presets: playwright, chrome-devtools"))?;
            let f = file(dirs, cwd, *project);
            editing(dirs, cwd, *project, || {
                edit::set_server(&f, &p.id, &p.entry)
            })?;
            println!("Added {} ({}) to {}.", p.id, p.name, f.display());
            println!(
                "The first start downloads it with npx. Check it with: pigeon mcp test {}",
                p.id
            );
        }
        McpCmd::Remove { name, project } => {
            let f = file(dirs, cwd, *project);
            if editing(dirs, cwd, *project, || edit::remove_server(&f, name))? {
                println!("Removed {name}.");
            } else {
                bail!(
                    "{name} isn't in {} (servers from Claude Code can be turned off with `pigeon mcp disable {name}`)",
                    f.display()
                );
            }
        }
        McpCmd::Enable { name } | McpCmd::Disable { name } => {
            let on = matches!(cmd, Some(McpCmd::Enable { .. }));
            if !discover(dirs, cwd).iter().any(|s| &s.name == name) {
                bail!("no MCP server named {name}");
            }
            edit::set_enabled(&dirs.config_file(), name, on)?;
            println!(
                "{name} is {} for new agents.",
                if on { "on" } else { "off" }
            );
        }
        McpCmd::Test { name } => {
            println!("Connecting to {name}…");
            let r = pigeon_mcp::test_server(dirs, cwd, name).await?;
            match &r.status {
                Status::Ready {
                    tools,
                    prompts,
                    resources,
                } => {
                    println!("Ready: {tools} tools, {prompts} prompts, {resources} resources");
                    for (n, d, ro) in &r.tools {
                        println!(
                            "  {n}{}  {}",
                            if *ro { " (read-only)" } else { "" },
                            d.chars().take(80).collect::<String>()
                        );
                    }
                    for p in &r.prompts {
                        println!("  {p}");
                    }
                    for x in &r.resources {
                        println!("  {x}");
                    }
                }
                Status::NeedsAuth => println!("It needs a sign-in: pigeon mcp login {name}"),
                Status::Failed { error } => {
                    println!("Failed: {error}");
                    if !r.log.trim().is_empty() {
                        println!("\nServer log:\n{}", r.log);
                    }
                    return Ok(1);
                }
                other => println!("{other:?}"),
            }
        }
        McpCmd::Login { name } => {
            let s = discover(dirs, cwd)
                .into_iter()
                .find(|s| &s.name == name)
                .ok_or_else(|| anyhow!("no MCP server named {name}"))?;
            let Transport::Http { url, .. } = &s.transport else {
                bail!("{name} is a local server; it doesn't need a sign-in")
            };
            let login = pigeon_mcp::auth::login(
                name,
                &pigeon_mcp::config::expand(url),
                std::time::Duration::from_secs(300),
            )
            .await?;
            println!(
                "Opening your browser to sign in to {name}. If it doesn't open, visit:\n{}\n",
                login.url
            );
            open_url(&login.url);
            login.finish.await??;
            println!("Signed in to {name}. The token is in the system keychain.");
        }
        McpCmd::Logout { name } => {
            if pigeon_mcp::auth::logout(name) {
                println!("Signed out of {name}.");
            } else {
                println!("There was no sign-in for {name}.");
            }
        }
        McpCmd::Logs { name, lines } => {
            let t = pigeon_mcp::log_tail(dirs, name, *lines);
            if t.is_empty() {
                println!("No log for {name} yet.");
            } else {
                println!("{t}");
            }
        }
    }
    Ok(0)
}
