use std::io::{IsTerminal, Write};
use std::path::Path;

use anyhow::{Result, bail};
use pigeon_config::{Dirs, Runtime, keys};
use pigeon_core::session;

pub fn login(provider: &str) -> Result<()> {
    if pigeon_providers::presets::preset(provider).is_none() {
        eprintln!(
            "note: '{provider}' is not a built-in provider; the key is saved under that name for [providers.{provider}]."
        );
    } else if !keys::needs_key(provider) {
        println!("{provider} does not need an API key.");
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        bail!("`pigeon login` needs a terminal to read the key without echoing it");
    }
    let key = rpassword::prompt_password(format!("API key for {provider} (input hidden): "))?;
    let key = key.trim();
    if key.is_empty() {
        bail!("no key entered");
    }
    keys::keychain_set(provider, key)?;
    println!("Saved the {provider} key in the OS keychain.");
    let env = keys::env_vars(provider, None);
    if let Some(v) = env.iter().find(|v| std::env::var_os(v).is_some()) {
        println!("Note: {v} is set and takes precedence over the keychain.");
    }
    Ok(())
}

pub fn logout(provider: &str) -> Result<()> {
    if keys::keychain_delete(provider)? {
        println!("Removed the {provider} key from the OS keychain.");
    } else {
        println!("No {provider} key was stored in the OS keychain.");
    }
    Ok(())
}

pub fn config(dirs: &Dirs, cwd: &Path) -> Result<()> {
    let loaded = pigeon_config::load(dirs, cwd)?;
    println!("# config files (later wins)");
    println!(
        "#   global:  {}{}",
        dirs.config_file().display(),
        if dirs.config_file().exists() {
            ""
        } else {
            "  (not present)"
        }
    );
    let proj = cwd.join(".pigeon/config.toml");
    println!(
        "#   project: {}{}",
        proj.display(),
        if proj.exists() { "" } else { "  (not present)" }
    );
    println!("# sessions:  {}", dirs.sessions_for(cwd).display());
    println!("# logs:      {}", dirs.logs().display());
    println!("\n# keys");
    for name in pigeon_config::provider_names(&loaded.config) {
        let custom = loaded
            .config
            .providers
            .get(&name)
            .and_then(|p| p.key_env.clone());
        let status = match keys::find(&name, custom.as_deref()) {
            Some((_, src)) => format!("found ({src})"),
            None if !keys::needs_key(&name) => "not needed".into(),
            None => "missing".into(),
        };
        println!("#   {name:<14} {status}");
    }
    println!("\n# merged configuration");
    print!("{}", toml::to_string_pretty(&loaded.config)?);
    Ok(())
}

