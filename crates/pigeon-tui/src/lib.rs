//! Pigeon's terminal UI: chat and prompt editor on the left, a viewer on the right.

mod app;
pub use app::{image_paths, with_images};
mod clipboard;
mod editor;
pub mod remote;
mod render;
pub use remote::Remote;
pub mod theme;
mod ui;

use std::io::stdout;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream, KeyEventKind, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use futures::StreamExt;
use pigeon_core::{Agent, AgentEvent};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;

pub struct TuiInit {
    pub agent: Agent,
    pub events: mpsc::UnboundedReceiver<AgentEvent>,
    pub runtime: Arc<pigeon_config::Runtime>,
    pub needs_model: bool,
    pub resumed: bool,
    pub open_resume_picker: bool,
    pub read_only: bool,
    pub cwd: PathBuf,
    pub dirs: pigeon_config::Dirs,
    /// Attach to an agent in pigeond (`pigeon --attach`).
    pub remote: Option<Remote>,
    /// Attached agent is working right now.
    pub remote_busy: bool,
    /// Task list to start with (attach mode; local sessions load their own).
    pub todos: Vec<pigeon_core::Todo>,
    /// The agent's MCP servers (local mode).
    pub mcp: Option<pigeon_mcp::McpHub>,
}

fn restore(enhanced: bool) {
    let _ = disable_raw_mode();
    if enhanced {
        let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
    }
    let _ = execute!(
        stdout(),
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
}

pub async fn run(init: TuiInit) -> Result<()> {
    render::preload();
    let mut app = app::App::new(
        init.agent,
        init.runtime,
        init.dirs,
        init.cwd,
        init.read_only,
        init.needs_model,
    );
    app.mcp = init.mcp;
    if !init.todos.is_empty() {
        app.todos = init.todos;
    }
    if let Some(r) = init.remote {
        app.busy = init.remote_busy;
        app.notice(
            app::Level::Info,
            match r.id() {
                Some(id) => format!("Attached to session {id} in pigeond. Quitting leaves it running."),
                None => "Attached to pigeond. Your first message starts a new session there; it keeps running if you quit.".into(),
            },
        );
        remote::start(&r).await?;
        app.remote = Some(r);
    }
    if init.open_resume_picker {
        app.run_command("/resume");
    }
    let mut events = init.events;

    let mouse = app.runtime.cfg.mouse != Some(false);
    app.mouse = mouse;
    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
    if mouse {
        execute!(stdout(), EnableMouseCapture)?;
    }
    // Lets terminals that support it report Shift+Enter distinctly.
    // PIGEON_KEYBOARD_ENHANCEMENT=0 turns this off for terminals that misbehave.
    let allow_enhanced = std::env::var("PIGEON_KEYBOARD_ENHANCEMENT")
        .map(|v| v != "0")
        .unwrap_or(true);
    let enhanced = allow_enhanced
        && matches!(
            crossterm::terminal::supports_keyboard_enhancement(),
            Ok(true)
        );
    tracing::info!(
        enhanced,
        mouse,
        term = %std::env::var("TERM").unwrap_or_default(),
        term_program = %std::env::var("TERM_PROGRAM").unwrap_or_default(),
        "terminal setup"
    );
    if enhanced {
        let _ = execute!(
            stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );
    }
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore(enhanced);
        prev_hook(info);
    }));

    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
    terminal.clear()?;
    let mut reader = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let result: Result<()> = async {
        loop {
            terminal.draw(|f| ui::draw(f, &mut app))?;
            tokio::select! {
                ev = reader.next() => match ev {
                    Some(Ok(Event::Key(k))) => {
                        tracing::debug!(code = ?k.code, modifiers = ?k.modifiers, kind = ?k.kind, state = ?k.state, ask = app.ask.is_some(), focus = ?app.focus, "key");
                        if k.kind != KeyEventKind::Release {
                            app.on_key(k);
                        }
                    }
                    Some(Ok(Event::Paste(s))) => app.on_paste(s),
                    Some(Ok(Event::Mouse(m))) => app.on_mouse(m),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => return Err(e.into()),
                    None => break,
                },
                Some(ev) = events.recv() => {
                    app.on_agent_event(ev);
                    while let Ok(ev) = events.try_recv() {
                        app.on_agent_event(ev);
                    }
                }
                _ = tick.tick() => app.tick(),
            }
            if app.should_quit {
                break;
            }
        }
        Ok(())
    }
    .await;
    let attached = app.remote.as_ref().map(|r| r.id());
    if attached.is_none() {
        app.interrupt();
        // Background commands stop with the TUI.
        if let Ok(a) = app.agent.try_lock() {
            a.ctx.stop_background();
            a.session_end("exit").await;
        }
    }
    app.editor.save_draft();
    restore(enhanced);
    let _ = std::panic::take_hook();
    if let Some(id) = attached {
        match id {
            Some(id) => println!(
                "Detached. The session keeps running in pigeond. Reattach with: pigeon --attach {id}"
            ),
            None => println!("Detached."),
        }
    } else if let Some(id) = Some(app.session_id.clone()).filter(|s| !s.is_empty()) {
        println!(
            "Session saved. Resume with: pigeon --resume {}",
            &id[..13.min(id.len())]
        );
    }
    result
}
