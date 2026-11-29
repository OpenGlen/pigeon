//! Builds the agent from config + command line, shared by headless and TUI.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use pigeon_config::{Dirs, NoProvider, Runtime};
use pigeon_core::prompt::{EnvInfo, build_system_prompt};
use pigeon_core::session::{self, SessionWriter};
use pigeon_core::{Agent, AgentConfig, AgentEvent, Effort, Mode, PermissionState, ToolCtx};
use pigeon_tools::HostExecutor;
use tokio::sync::mpsc;

use crate::args::Args;

pub struct Built {
    pub agent: Agent,
    /// The agent's MCP servers, if any are configured.
    pub mcp: Option<pigeon_mcp::McpHub>,
    pub events: mpsc::UnboundedReceiver<AgentEvent>,
    pub runtime: Arc<Runtime>,
    /// True when no model could be chosen; the TUI opens the picker.
    pub needs_model: bool,
    pub resumed: bool,
}

pub fn find_session(dirs: &Dirs, cwd: &Path, id: &str) -> Result<PathBuf> {
    let p = PathBuf::from(id);
    if p.is_file() {
        return Ok(p);
    }
    let here = session::list_sessions(&dirs.sessions_for(cwd));
    if let Some(s) = here.iter().find(|s| s.id.starts_with(id)) {
        return Ok(s.path.clone());
    }
    // Look in every project.
    let root = dirs.data.join("sessions");
    if let Ok(rd) = std::fs::read_dir(&root) {
        for d in rd.flatten() {
            if let Some(s) = session::list_sessions(&d.path())
                .into_iter()
                .find(|s| s.id.starts_with(id))
            {
                return Ok(s.path);
            }
        }
    }
    bail!("no session matches '{id}'. `pigeon sessions` lists them.")
}