pub async fn doctor(dirs: &Dirs, cwd: &Path) -> Result<()> {
    let ok = |s: &str| format!("\x1b[32m✓\x1b[0m {s}");
    let bad = |s: &str| format!("\x1b[31m✗\x1b[0m {s}");
    let warn = |s: &str| format!("\x1b[33m!\x1b[0m {s}");
    println!("Pigeon {}\n", env!("CARGO_PKG_VERSION"));
    let loaded = match pigeon_config::load(dirs, cwd) {
        Ok(l) => {
            println!(
                "{}",
                ok(&format!("config: {} file(s) loaded", l.files.len()))
            );
            l
        }
        Err(e) => {
            println!("{}", bad(&format!("config: {e:#}")));
            return Ok(());
        }
    };
    let cfg = loaded.config.clone();
    match &cfg.model {
        Some(m) => match pigeon_config::resolve_model(&cfg, m) {
            Ok(_) => println!("{}", ok(&format!("model: {m}"))),
            Err(e) => println!("{}", bad(&format!("model {m}: {e:#}"))),
        },
        None => println!(
            "{}",
            warn(
                "model: not set in config (Pigeon picks Anthropic if a key exists, else a local Ollama model)"
            )
        ),
    }
    let exe = pigeon_tools::HostExecutor::new();
    println!("{}", ok(&format!("shell: {}", exe.shell_name())));
    let files = pigeon_config::instruction_files(dirs, cwd);
    println!(
        "{}",
        ok(&format!(
            "instruction files: {}",
            if files.is_empty() {
                "none".into()
            } else {
                files
                    .iter()
                    .map(|f| f.path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ))
    );

    println!("\nProviders");
    let rt = Runtime::new(cfg.clone(), dirs.clone());
    for e in rt.catalog().await {
        let key = match (&e.key, e.needs_key) {
            (Some(src), _) => format!("key: {src}"),
            (None, false) => "no key needed".into(),
            (None, true) => "no key".into(),
        };
        match &e.models {
            Ok(m) => println!(
                "  {}",
                ok(&format!(
                    "{:<13} {key} · {} models · {}",
                    e.label,
                    m.len(),
                    e.base_url
                ))
            ),
            Err(err) if e.needs_key && e.key.is_none() => {
                println!("  {}", warn(&format!("{:<13} {err}", e.label)))
            }
            Err(err) => println!("  {}", bad(&format!("{:<13} {key} · {err}", e.label))),
        }
    }

    println!("\nWeb search");
    match &cfg.web_search.searxng_url {
        None => println!(
            "  {}",
            warn("SearXNG not configured: set [web_search] searxng_url in config.toml")
        ),
        Some(u) => {
            let url = format!("{}/search", u.trim_end_matches('/'));
            let r = rt
                .http
                .get(&url)
                .query(&[("q", "pigeon"), ("format", "json")])
                .timeout(std::time::Duration::from_secs(8))
                .send()
                .await;
            match r {
                Ok(r) if r.status().is_success() => {
                    println!("  {}", ok(&format!("SearXNG reachable at {u}")))
                }
                Ok(r) if r.status().as_u16() == 403 => println!(
                    "  {}",
                    bad(&format!(
                        "SearXNG at {u} returned 403: enable the json format in its settings.yml"
                    ))
                ),
                Ok(r) => println!(
                    "  {}",
                    bad(&format!("SearXNG at {u} returned HTTP {}", r.status()))
                ),
                Err(e) => println!("  {}", bad(&format!("SearXNG at {u}: {e}"))),
            }
        }
    }
    println!("\nPaths");
    println!("  config   {}", dirs.config_file().display());
    println!("  sessions {}", dirs.sessions_for(cwd).display());
    println!("  logs     {}", dirs.logs().display());
    let _ = std::io::stdout().flush();
    Ok(())
}

pub fn sessions(dirs: &Dirs, cwd: &Path) -> Result<()> {
    let list = session::list_sessions(&dirs.sessions_for(cwd));
    if list.is_empty() {
        println!("No sessions in this directory yet.");
        return Ok(());
    }
    for s in list {
        let when: chrono_like::Ago = s.modified.into();
        println!(
            "{}  {:<12} {:>3} turns  {:<32} {}",
            &s.id[..13.min(s.id.len())],
            when.to_string(),
            s.turns,
            s.model,
            s.title.chars().take(60).collect::<String>()
        );
    }
    Ok(())
}

pub fn inspect(dirs: &Dirs, cwd: &Path, id: &str) -> Result<()> {
    let p = crate::setup::find_session(dirs, cwd, id)?;
    print!("{}", session::timeline(&p)?);
    let http = p.with_extension("http");
    if http.is_dir() {
        println!("\nraw HTTP capture: {}", http.display());
    }
    Ok(())
}

mod chrono_like {
    use std::time::SystemTime;
    pub struct Ago(pub SystemTime);
    impl From<SystemTime> for Ago {
        fn from(t: SystemTime) -> Self {
            Ago(t)
        }
    }
    impl std::fmt::Display for Ago {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let secs = SystemTime::now()
                .duration_since(self.0)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            match secs {
                0..60 => write!(f, "just now"),
                60..3600 => write!(f, "{} min ago", secs / 60),
                3600..86400 => write!(f, "{} h ago", secs / 3600),
                _ => write!(f, "{} days ago", secs / 86400),
            }
        }
    }
}

pub fn usage(dirs: &Dirs, by: &str, days: u32) -> Result<()> {
    use pigeon_core::budget::human;
    if !["day", "project", "model", "session", "agent"].contains(&by) {
        anyhow::bail!("--by is day, project, model or session");
    }
    let rows = pigeon_config::usage::report(&pigeon_config::usage::usage_dir(dirs), days, by);
    if rows.is_empty() {
        println!("No usage in the last {days} day(s).");
        return Ok(());
    }
    let max = rows.iter().map(|r| r.tokens).max().unwrap_or(1).max(1);
    let width = rows
        .iter()
        .map(|r| r.key.chars().count())
        .max()
        .unwrap_or(10)
        .min(48);
    println!(
        "{:<width$}  {:>8}  {:>8}  {:>8}  {:>6}  {:>5}",
        by, "tokens", "input", "output", "cached", "calls"
    );
    for r in &rows {
        let input = r.usage.input + r.usage.cache_read + r.usage.cache_write;
        let cached = (r.usage.cache_read * 100).checked_div(input).unwrap_or(0);
        let key: String = r
            .key
            .chars()
            .rev()
            .take(width)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let bar = "█".repeat(((r.tokens * 20) / max) as usize);
        println!(
            "{key:<width$}  {:>8}  {:>8}  {:>8}  {:>5}%  {:>5}  {bar}",
            human(r.tokens),
            human(input),
            human(r.usage.output),
            cached,
            r.calls
        );
    }
    let total: u64 = rows.iter().map(|r| r.tokens).sum();
    println!("total {} tokens (cache reads count a tenth)", human(total));
    Ok(())
}

pub async fn hooks(dirs: &Dirs, cwd: &Path, cmd: &Option<crate::args::HooksCmd>) -> Result<i32> {
    use crate::args::HooksCmd;
    use pigeon_core::hooks::Hooks;
    let cfg = pigeon_config::load(dirs, cwd)?.config;
    let import = cfg.hooks.import_claude.unwrap_or(false);
    match cmd.as_ref().unwrap_or(&HooksCmd::List) {
        HooksCmd::List => {
            let set = pigeon_hooks::HookSet::load(dirs, cwd, import);
            if set.entries.is_empty() && set.untrusted.is_empty() {
                println!(
                    "No hooks. Add them under [[hooks.<Event>]] in {} (Claude Code's format).",
                    dirs.config_file().display()
                );
            }
            for (e, trusted) in set
                .entries
                .iter()
                .map(|e| (e, true))
                .chain(set.untrusted.iter().map(|e| (e, false)))
            {
                println!(
                    "{:<17} {:<18} {}{}\n{:<17} from {}",
                    e.event,
                    e.matcher.clone().unwrap_or_else(|| "(all)".into()),
                    e.command,
                    if trusted {
                        ""
                    } else {
                        "   [not trusted: run `pigeon hooks trust`]"
                    },
                    "",
                    e.source.path().display()
                );
            }
            for p in &set.problems {
                println!("problem: {p}");
            }
            if !import {
                println!(
                    "Claude Code's settings.json hooks are not used; set `[hooks] import_claude = true` to run them too."
                );
            }
        }
        HooksCmd::Trust => {
            let n = pigeon_hooks::HookSet::trust(dirs, cwd, import)?;
            println!(
                "Trusted {n} hook(s) of {}. Pigeon asks again if they change.",
                cwd.display()
            );
        }
        HooksCmd::Test { event, tool, input } => {
            let set = pigeon_hooks::HookSet::load(dirs, cwd, import);
            let mut payload = serde_json::json!({
                "session_id": "test", "transcript_path": "", "cwd": cwd.display().to_string(),
                "permission_mode": "default", "hook_event_name": event,
            });
            if let Some(t) = tool {
                payload["tool_name"] = serde_json::json!(t);
                payload["tool_input"] = input
                    .as_deref()
                    .map(|i| serde_json::from_str(i).unwrap_or(serde_json::json!({"command": i})))
                    .unwrap_or(serde_json::json!({}));
            } else if let Some(i) = input {
                payload["prompt"] = serde_json::json!(i);
            }
            if !set.has(event, tool.as_deref()) {
                println!(
                    "No trusted hooks for {event}{}.",
                    tool.as_ref().map(|t| format!(" ({t})")).unwrap_or_default()
                );
                return Ok(1);
            }
            let o = set.run(event, tool.as_deref(), payload).await;
            for r in &o.ran {
                println!(
                    "$ {}  (exit {}, {} ms)",
                    r.command,
                    r.exit_code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "-".into()),
                    r.ms
                );
                if !r.stdout.trim().is_empty() {
                    println!("  stdout: {}", r.stdout.trim());
                }
                if !r.stderr.trim().is_empty() {
                    println!("  stderr: {}", r.stderr.trim());
                }
            }
            println!(
                "result: block={:?} permission={:?} stop={:?} context={:?}",
                o.block,
                o.permission,
                o.stop,
                o.context_text()
            );
        }
    }
    Ok(0)
}