pub async fn build(args: &Args, dirs: Dirs, cwd: PathBuf, interactive: bool) -> Result<Built> {
    let loaded = pigeon_config::load(&dirs, &cwd)?;
    let untrusted = loaded.untrusted;
    let cfg = loaded.config;
    let mut runtime = Runtime::new(cfg.clone(), dirs.clone());
    runtime.record = args.record.clone();
    runtime.replay = args.replay.clone();

    // Session: resume, continue, or new.
    let sessions_dir = dirs.sessions_for(&cwd);
    let mut history = Vec::new();
    let mut session_model = None;
    let resume_path = if args.continue_ {
        Some(
            session::list_sessions(&sessions_dir)
                .first()
                .map(|s| s.path.clone())
                .context("no previous session in this directory")?,
        )
    } else {
        match args.resume.as_deref() {
            Some(id) if !id.is_empty() => Some(find_session(&dirs, &cwd, id)?),
            _ => None,
        }
    };
    if let Some(p) = &resume_path {
        let (msgs, model) = session::load_messages(p)?;
        history = msgs;
        session_model = model;
    }

    // Model: flag, then the resumed session's, then config/default.
    let model_name = match args.model.clone().or(session_model) {
        Some(m) => Some(m),
        None => pigeon_config::default_model(&cfg, &runtime.http).await,
    };

    let session = match &resume_path {
        Some(p) => SessionWriter::open(p)?,
        None => {
            SessionWriter::create(&sessions_dir, &cwd, model_name.as_deref().unwrap_or("none"))?
        }
    };
    if args.debug_http {
        let dir = session.path.with_extension("http");
        *runtime.capture.lock().unwrap() = Some(Arc::new(pigeon_providers::Capture::new(dir)?));
    }
    let runtime = Arc::new(runtime);

    let (provider, model, label, effort_cfg, needs_model): (
        Arc<dyn pigeon_core::Provider>,
        String,
        String,
        Option<String>,
        bool,
    ) = match &model_name {
        Some(m) => match runtime.provider(m) {
            Ok((p, c)) => (p, c.model, c.label, c.effort, false),
            Err(e) if interactive => {
                tracing::warn!("model {m}: {e:#}");
                (
                    Arc::new(NoProvider),
                    String::new(),
                    format!("{m} (unavailable)"),
                    None,
                    true,
                )
            }
            Err(e) => return Err(e),
        },
        None if interactive => (
            Arc::new(NoProvider),
            String::new(),
            "no model".into(),
            None,
            true,
        ),
        None => bail!(
            "No model is configured. Use --model provider:model (e.g. anthropic:claude-opus-5-5 or ollama:<model>), \
                 or set `model` in {}. `pigeon doctor` shows what is available.",
            dirs.config_file().display()
        ),
    };

    let effort = args
        .effort
        .clone()
        .or(effort_cfg)
        .map(|e| e.parse::<Effort>())
        .transpose()
        .map_err(|e| anyhow::anyhow!(e))?;
    let mode: Mode = args
        .mode
        .clone()
        .or(cfg.mode.clone())
        .map(|m| m.parse())
        .transpose()
        .map_err(|e: String| anyhow::anyhow!(e))?
        .unwrap_or_default();

    let executor = Arc::new(HostExecutor::new());
    let mut ctx = ToolCtx::new(cwd.clone(), executor.clone());
    ctx.processes = Arc::new(pigeon_core::process::ProcessTable::new(
        dirs.state
            .join("processes")
            .join(format!("tui-{}", std::process::id())),
    ));
    let mut settings = BTreeMap::new();
    if let Some(u) = &cfg.web_search.searxng_url {
        settings.insert("searxng_url".to_string(), u.clone());
    }
    ctx.settings = Arc::new(settings);
    ctx.images = Arc::new(pigeon_config::image_store(&cfg, &dirs));

    let mut env = EnvInfo::detect(&cwd);
    env.shell = executor.shell_name().to_string();
    let files = pigeon_config::instruction_files(&dirs, &cwd);
    let skills = pigeon_config::skills::discover(&dirs, &cwd, &cfg.skills.disabled);
    let mut system_prompt = build_system_prompt(&env, &files, &skills);

    let mut tools = pigeon_tools::default_tools(pigeon_tools::http_client());
    pigeon_tools::add_skills(&mut tools, &mut ctx, skills);
    let (mem_project, mem_global) = pigeon_config::memory_stores(&dirs, &cwd);
    system_prompt.push_str(&pigeon_tools::memory::add_memory(
        &mut tools,
        &mut ctx,
        mem_project,
        mem_global,
    ));
    if let Some(hub) = pigeon_lsp::LspHub::from_config(&cfg, &cwd) {
        pigeon_lsp::attach(&mut tools, &mut ctx, hub);
    }
    if let Ok(dirs) = pigeon_config::Dirs::detect() {
        pigeon_dap::attach(
            &mut tools,
            &mut ctx,
            pigeon_dap::DebugSlot::new(pigeon_dap::adapters_dir(&dirs.data)),
        );
    }
    if let Some((after, settle)) = pigeon_config::computer_options(&cfg) {
        pigeon_computer::attach(
            &mut tools,
            pigeon_computer::Options {
                screenshot_after_action: after,
                settle: std::time::Duration::from_millis(settle),
            },
        );
    }
    pigeon_tools::add_subagents(
        &mut tools,
        pigeon_config::subagents::discover(&dirs, &cwd, &cfg.subagents.models),
    );
    let perms = Arc::new(Mutex::new({
        let mut p = PermissionState::new(mode, &cfg.permissions.allow, &cfg.permissions.deny);
        p.desktop = pigeon_config::desktop_policy(&cfg);
        p
    }));
    let (tx, rx) = mpsc::unbounded_channel();
    let config = AgentConfig {
        model,
        model_label: label.clone(),
        system_prompt,
        max_tokens: cfg.max_tokens.unwrap_or(32_000),
        effort,
        max_turns: args.max_turns.or(cfg.max_turns).unwrap_or(50),
        output_limit: cfg.output_limit.unwrap_or(30_000),
        step: args.step,
        interactive,
        vision: runtime.vision(&label).await,
        keep_images: cfg.images.keep_recent.unwrap_or(5),
        subagent: false,
        budget: cfg.budget.budget(),
        context_window: runtime.context_window(&label).await,
        context_window_guessed: pigeon_config::pricing::window_guessed(&label),
        compaction: {
            let (auto, threshold, keep_recent_turns) = pigeon_config::compaction(&cfg);
            pigeon_core::compact::CompactSettings {
                auto,
                threshold,
                keep_recent_turns,
            }
        },
    };
    let mut agent = Agent::new(provider, tools, perms, ctx, config, tx);
    let mcp = pigeon_mcp::start_for(&dirs, &cwd, &cfg, &agent.config.model_label);
    if let Some(h) = &mcp {
        pigeon_mcp::attach(&mut agent, h);
    }
    let rt = runtime.clone();
    agent.model_resolver = Some(Arc::new(move |m: &str| {
        let (p, c) = rt.provider(m)?;
        Ok((p, c.model, c.label))
    }));
    agent.messages = history;
    agent.set_session(session);
    agent.usage_sink = Some(Arc::new(pigeon_config::usage::FileUsage::new(&dirs, &cwd)));
    // The user's hooks; a project's own hooks wait until trusted.
    let hookset =
        pigeon_hooks::HookSet::load(&dirs, &cwd, cfg.hooks.import_claude.unwrap_or(false));
    let hook_notes: Vec<String> = hookset
        .problems
        .iter()
        .cloned()
        .chain((!hookset.untrusted.is_empty()).then(|| {
            format!(
                "This project has {} hook(s) that aren't trusted yet, so they don't run. Check them with `pigeon hooks list`, then run `pigeon hooks trust` here.",
                hookset.untrusted.len()
            )
        }))
        .collect();
    if !hookset.is_empty() {
        agent.hooks = Some(Arc::new(hookset));
    }
    let trust_note = (!untrusted.is_empty()).then(|| {
        format!(
            "This project's own settings aren't trusted, so they only restrict. They ask for:\n{}\nRun `pigeon trust` here to use them.",
            untrusted.iter().map(|u| format!("  {u}")).collect::<Vec<_>>().join("\n")
        )
    });
    for n in hook_notes.into_iter().chain(trust_note) {
        let _ = agent
            .event_sender()
            .send(pigeon_core::AgentEvent::Warning(n));
    }
    agent
        .session_start(if resume_path.is_some() {
            "resume"
        } else {
            "startup"
        })
        .await;
    tracing::info!(
        model = %agent.config.model_label,
        mode = mode.label(),
        session = agent.session_id().unwrap_or(""),
        instruction_files = files.len(),
        "pigeon started in {}",
        cwd.display()
    );
    Ok(Built {
        agent,
        mcp,
        events: rx,
        runtime,
        needs_model,
        resumed: resume_path.is_some(),
    })
}