pub fn memory(dirs: &Dirs, cwd: &Path, cmd: &Option<crate::args::MemoryCmd>) -> Result<()> {
    use crate::args::MemoryCmd;
    let (project, global) = pigeon_config::memory_stores(dirs, cwd);
    let pick = |g: bool| if g { &global } else { &project };
    match cmd.as_ref().unwrap_or(&MemoryCmd::List) {
        MemoryCmd::List => {
            for st in [&project, &global] {
                let all = st.list();
                println!(
                    "{} memory — {} ({} saved)",
                    st.scope,
                    st.dir.display(),
                    all.len()
                );
                for m in all {
                    println!("  {:<28} {:<9} {}", m.name, m.kind, m.description);
                }
            }
        }
        MemoryCmd::Show { name, global } => match pick(*global).get(name) {
            Some(m) => println!("{} ({}) — {}\n\n{}", m.name, m.kind, m.description, m.body),
            None => anyhow::bail!("no {} memory named '{name}'", pick(*global).scope),
        },
        MemoryCmd::Add { text, global } => {
            let st = pick(*global);
            let name = pigeon_core::memory::slug(text);
            let desc: String = text.chars().take(120).collect();
            st.save(&name, &desc, if *global { "user" } else { "project" }, text)?;
            println!("Saved to {} memory as '{name}'.", st.scope);
        }
        MemoryCmd::Rm { name, global } => {
            pick(*global).delete(name)?;
            println!("Deleted.");
        }
    }
    Ok(())
}