/// What attach mode gives the TUI: an agent that never runs here (the real one
/// is in pigeond) holding the remote history, plus the event channel the
/// bridge writes into.
pub struct Placeholder {
    pub agent: Agent,
    pub events: mpsc::UnboundedReceiver<AgentEvent>,
    pub tx: mpsc::UnboundedSender<AgentEvent>,
    pub runtime: Arc<Runtime>,
}

pub fn placeholder(
    dirs: &Dirs,
    cwd: &Path,
    label: &str,
    history: Vec<pigeon_core::Message>,
    mode: Option<&str>,
) -> Result<Placeholder> {
    let loaded = pigeon_config::load(dirs, cwd)?;
    let cfg = loaded.config.clone();
    let runtime = Arc::new(Runtime::new(cfg.clone(), dirs.clone()));
    let mode: Mode = mode.and_then(|m| m.parse().ok()).unwrap_or_default();
    let perms = Arc::new(Mutex::new({
        let mut p = PermissionState::new(mode, &cfg.permissions.allow, &cfg.permissions.deny);
        p.desktop = pigeon_config::desktop_policy(&cfg);
        p
    }));
    let ctx = ToolCtx::new(cwd.to_path_buf(), Arc::new(HostExecutor::new()));
    let (tx, rx) = mpsc::unbounded_channel();
    let config = AgentConfig {
        model: label
            .split_once(':')
            .map(|(_, m)| m.to_string())
            .unwrap_or_default(),
        model_label: label.to_string(),
        system_prompt: String::new(),
        max_tokens: 0,
        effort: None,
        max_turns: 0,
        output_limit: 0,
        step: false,
        interactive: true,
        ..Default::default()
    };
    let mut agent = Agent::new(
        Arc::new(NoProvider),
        pigeon_core::ToolRegistry::default(),
        perms,
        ctx,
        config,
        tx.clone(),
    );
    agent.messages = history;
    Ok(Placeholder {
        agent,
        events: rx,
        tx,
        runtime,
    })
}