pub fn skills(dirs: &Dirs, cwd: &Path, cmd: &Option<crate::args::SkillsCmd>) -> Result<()> {
    use crate::args::SkillsCmd;
    let cfg = pigeon_config::load(dirs, cwd)?.config;
    let list = pigeon_config::skills::discover(dirs, cwd, &cfg.skills.disabled);
    match cmd.as_ref().unwrap_or(&SkillsCmd::List) {
        SkillsCmd::List => {
            if list.is_empty() {
                println!(
                    "No skills found. Put <name>/SKILL.md in {} or ~/.claude/skills.",
                    dirs.config.join("skills").display()
                );
                return Ok(());
            }
            let w = list.iter().map(|s| s.name.len()).max().unwrap_or(0);
            for s in &list {
                let d: String = s.description.chars().take(90).collect();
                println!(
                    "{:w$}  {}{:<18}  {}",
                    s.name,
                    if s.enabled { "" } else { "(off) " },
                    s.source.label(),
                    d,
                    w = w
                );
            }
            println!("\nStart one with /name in the TUI. `pigeon skills show <name>` prints it.");
        }
        SkillsCmd::Show { name } => {
            let s = list
                .iter()
                .find(|s| &s.name == name)
                .ok_or_else(|| anyhow::anyhow!("no skill named {name}"))?;
            println!("{} ({})\n{}\n", s.name, s.path.display(), s.description);
            println!("{}", s.body()?);
        }
        SkillsCmd::Disable { name } | SkillsCmd::Enable { name } => {
            let off = matches!(cmd, Some(SkillsCmd::Disable { .. }));
            if !list.iter().any(|s| &s.name == name) {
                anyhow::bail!("no skill named {name}");
            }
            pigeon_config::skills::set_enabled(dirs, name, !off)?;
            println!("{name} is now {}.", if off { "off" } else { "on" });
        }
    }
    Ok(())
}

pub fn subagents(dirs: &Dirs, cwd: &Path) -> Result<()> {
    let cfg = pigeon_config::load(dirs, cwd)?.config;
    let defs = pigeon_config::subagents::discover(dirs, cwd, &cfg.subagents.models);
    for d in &defs {
        let tools = match &d.tools {
            None => "same tools as the agent".to_string(),
            Some(t) => t.join(", "),
        };
        println!("{}  ({})", d.name, d.source.label());
        if !d.description.is_empty() {
            println!("  {}", d.description);
        }
        println!(
            "  model: {}",
            d.model.as_deref().unwrap_or("same as the agent")
        );
        println!("  tools: {tools}");
        if let Some(p) = &d.path {
            println!("  file:  {}", p.display());
        }
        println!();
    }
    println!(
        "Add your own as <name>.md in {} or .pigeon/agents (Claude Code's .claude/agents files work too).\nSet a model per sub-agent in config.toml: [subagents.models] explore = \"ollama:qwen3:8b\"",
        dirs.config.join("agents").display()
    );
    Ok(())
}

pub fn lsp(cmd: &Option<crate::args::LspCmd>, dirs: &Dirs, cwd: &Path) -> Result<()> {
    use crate::args::LspCmd;
    let cfg = pigeon_config::load(dirs, cwd)?.config;
    let specs = pigeon_lsp::hub::specs(&cfg.lsp);
    match cmd.as_ref().unwrap_or(&LspCmd::Status) {
        LspCmd::Status => {
            if cfg.lsp.enabled == Some(false) {
                println!("Language servers are turned off ([lsp] enabled = false).");
            }
            for s in &specs {
                let exts: Vec<&str> = s.extensions.keys().map(String::as_str).collect();
                let installed = pigeon_lsp::hub::installed(s);
                println!(
                    "{:<14} {:<10} {}",
                    s.name,
                    if installed { "installed" } else { "missing" },
                    exts.join(" ")
                );
                if !installed {
                    match (&s.install, &s.install_note) {
                        (Some(c), _) => {
                            println!("{:<14} install: pigeon lsp install {}   ({c})", "", s.name)
                        }
                        (None, Some(n)) => println!("{:<14} {n}", ""),
                        _ => {}
                    }
                }
            }
            println!(
                "\nAdd or change servers under [lsp.servers.NAME] in config.toml (command, args, extensions)."
            );
        }
        LspCmd::Install { name } => {
            let s = specs.iter().find(|s| &s.name == name).ok_or_else(|| {
                anyhow::anyhow!("no language server named {name} (`pigeon lsp status`)")
            })?;
            if pigeon_lsp::hub::installed(s) {
                println!("{name} is already installed.");
                return Ok(());
            }
            let Some(c) = &s.install else {
                anyhow::bail!(
                    "{}",
                    s.install_note
                        .clone()
                        .unwrap_or_else(|| format!("Pigeon doesn't know how to install {name}"))
                );
            };
            if !pigeon_lsp::install::allowed(c) {
                anyhow::bail!("refusing to run an install command that needs administrator rights");
            }
            print!("Install {name} with `{c}`? [y/N] ");
            use std::io::Write;
            let _ = std::io::stdout().flush();
            let mut a = String::new();
            std::io::stdin().read_line(&mut a)?;
            if !a.trim().eq_ignore_ascii_case("y") {
                println!("Not installed.");
                return Ok(());
            }
            let status = if cfg!(windows) {
                std::process::Command::new("cmd").args(["/C", c]).status()?
            } else {
                std::process::Command::new("sh").args(["-c", c]).status()?
            };
            if !status.success() {
                anyhow::bail!("`{c}` failed");
            }
            println!("Installed {name}.");
        }
    }
    Ok(())
}

pub fn trust(dirs: &Dirs, cwd: &Path, show: bool, revoke: bool) -> Result<i32> {
    use pigeon_config::trust as t;
    if revoke {
        println!(
            "{}",
            if t::revoke(dirs, cwd)? {
                "This project's settings aren't trusted any more."
            } else {
                "This project's settings weren't trusted."
            }
        );
        return Ok(0);
    }
    let Some(seen) = t::fingerprint(cwd) else {
        println!("This project has no settings of its own to trust.");
        return Ok(0);
    };
    println!("{} asks for:", cwd.display());
    for w in t::wants(cwd) {
        println!("  {w}");
    }
    if t::is_trusted(dirs, cwd) {
        println!("It's trusted. Changing these files ends that.");
        return Ok(0);
    }
    if show {
        println!(
            "It isn't trusted: only its deny rules and switched-off skills and servers count."
        );
        return Ok(0);
    }
    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        print!("Trust these settings? [y/N] ");
        std::io::Write::flush(&mut std::io::stdout())?;
        let mut a = String::new();
        std::io::stdin().read_line(&mut a)?;
        if !matches!(a.trim().to_lowercase().as_str(), "y" | "yes") {
            println!("Not trusted.");
            return Ok(1);
        }
    }
    t::trust(dirs, cwd, &seen)?;
    println!("Trusted. New sessions here use them; changing the files ends the trust.");
    Ok(0)
}
