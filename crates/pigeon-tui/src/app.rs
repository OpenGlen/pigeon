//! TUI state and input handling. Drawing lives in `ui.rs`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use pigeon_config::{Dirs, ProviderEntry, Runtime};
use pigeon_core::agent::ContextBreakdown;
use pigeon_core::session::{self, SessionInfo, SessionWriter};
use pigeon_core::{
    Agent, AgentEvent, Block, Message, Mode, PermissionAsk, PermissionReply, PermissionState,
    Preview, Role, StepAsk, StepReply, StopReason, ToolKind, Usage,
};
use ratatui::text::Line;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::editor::{Editor, EditorAction};
use crate::theme::{self, ColorDepth, Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Chat,
    Viewer,
    Editor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Chat,
    Viewer,
}

/// A mouse selection in screen coordinates.
#[derive(Clone, Copy, Debug)]
pub struct Selection {
    pub pane: Pane,
    pub anchor: (u16, u16),
    pub head: (u16, u16),
    pub dragging: bool,
}

impl Selection {
    /// (start, end) in reading order, as (x, y).
    pub fn ordered(&self) -> ((u16, u16), (u16, u16)) {
        let (a, h) = (self.anchor, self.head);
        if (a.1, a.0) <= (h.1, h.0) {
            (a, h)
        } else {
            (h, a)
        }
    }
    pub fn contains(&self, x: u16, y: u16) -> bool {
        let (s, e) = self.ordered();
        (y, x) >= (s.1, s.0) && (y, x) <= (e.1, e.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    File,
    Diff,
    Output,
    Plan,
    Processes,
    Problems,
    Debug,
    Context,
    Events,
}

pub const TABS: [Tab; 9] = [
    Tab::File,
    Tab::Diff,
    Tab::Output,
    Tab::Plan,
    Tab::Processes,
    Tab::Problems,
    Tab::Debug,
    Tab::Context,
    Tab::Events,
];

impl Tab {
    pub fn label(&self) -> &'static str {
        match self {
            Tab::File => "File",
            Tab::Diff => "Diff",
            Tab::Output => "Output",
            Tab::Plan => "Plan",
            Tab::Processes => "Processes",
            Tab::Problems => "Problems",
            Tab::Debug => "Debug",
            Tab::Context => "Context",
            Tab::Events => "Events",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolState {
    Waiting,
    Running,
    Done,
    Error,
    Denied,
}

pub struct ToolItem {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub state: ToolState,
    pub meta: Option<String>,
    pub output: String,
    pub preview: Option<Preview>,
    pub started: Instant,
    pub ms: Option<u128>,
    /// Steps of the sub-agent a `task` call started.
    pub children: Vec<ToolItem>,
}

pub enum Level {
    Info,
    Warn,
    Error,
}

pub enum Item {
    User(String),
    Assistant {
        text: String,
        cache: RefCell<Option<(usize, usize, Vec<Line<'static>>)>>,
    },
    Tool(ToolItem),
    Notice(Level, String),
}

/// An `ask_user` question on screen.
pub struct QuestionState {
    pub ask: pigeon_core::QuestionAsk,
    /// Row under the cursor; `options.len()` is "Other".
    pub sel: usize,
    /// Ticked options (multi-select).
    pub picked: Vec<bool>,
    /// Typing a free-text answer in the prompt editor.
    pub typing: bool,
}

pub struct AskState {
    pub ask: PermissionAsk,
    pub sel: usize,
    pub noting: bool,
}

pub struct ModelPicker {
    pub entries: Option<Vec<ProviderEntry>>,
    pub filter: String,
    pub sel: usize,
    pub rx: Option<oneshot::Receiver<Vec<ProviderEntry>>>,
}

/// A selectable row of the model picker.
pub struct ModelRow {
    pub label: String,
    pub detail: String,
    pub pick: Option<String>,
    pub header: bool,
    /// The model in use.
    pub current: bool,
}

pub const PLAN_CHOICES: [&str; 4] = [
    "Create tickets",
    "Create and start (asks before edits and commands)",
    "Create and start (edits files freely, asks before commands)",
    "Keep planning",
];

pub enum Overlay {
    Models(ModelPicker),
    Resume {
        list: Vec<SessionInfo>,
        sel: usize,
    },
    Themes {
        sel: usize,
        before: String,
    },
    Modes {
        sel: usize,
    },
    Skills {
        filter: String,
        sel: usize,
    },
    BypassConfirm {
        sel: usize,
    },
    /// A finished plan: make tickets of it?
    Plan {
        sel: usize,
    },
    /// `# note`: where to save it.
    Remember {
        text: String,
        sel: usize,
    },
    Help,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PopupKind {
    Slash,
    Files,
}

pub struct Popup {
    pub kind: PopupKind,
    pub items: Vec<(String, String)>,
    pub sel: usize,
}

pub const COMMANDS: &[(&str, &str)] = &[
    ("/model", "switch model or provider"),
    ("/mode", "change permission mode"),
    ("/plan", "the plan waiting for approval"),
    ("/tickets", "this project's tickets"),
    (
        "/skills",
        "skills for this project: start one, switch them on or off",
    ),
    ("/theme", "change theme"),
    ("/resume", "open a previous session"),
    (
        "/clear",
        "start a fresh conversation (the current one stays saved)",
    ),
    ("/context", "show what the next request will contain"),
    ("/cost", "tokens used in this session"),
    (
        "/budget",
        "token budgets; /budget <tokens> sets this session's limit",
    ),
    ("/copy", "copy the last reply"),
    ("/events", "open the Events tab"),
    (
        "/mcp",
        "MCP servers: status; /mcp retry NAME, /mcp login NAME",
    ),
    ("/tasks", "background commands; /tasks stop ID"),
    ("/debug", "the debug session; /debug stop ends it"),
    (
        "/compact",
        "summarize older messages to free context; /compact <what to keep>",
    ),
    (
        "/memory",
        "list saved memories (add one by starting a message with #)",
    ),
    ("/help", "keys and commands"),
    ("/exit", "quit"),
];

pub struct Viewer {
    pub tab: Tab,
    pub follow: bool,
    pub file: Option<(String, usize, String)>,
    pub diff: Option<(String, String, usize, usize, bool)>,
    /// (tool id, title, text, running)
    pub output: Option<(String, String, String, bool)>,
    pub context: Option<ContextBreakdown>,
    pub scroll: usize,
    pub side_by_side: bool,
}

pub struct App {
    pub agent: Arc<tokio::sync::Mutex<Agent>>,
    pub perms: Arc<std::sync::Mutex<PermissionState>>,
    pub runtime: Arc<Runtime>,
    pub dirs: Dirs,
    pub cwd: PathBuf,
    pub branch: Option<String>,
    pub themes: Vec<Theme>,
    pub theme_id: String,
    pub theme: Theme,
    pub depth: ColorDepth,
    pub plain_borders: bool,
    pub editor: Editor,
    pub items: Vec<Item>,
    pub streaming: bool,
    pub busy: bool,
    pub cancel: Option<CancellationToken>,
    pub queue: VecDeque<Queued>,
    /// Images attached to the message being written.
    pub attachments: Vec<pigeon_core::ImageRef>,
    pub turn_started: Option<Instant>,
    pub model_label: String,
    pub model_id: String,
    pub session_id: String,
    pub usage: Usage,
    pub ctx_tokens: u64,
    pub focus: Focus,
    pub chat_scroll: usize,
    pub selected_tool: Option<usize>,
    pub viewer: Viewer,
    pub events_log: VecDeque<String>,
    pub ask: Option<AskState>,
    pub step: Option<StepAsk>,
    pub overlay: Option<Overlay>,
    pub popup: Option<Popup>,
    pub toast: Option<(String, Instant)>,
    pub quit_armed: Option<Instant>,
    pub should_quit: bool,
    pub show_viewer: bool,
    /// Narrow terminals: the viewer is shown over the chat.
    pub narrow_viewer: bool,
    pub last_wide: bool,
    /// Where each panel was drawn last frame (for mouse hit-testing).
    pub chat_rect: ratatui::layout::Rect,
    pub viewer_rect: ratatui::layout::Rect,
    pub editor_rect: ratatui::layout::Rect,
    /// Text areas of the chat and viewer, and what was drawn in them (one
    /// string per cell), so a mouse selection can be turned back into text.
    pub chat_text_rect: ratatui::layout::Rect,
    pub viewer_text_rect: ratatui::layout::Rect,
    pub chat_cells: Vec<Vec<String>>,
    pub viewer_cells: Vec<Vec<String>>,
    pub selection: Option<Selection>,
    pub mouse: bool,
    pub split: u16,
    pub spinner: usize,
    pub read_only: bool,
    pub files: Vec<String>,
    pub needs_model: bool,
    /// Attached to an agent in pigeond instead of running one here.
    pub remote: Option<crate::remote::Remote>,
    /// The agent's task list (`todo_write`).
    pub todos: Vec<pigeon_core::Todo>,
    /// The plan waiting for approval.
    pub plan: Option<pigeon_core::plan::PlanDraft>,
    event_tx: tokio::sync::mpsc::UnboundedSender<AgentEvent>,
    /// Not shown to the user yet.
    pub plan_new: bool,
    pub question: Option<QuestionState>,
    /// Skills for this project (`/name` starts one).
    pub skills: Vec<pigeon_core::skills::SkillEntry>,
    /// This agent's MCP servers (local mode).
    pub mcp: Option<pigeon_mcp::McpHub>,
    /// Background commands (from events; works in attach mode too).
    pub processes: Vec<pigeon_core::process::ProcessInfo>,
    /// The agent's process table (local mode), for live output.
    pub process_table: Option<Arc<pigeon_core::process::ProcessTable>>,
    /// Current errors and warnings from language servers.
    pub problems: Vec<pigeon_core::DiagItem>,
    /// The debug session, when the agent debugs something.
    pub debug: Option<pigeon_core::DebugInfo>,
    /// Computer use in this turn (status bar indicator).
    pub computer: Option<pigeon_core::ComputerInfo>,
}

pub fn plan_text(todos: &[pigeon_core::Todo]) -> String {
    use pigeon_core::TodoStatus;
    pigeon_core::todo_rows(todos)
        .into_iter()
        .map(|(depth, t)| {
            let mark = match t.status {
                TodoStatus::Done => "✓",
                TodoStatus::InProgress => "▸",
                TodoStatus::Pending => "○",
            };
            format!("{}{mark} {}", "  ".repeat(depth), t.content)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn ago(t: std::time::SystemTime) -> String {
    let s = std::time::SystemTime::now()
        .duration_since(t)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86400 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86400),
    }
}

pub use pigeon_config::pricing::context_window;

pub fn human_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c2 in chars.by_ref() {
                    if c2.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else if chars.peek() == Some(&']') {
                for c2 in chars.by_ref() {
                    if c2 == '\x07' {
                        break;
                    }
                }
            }
        } else if c == '\r' {
            continue;
        } else {
            out.push(c);
        }
    }
    out
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        agent: Agent,
        runtime: Arc<Runtime>,
        dirs: Dirs,
        cwd: PathBuf,
        read_only: bool,
        needs_model: bool,
    ) -> Self {
        let depth = theme::detect_depth();
        let themes = theme::all(&dirs.themes());
        let theme_id = runtime
            .cfg
            .theme
            .clone()
            .unwrap_or_else(|| "pigeon-dark".into());
        let base = themes
            .iter()
            .find(|t| t.id == theme_id)
            .cloned()
            .unwrap_or_else(|| themes[0].clone());
        let theme = base.for_depth(depth);
        let key = session::project_key(&cwd);
        let editor = Editor::new(
            Some(dirs.data.join("history").join(format!("{key}.jsonl"))),
            Some(dirs.data.join("drafts").join(format!("{key}.txt"))),
            &theme,
        );
        let perms = agent.permissions.clone();
        let plan = agent.plan.clone();
        let event_tx = agent.events_sender();
        let model_label = agent.config.model_label.clone();
        let model_id = agent.config.model.clone();
        let session_id = agent.session_id().unwrap_or("").to_string();
        let process_table = Some(agent.ctx.processes.clone());
        agent.ctx.processes.enable_wakes();
        let todos = agent
            .session_path()
            .map(session::load_todos)
            .unwrap_or_default();
        let items = items_from_history(&agent.messages);
        let branch = std::fs::read_to_string(cwd.join(".git/HEAD"))
            .ok()
            .and_then(|h| h.trim().strip_prefix("ref: refs/heads/").map(String::from));
        let plain_borders = runtime.cfg.borders.as_deref() == Some("plain");
        let mut app = Self {
            agent: Arc::new(tokio::sync::Mutex::new(agent)),
            perms,
            runtime,
            dirs,
            cwd: cwd.clone(),
            branch,
            themes,
            theme_id,
            theme,
            depth,
            plain_borders,
            editor,
            items,
            streaming: false,
            busy: false,
            cancel: None,
            queue: VecDeque::new(),
            attachments: Vec::new(),
            turn_started: None,
            model_label,
            model_id,
            session_id,
            usage: Usage::default(),
            ctx_tokens: 0,
            focus: Focus::Editor,
            chat_scroll: 0,
            selected_tool: None,
            viewer: Viewer {
                tab: Tab::Diff,
                follow: true,
                file: None,
                diff: None,
                output: None,
                context: None,
                scroll: 0,
                side_by_side: false,
            },
            events_log: VecDeque::new(),
            ask: None,
            step: None,
            overlay: None,
            popup: None,
            toast: None,
            quit_armed: None,
            should_quit: false,
            show_viewer: false,
            narrow_viewer: false,
            last_wide: true,
            chat_rect: Default::default(),
            viewer_rect: Default::default(),
            editor_rect: Default::default(),
            chat_text_rect: Default::default(),
            viewer_text_rect: Default::default(),
            chat_cells: Vec::new(),
            viewer_cells: Vec::new(),
            selection: None,
            mouse: true,
            split: 55,
            spinner: 0,
            read_only,
            files: list_files(&cwd),
            needs_model,
            remote: None,
            todos,
            plan,
            plan_new: false,
            event_tx,
            question: None,
            skills: Vec::new(),
            mcp: None,
            processes: Vec::new(),
            process_table,
            problems: Vec::new(),
            debug: None,
            computer: None,
        };
        app.skills =
            pigeon_config::skills::discover(&app.dirs, &app.cwd, &app.runtime.cfg.skills.disabled);
        if read_only {
            app.notice(Level::Info, "Replay: this session is read-only.".into());
            app.editor
                .set_placeholder("Read-only replay. Ctrl+C twice to quit.");
        }
        if needs_model {
            app.notice(
                Level::Warn,
                "No model is selected yet. Pick one in the list (Ctrl+P opens it again).".into(),
            );
            app.open_models();
        }
        app
    }

    pub fn notice(&mut self, level: Level, text: String) {
        self.items.push(Item::Notice(level, text));
        self.chat_scroll = 0;
    }

    pub fn toast(&mut self, s: impl Into<String>) {
        self.toast = Some((s.into(), Instant::now()));
    }

    pub fn mode(&self) -> Mode {
        self.perms.lock().unwrap().mode
    }

    pub fn set_mode(&mut self, m: Mode) {
        self.perms.lock().unwrap().mode = m;
        if let Some(r) = &mut self.remote {
            r.set_mode(m.label());
        }
        if let Ok(mut a) = self.agent.try_lock() {
            a.record_mode(m);
        }
        self.toast(format!("Mode: {}", m.title()));
    }

    pub fn tick(&mut self) {
        self.spinner = self.spinner.wrapping_add(1);
        if self
            .toast
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed().as_secs() >= 3)
        {
            self.toast = None;
        }
        if let Some(Overlay::Models(mp)) = &mut self.overlay
            && let Some(rx) = &mut mp.rx
            && let Ok(entries) = rx.try_recv()
        {
            mp.entries = Some(entries);
            mp.rx = None;
            // Start on the current model, or the first selectable row.
            let tmp = ModelPicker {
                entries: mp.entries.take(),
                filter: mp.filter.clone(),
                sel: 0,
                rx: None,
            };
            let rows = self.model_rows(&tmp);
            if let Some(Overlay::Models(mp)) = &mut self.overlay {
                mp.entries = tmp.entries;
                mp.sel = rows
                    .iter()
                    .position(|r| r.pick.as_deref() == Some(self.model_label.as_str()))
                    .or_else(|| rows.iter().position(|r| r.pick.is_some()))
                    .unwrap_or(0);
            }
        }
        if self.viewer.tab == Tab::Context
            && !self.busy
            && let Ok(a) = self.agent.try_lock()
        {
            self.viewer.context = Some(a.context_breakdown());
        }
    }

    // ---------------------------------------------------------------- agent

    pub fn start(&mut self, display: String, prompt: String) {
        if self.read_only {
            return;
        }
        let images = std::mem::take(&mut self.attachments);
        let display = with_images(display, &images);
        let q = Queued { prompt, images };
        // A new message clears an old "you took over" note.
        self.computer = None;
        if self.needs_model {
            self.queue.push_back(q);
            self.items.push(Item::User(display));
            self.notice(
                Level::Warn,
                "Pick a model first (Ctrl+P). Your message will be sent after that.".into(),
            );
            self.open_models();
            return;
        }
        self.items.push(Item::User(display));
        self.chat_scroll = 0;
        self.selected_tool = None;
        self.viewer.follow = true;
        self.launch(q);
    }

    /// Queue a message (with the current attachments) to send after this turn.
    fn enqueue(&mut self, display: String, prompt: String) {
        let images = std::mem::take(&mut self.attachments);
        self.items.push(Item::User(with_images(display, &images)));
        self.queue.push_back(Queued { prompt, images });
        self.toast("Queued. It will be sent when the current request finishes.");
    }

    /// Attach an image file (pasted path, dropped file, `@` mention).
    pub fn attach_image(&mut self, path: &std::path::Path) -> bool {
        let store = match self.agent.try_lock() {
            Ok(a) => a.ctx.images.clone(),
            Err(_) => return false,
        };
        match store.store_file(path) {
            Ok(img) => {
                self.toast(format!(
                    "Attached {} ({}). Backspace in an empty prompt removes it.",
                    path.file_name().and_then(|n| n.to_str()).unwrap_or("image"),
                    img.label()
                ));
                self.attachments.push(img);
                true
            }
            Err(e) => {
                self.toast(format!("Can't attach {}: {e:#}", path.display()));
                false
            }
        }
    }

    /// Ctrl+V: an image on the clipboard.
    fn paste_image(&mut self) {
        let store = match self.agent.try_lock() {
            Ok(a) => a.ctx.images.clone(),
            Err(_) => return,
        };
        match crate::clipboard::read_image() {
            Some(img) => match store.store(img) {
                Ok((r, _)) => {
                    self.toast(format!("Attached the clipboard image ({}).", r.label()));
                    self.attachments.push(r);
                }
                Err(e) => self.toast(format!("Can't use the clipboard image: {e:#}")),
            },
            None => self.toast("No image on the clipboard."),
        }
    }

    fn launch(&mut self, q: Queued) {
        let Queued { prompt, images } = q;
        if let Some(r) = &self.remote {
            r.send(prompt, images);
            self.busy = true;
            self.streaming = false;
            self.turn_started = Some(Instant::now());
            return;
        }
        let agent = self.agent.clone();
        let cancel = CancellationToken::new();
        self.cancel = Some(cancel.clone());
        self.busy = true;
        self.streaming = false;
        self.turn_started = Some(Instant::now());
        let hub = self.mcp.clone();
        tokio::spawn(async move {
            // MCP prompts (`/mcp__server__prompt …`) and `@server:uri` resources.
            let prompt = match &hub {
                Some(h) => {
                    let p = match h.expand_prompt(&prompt).await {
                        Some(Ok(text)) => text,
                        Some(Err(e)) => {
                            format!("{prompt}\n\n(The MCP prompt could not be loaded: {e:#})")
                        }
                        None => prompt,
                    };
                    h.expand_mentions(&p).await
                }
                None => prompt,
            };
            let mut a = agent.lock().await;
            a.run_with_images(prompt, images, cancel).await;
        });
    }

    /// Let the idle agent go on when a background command finished. (pigeond
    /// does this for attached sessions.)
    fn wake(&mut self) {
        let due = self.process_table.as_ref().is_some_and(|t| t.should_wake());
        if self.busy || self.remote.is_some() || !due {
            return;
        }
        let agent = self.agent.clone();
        let cancel = CancellationToken::new();
        self.cancel = Some(cancel.clone());
        self.busy = true;
        self.streaming = false;
        self.turn_started = Some(Instant::now());
        tokio::spawn(async move { agent.lock().await.run_finished_commands(cancel).await });
    }

    /// Ctrl+B: the agent stops waiting for the command it runs.
    fn background_command(&mut self) {
        if let Some(r) = &self.remote {
            r.background();
        } else if self.process_table.as_ref().is_none_or(|t| t.detach() == 0) {
            self.toast("No command to move to the background.");
        }
    }

    pub fn interrupt(&mut self) {
        if let Some(r) = &self.remote {
            if self.busy {
                r.stop();
            }
            self.queue.clear();
            return;
        }
        if let Some(c) = &self.cancel {
            c.cancel();
        }
        if let Some(a) = self.ask.take() {
            a.ask.reply(PermissionReply::Deny {
                note: Some("interrupted".into()),
            });
        }
        if let Some(q) = self.question.take() {
            q.ask.reply(pigeon_core::QuestionReply::Dismissed);
            self.editor
                .set_placeholder("Ask Pigeon… (@ files, / commands)");
        }
        if let Some(s) = self.step.take() {
            s.reply(StepReply::Abort);
        }
        self.queue.clear();
    }

    /// A tool step by call id, including sub-agent steps under a task step.
    fn tool_mut(&mut self, id: &str) -> Option<&mut ToolItem> {
        self.items.iter_mut().rev().find_map(|i| match i {
            Item::Tool(t) => {
                if t.id == id {
                    Some(t)
                } else {
                    t.children.iter_mut().find(|c| c.id == id)
                }
            }
            _ => None,
        })
    }

    fn on_sub_agent(&mut self, call_id: &str, agent: &str, ev: AgentEvent) {
        match ev {
            AgentEvent::ToolCallStarted {
                id, name, summary, ..
            } => {
                if let Some(t) = self.tool_mut(call_id) {
                    t.children.push(ToolItem {
                        id,
                        name,
                        summary,
                        state: ToolState::Running,
                        meta: None,
                        output: String::new(),
                        preview: None,
                        started: Instant::now(),
                        ms: None,
                        children: Vec::new(),
                    });
                }
            }
            AgentEvent::ToolOutput { id, chunk } => {
                if let Some(t) = self.tool_mut(&id) {
                    t.output.push_str(&strip_ansi(&chunk));
                }
            }
            AgentEvent::PermissionDecided { id, decision } => {
                if self.ask.as_ref().is_some_and(|a| a.ask.call_id == id) {
                    self.ask = None;
                }
                if let Some(t) = self.tool_mut(&id) {
                    if decision.starts_with("denied") {
                        t.state = ToolState::Denied;
                        t.meta = Some(decision);
                    } else {
                        t.state = ToolState::Running;
                    }
                }
            }
            AgentEvent::ToolCallFinished {
                id,
                name,
                is_error,
                duration_ms,
                summary,
                output,
                preview,
            } => {
                let follow = self.viewer.follow;
                if let Some(t) = self.tool_mut(&id) {
                    if t.state != ToolState::Denied {
                        t.state = if is_error {
                            ToolState::Error
                        } else {
                            ToolState::Done
                        };
                        t.meta = summary;
                    }
                    t.ms = Some(duration_ms);
                    t.output = output.clone();
                    t.preview = preview.clone();
                }
                if follow {
                    self.show_preview(&id, &name, &output, preview.as_ref(), false);
                }
            }
            AgentEvent::QuestionAnswered { id, .. } => {
                if self
                    .question
                    .as_ref()
                    .is_some_and(|q| q.ask.question.id == id)
                {
                    self.close_question();
                }
                if let Some(t) = self.tool_mut(&id) {
                    t.state = ToolState::Running;
                }
            }
            // Sub-agent tokens count toward cost, not toward this agent's context.
            AgentEvent::Usage(u) => self.usage.add(&u),
            AgentEvent::Warning(w) => self.notice(Level::Warn, format!("{agent}: {w}")),
            AgentEvent::Error(e) => self.notice(Level::Error, format!("{agent}: {e}")),
            _ => {}
        }
    }

    pub fn on_agent_event(&mut self, ev: AgentEvent) {
        self.log_event(&ev);
        match ev {
            AgentEvent::TextDelta(t) => {
                if self.streaming
                    && let Some(Item::Assistant { text, .. }) = self.items.last_mut()
                {
                    text.push_str(&t);
                    return;
                }
                self.streaming = true;
                self.items.push(Item::Assistant {
                    text: t,
                    cache: RefCell::new(None),
                });
            }
            AgentEvent::AssistantMessage(_) => self.streaming = false,
            AgentEvent::ToolCallStarted {
                id,
                name,
                summary,
                input,
            } => {
                self.streaming = false;
                if name == "shell" && self.viewer.follow {
                    let cmd = input["command"].as_str().unwrap_or("").to_string();
                    self.viewer.output =
                        Some((id.clone(), format!("$ {cmd}"), String::new(), true));
                    self.viewer.tab = Tab::Output;
                    self.viewer.scroll = 0;
                }
                self.items.push(Item::Tool(ToolItem {
                    id,
                    name,
                    summary,
                    state: ToolState::Running,
                    meta: None,
                    output: String::new(),
                    preview: None,
                    started: Instant::now(),
                    ms: None,
                    children: Vec::new(),
                }));
            }
            AgentEvent::ToolOutput { id, chunk } => {
                let chunk = strip_ansi(&chunk);
                if let Some(t) = self.tool_mut(&id) {
                    t.output.push_str(&chunk);
                }
                if let Some((oid, _, text, _)) = &mut self.viewer.output
                    && *oid == id
                {
                    text.push_str(&chunk);
                }
            }
            AgentEvent::PermissionRequest(ask) => {
                if let Some(t) = self.tool_mut(&ask.call_id) {
                    t.state = ToolState::Waiting;
                }
                match &ask.preview {
                    Some(Preview::Diff {
                        path,
                        unified,
                        added,
                        removed,
                    }) => {
                        self.viewer.diff =
                            Some((path.clone(), unified.clone(), *added, *removed, true));
                        self.viewer.tab = Tab::Diff;
                        self.viewer.scroll = 0;
                    }
                    Some(Preview::Command { command, cwd }) => {
                        let rule = self.matching_rules(&ask.tool, command);
                        let text = format!("cwd   {cwd}\n\n{rule}");
                        self.viewer.output =
                            Some((ask.call_id.clone(), format!("$ {command}"), text, false));
                        self.viewer.tab = Tab::Output;
                        self.viewer.scroll = 0;
                    }
                    _ => {}
                }
                self.ask = Some(AskState {
                    ask,
                    sel: 0,
                    noting: false,
                });
                self.chat_scroll = 0;
            }
            AgentEvent::PermissionDecided { id, decision } => {
                // Answered here or in another window (attach mode): close the prompt.
                if self.ask.as_ref().is_some_and(|a| a.ask.call_id == id) {
                    self.ask = None;
                }
                if let Some(t) = self.tool_mut(&id) {
                    if decision.starts_with("denied") {
                        t.state = ToolState::Denied;
                        t.meta = Some(decision);
                    } else {
                        t.state = ToolState::Running;
                    }
                }
            }
            AgentEvent::ToolCallFinished {
                id,
                name,
                is_error,
                duration_ms,
                summary,
                output,
                preview,
            } => {
                let follow = self.viewer.follow;
                if let Some(t) = self.tool_mut(&id) {
                    if t.state != ToolState::Denied {
                        t.state = if is_error {
                            ToolState::Error
                        } else {
                            ToolState::Done
                        };
                        t.meta = summary;
                    }
                    t.ms = Some(duration_ms);
                    if t.output.is_empty() || name != "shell" {
                        t.output = output.clone();
                    }
                    t.preview = preview.clone();
                }
                if follow {
                    self.show_preview(&id, &name, &output, preview.as_ref(), false);
                }
            }
            AgentEvent::Usage(u) => {
                self.usage.add(&u);
                if u.input > 0 || u.cache_read > 0 {
                    self.ctx_tokens = u.input + u.cache_read + u.cache_write;
                }
            }
            AgentEvent::Warning(w) => self.notice(Level::Warn, w),
            AgentEvent::Error(e) => self.notice(Level::Error, e),
            AgentEvent::Step(s) => self.step = Some(s),
            AgentEvent::Computer(c) => self.computer = Some(c),
            AgentEvent::Hook {
                event,
                command,
                exit_code,
                output,
            } => {
                // Quiet when a hook simply succeeds; say when one blocks or fails.
                let short: String = command.chars().take(60).collect();
                match exit_code {
                    Some(0) => {}
                    Some(2) => self.notice(
                        Level::Warn,
                        format!("{event} hook `{short}` blocked it: {}", output.trim()),
                    ),
                    code => self.notice(
                        Level::Warn,
                        format!(
                            "{event} hook `{short}` failed ({}): {}",
                            code.map(|c| format!("exit {c}"))
                                .unwrap_or_else(|| "no exit code".into()),
                            output.trim()
                        ),
                    ),
                }
            }
            AgentEvent::Compacted {
                before,
                after,
                auto,
            } => {
                self.ctx_tokens = after;
                self.notice(
                    Level::Info,
                    format!(
                        "{} the conversation: {} → {} tokens. Older messages were replaced by a summary; the full history stays in the session file.",
                        if auto { "Compacted" } else { "Compacted (as asked)" },
                        human_tokens(before),
                        human_tokens(after)
                    ),
                );
            }
            AgentEvent::TurnFinished { stop, .. } => {
                // Computer use ends with the turn (a "you took over" note stays).
                if self.computer.as_ref().is_some_and(|c| c.state != "stopped") {
                    self.computer = None;
                }
                self.busy = false;
                if self.plan_new && self.overlay.is_none() {
                    self.plan_new = false;
                    self.overlay = Some(Overlay::Plan { sel: 0 });
                }
                self.streaming = false;
                self.cancel = None;
                self.ask = None;
                self.step = None;
                self.close_question();
                match stop {
                    StopReason::Cancelled => self.notice(Level::Info, "Interrupted.".into()),
                    StopReason::Refusal => {
                        self.notice(Level::Warn, "The model declined this request.".into())
                    }
                    StopReason::MaxTokens => self.notice(
                        Level::Warn,
                        "The response hit the output token limit.".into(),
                    ),
                    _ => {}
                }
                if let Some(next) = self.queue.pop_front() {
                    self.launch(next);
                } else {
                    self.wake();
                }
            }
            AgentEvent::Question(ask) => {
                if let Some(t) = self.tool_mut(&ask.question.id) {
                    t.state = ToolState::Waiting;
                }
                let n = ask.question.options.len();
                self.question = Some(QuestionState {
                    ask,
                    sel: 0,
                    picked: vec![false; n],
                    typing: false,
                });
                self.chat_scroll = 0;
            }
            AgentEvent::QuestionAnswered { id, .. } => {
                if self
                    .question
                    .as_ref()
                    .is_some_and(|q| q.ask.question.id == id)
                {
                    self.close_question();
                }
                if let Some(t) = self.tool_mut(&id) {
                    t.state = ToolState::Running;
                }
            }
            AgentEvent::SubAgent {
                call_id,
                agent,
                event,
                ..
            } => self.on_sub_agent(&call_id, &agent, *event),
            AgentEvent::Diagnostics(items) => self.problems = items,
            AgentEvent::Debug(d) => {
                // The viewer turns to the Debug tab when a session starts.
                if self
                    .debug
                    .as_ref()
                    .is_none_or(|o| o.state == "ended" || o.state == "exited")
                    && d.state == "starting"
                    && self.viewer.follow
                {
                    self.viewer.tab = Tab::Debug;
                    self.viewer.scroll = 0;
                }
                self.debug = Some(d);
            }
            AgentEvent::Process(p) => {
                if let Some(line) = p.finished_line() {
                    let level = if p.exit_code == Some(0) {
                        Level::Info
                    } else {
                        Level::Warn
                    };
                    self.notice(level, line);
                }
                match self.processes.iter_mut().find(|x| x.id == p.id) {
                    Some(x) => *x = p,
                    None => self.processes.push(p),
                }
                self.wake();
            }
            AgentEvent::Todos(t) => {
                // The viewer turns to the Plan tab when a list first appears.
                if self.todos.is_empty() && !t.is_empty() && self.viewer.follow {
                    self.viewer.tab = Tab::Plan;
                    self.viewer.scroll = 0;
                }
                self.todos = t;
            }
            AgentEvent::Plan(p) => {
                self.plan = Some(*p);
                self.plan_new = true;
            }
            AgentEvent::TurnStarted { .. } | AgentEvent::RequestSent { .. } => {}
        }
    }

    fn matching_rules(&self, tool: &str, subject: &str) -> String {
        let p = self.perms.lock().unwrap();
        let mut lines = vec!["rules".to_string()];
        for r in &p.allow {
            lines.push(format!(
                "  allow  {r}{}",
                if r.matches(tool, subject) {
                    "   ← matches"
                } else {
                    ""
                }
            ));
        }
        for r in &p.session_allow {
            lines.push(format!(
                "  allow  {r}   (this session){}",
                if r.matches(tool, subject) {
                    "   ← matches"
                } else {
                    ""
                }
            ));
        }
        for r in &p.deny {
            lines.push(format!(
                "  deny   {r}{}",
                if r.matches(tool, subject) {
                    "   ← matches"
                } else {
                    ""
                }
            ));
        }
        if lines.len() == 1 {
            lines.push("  none configured".into());
        }
        lines.push(format!("\nmode: {}", p.mode.title()));
        lines.join("\n")
    }

    fn show_preview(
        &mut self,
        id: &str,
        name: &str,
        output: &str,
        preview: Option<&Preview>,
        force: bool,
    ) {
        match preview {
            Some(Preview::File {
                path,
                start_line,
                text,
            }) => {
                self.viewer.file = Some((path.clone(), *start_line, text.clone()));
                self.viewer.tab = Tab::File;
                self.viewer.scroll = 0;
            }
            Some(Preview::Diff {
                path,
                unified,
                added,
                removed,
            }) => {
                self.viewer.diff = Some((path.clone(), unified.clone(), *added, *removed, false));
                self.viewer.tab = Tab::Diff;
                self.viewer.scroll = 0;
            }
            _ if name == "shell" => {
                let title = self
                    .viewer
                    .output
                    .as_ref()
                    .filter(|(oid, ..)| oid == id)
                    .map(|(_, t, ..)| t.clone())
                    .unwrap_or_else(|| "$ shell".into());
                self.viewer.output = Some((id.to_string(), title, strip_ansi(output), false));
                self.viewer.tab = Tab::Output;
            }
            _ if force => {
                self.viewer.output =
                    Some((id.to_string(), name.to_string(), strip_ansi(output), false));
                self.viewer.tab = Tab::Output;
                self.viewer.scroll = 0;
            }
            _ => {}
        }
    }

    fn log_event(&mut self, ev: &AgentEvent) {
        if matches!(ev, AgentEvent::TextDelta(_) | AgentEvent::ToolOutput { .. }) {
            // Count, don't log every chunk.
            let name = ev.name();
            if let Some(last) = self.events_log.back_mut()
                && let Some(rest) = last.split_once(name).map(|(_, r)| r.trim().to_string())
                && let Some(n) = rest.strip_prefix('×').and_then(|n| n.parse::<u64>().ok())
            {
                let ts = &last[..12];
                *last = format!("{ts} {name:<17} ×{}", n + 1);
                return;
            }
            let ts = chrono::Local::now().format("%H:%M:%S%.3f");
            self.events_log.push_back(format!("{ts} {name:<17} ×1"));
            return;
        }
        let mut v = ev.to_json();
        if let Some(o) = v.as_object_mut() {
            o.remove("type");
            o.remove("message");
        }
        let detail: String = v
            .as_object()
            .map(|o| {
                o.iter()
                    .map(|(k, val)| {
                        format!(
                            "{k}={}",
                            val.as_str()
                                .map(String::from)
                                .unwrap_or_else(|| val.to_string())
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let extra = match ev {
            AgentEvent::Warning(w) | AgentEvent::Error(w) => w.clone(),
            _ => String::new(),
        };
        let ts = chrono::Local::now().format("%H:%M:%S%.3f");
        self.events_log
            .push_back(format!("{ts} {:<17} {detail}{extra}", ev.name()));
        while self.events_log.len() > 1000 {
            self.events_log.pop_front();
        }
    }

    // ---------------------------------------------------------------- overlays & commands

    pub fn open_models(&mut self) {
        let (tx, rx) = oneshot::channel();
        let rt = self.runtime.clone();
        tokio::spawn(async move {
            let _ = tx.send(rt.catalog().await);
        });
        self.overlay = Some(Overlay::Models(ModelPicker {
            entries: None,
            filter: String::new(),
            sel: 0,
            rx: Some(rx),
        }));
    }

    /// The service: the attached one, or the one on this computer (started if needed).
    async fn service(
        remote: Option<Arc<pigeon_client::Client>>,
    ) -> anyhow::Result<Arc<pigeon_client::Client>> {
        match remote {
            Some(c) => Ok(c),
            None => Ok(Arc::new(
                pigeon_client::Client::connect_or_start(&pigeon_protocol::default_endpoint())
                    .await?,
            )),
        }
    }

    /// Where background work reports to this screen.
    fn events_tx(&self) -> tokio::sync::mpsc::UnboundedSender<AgentEvent> {
        match &self.remote {
            Some(r) => r.tx.clone(),
            None => self.event_tx.clone(),
        }
    }

    fn approve_plan(&mut self, start: Option<&'static str>) {
        let Some(plan) = self.plan.take() else { return };
        let agent_id = self.remote.as_ref().and_then(|r| r.id());
        let client = self.remote.as_ref().map(|r| r.client.clone());
        let agent = self.agent.clone();
        let tx = self.events_tx();
        let project = self.cwd.display().to_string();
        tokio::spawn(async move {
            let local = agent_id.is_none();
            let mut params = serde_json::json!({"agent_id": agent_id, "draft_id": plan.id, "revision": plan.revision});
            if local {
                params["draft"] = serde_json::json!(plan);
                params["project"] = serde_json::json!(project);
            }
            let r: anyhow::Result<_> = async {
                let c = Self::service(client).await?;
                let t: pigeon_protocol::tickets::Ticket = c
                    .call(pigeon_protocol::methods::TICKETS_APPROVE, params)
                    .await?;
                Ok((c, t))
            }
            .await;
            match r {
                Ok((c, t)) => {
                    if local {
                        agent.lock().await.plan_approved(&plan.id);
                    }
                    let _ = tx.send(AgentEvent::Warning(format!(
                        "Created {} {} and its tickets. `/tickets` lists them.",
                        t.label(),
                        t.title
                    )));
                    if let Some(mode) = start {
                        let r: anyhow::Result<pigeon_protocol::tickets::Ticket> = c
                            .call(
                                pigeon_protocol::methods::TICKETS_START,
                                serde_json::json!({"id": t.id, "mode": mode}),
                            )
                            .await;
                        let _ = tx.send(match r {
                            Ok(_) => AgentEvent::Warning(
                                "Work started in the background service. `pigeon approvals` lists what its sessions ask.".into(),
                            ),
                            Err(e) => AgentEvent::Error(service_error("Could not start", &e)),
                        });
                    }
                }
                Err(e) => {
                    let _ = tx.send(AgentEvent::Error(service_error(
                        "Could not create the tickets",
                        &e,
                    )));
                    // Still waiting for approval.
                    let _ = tx.send(AgentEvent::Plan(Box::new(plan)));
                }
            }
        });
    }

    fn show_tickets(&mut self) {
        let client = self.remote.as_ref().map(|r| r.client.clone());
        let tx = self.events_tx();
        let project = self.cwd.display().to_string();
        tokio::spawn(async move {
            let r: anyhow::Result<Vec<pigeon_protocol::tickets::Ticket>> = async {
                Self::service(client)
                    .await?
                    .call(
                        pigeon_protocol::methods::TICKETS_LIST,
                        serde_json::json!({"project": project}),
                    )
                    .await
            }
            .await;
            let _ = tx.send(match r {
                Ok(t) if t.is_empty() => {
                    AgentEvent::Warning("This project has no tickets yet.".into())
                }
                Ok(t) => AgentEvent::Warning(format!(
                    "Tickets\n{}",
                    pigeon_protocol::tickets::tree_text(&t).trim_end()
                )),
                Err(e) => AgentEvent::Error(service_error("Could not list the tickets", &e)),
            });
        });
    }

    pub fn model_rows(&self, mp: &ModelPicker) -> Vec<ModelRow> {
        model_rows(mp.entries.as_deref(), &mp.filter, &self.model_label)
    }

    pub fn switch_model(&mut self, name: &str) {
        if let Some(r) = &mut self.remote {
            r.set_model(name);
            self.model_label = name.to_string();
            self.model_id = name
                .split_once(':')
                .map(|(_, m)| m.to_string())
                .unwrap_or_default();
            self.needs_model = false;
            self.overlay = None;
            self.toast(format!("Model: {}", pigeon_core::model_name(name)));
            if let Some(next) = self.queue.pop_front() {
                self.chat_scroll = 0;
                self.launch(next);
            }
            return;
        }
        let Ok(mut a) = self.agent.try_lock() else {
            self.toast("Wait for the current request to finish (or Esc) before switching models.");
            return;
        };
        match self.runtime.provider(name) {
            Ok((p, choice)) => {
                a.set_provider(p, choice.model.clone(), choice.label.clone());
                if let Some(e) = choice.effort.and_then(|e| e.parse().ok()) {
                    a.config.effort = Some(e);
                }
                drop(a);
                // Whether the new model reads images (may ask a local server).
                let (agent, rt, l) = (
                    self.agent.clone(),
                    self.runtime.clone(),
                    choice.label.clone(),
                );
                tokio::spawn(async move {
                    let v = rt.vision(&l).await;
                    let w = rt.context_window(&l).await;
                    let mut a = agent.lock().await;
                    a.config.vision = v;
                    a.config.context_window = w;
                    a.config.context_window_guessed = pigeon_config::pricing::window_guessed(&l);
                });
                self.model_label = choice.label.clone();
                self.model_id = choice.model;
                self.needs_model = false;
                self.overlay = None;
                self.toast(format!("Model: {}", pigeon_core::model_name(&choice.label)));
                if let Some(next) = self.queue.pop_front() {
                    self.chat_scroll = 0;
                    self.launch(next);
                }
            }
            Err(e) => {
                drop(a);
                self.overlay = None;
                self.notice(Level::Error, format!("{e:#}"));
            }
        }
    }

    pub fn run_command(&mut self, cmd: &str) {
        let (name, arg) = cmd
            .split_once(' ')
            .map(|(a, b)| (a, b.trim()))
            .unwrap_or((cmd, ""));
        match name {
            "/model" if !arg.is_empty() => self.switch_model(arg),
            "/model" => self.open_models(),
            "/plan" => match self.plan {
                Some(_) if !self.busy => self.overlay = Some(Overlay::Plan { sel: 0 }),
                Some(_) => self.toast("Wait for the session to finish first."),
                None => self.toast("No plan is waiting. Ask for one in Plan only mode."),
            },
            "/tickets" => self.show_tickets(),
            "/mode" => match arg.parse::<Mode>() {
                Ok(Mode::Bypass) => self.overlay = Some(Overlay::BypassConfirm { sel: 0 }),
                Ok(m) => self.set_mode(m),
                Err(_) => {
                    let now = self.mode();
                    let sel = Mode::ALL.iter().position(|m| *m == now).unwrap_or(0);
                    self.overlay = Some(Overlay::Modes { sel });
                }
            },
            "/skills" => {
                self.reload_skills();
                self.overlay = Some(Overlay::Skills {
                    filter: arg.to_string(),
                    sel: 0,
                });
            }
            "/theme" => {
                let sel = self
                    .themes
                    .iter()
                    .position(|t| t.id == self.theme_id)
                    .unwrap_or(0);
                self.overlay = Some(Overlay::Themes {
                    sel,
                    before: self.theme_id.clone(),
                });
            }
            "/resume" | "/clear" if self.remote.is_some() => self.toast(
                "Not available while attached. Use `pigeon sessions new` or the desktop app.",
            ),
            "/resume" => {
                let list = session::list_sessions(&self.dirs.sessions_for(&self.cwd));
                if list.is_empty() {
                    self.toast("No saved sessions in this directory yet.");
                } else {
                    self.overlay = Some(Overlay::Resume { list, sel: 0 });
                }
            }
            "/clear" => self.clear(),
            "/compact" => self.compact_command(arg),
            "/memory" => {
                let (project, global) = pigeon_config::memory_stores(&self.runtime.dirs, &self.cwd);
                let mut text = String::new();
                for st in [&project, &global] {
                    let all = st.list();
                    text.push_str(&format!(
                        "{} memory ({} saved, {}):\n",
                        st.scope,
                        all.len(),
                        st.dir.display()
                    ));
                    for m in all {
                        text.push_str(&format!("  {} — {}\n", m.name, m.description));
                    }
                }
                text.push_str("Add one with `# note`; manage them with `pigeon memory`.");
                self.notice(Level::Info, text);
            }
            "/mcp" => self.mcp_command(arg),
            "/tasks" => self.tasks_command(arg),
            "/debug" => self.debug_command(arg),
            "/context" => {
                self.viewer.tab = Tab::Context;
                self.open_viewer();
                if let Ok(a) = self.agent.try_lock() {
                    self.viewer.context = Some(a.context_breakdown());
                }
            }
            "/cost" | "/usage" => {
                let u = self.usage.clone();
                let total_in = u.input + u.cache_read + u.cache_write;
                let cached = (u.cache_read * 100).checked_div(total_in).unwrap_or(0);
                self.notice(
                    Level::Info,
                    format!(
                        "This session: {} input ({cached}% read from the prompt cache), {} output tokens; {} towards budgets. `pigeon usage` shows totals by day, project and model.",
                        human_tokens(total_in),
                        human_tokens(u.output),
                        human_tokens(pigeon_core::budget::weighted(&u))
                    ),
                );
            }
            "/budget" => self.budget_command(arg),
            "/copy" => match self.last_reply() {
                Some(t) => self.copy_text(&t),
                None => self.toast("There is no reply to copy yet."),
            },
            "/events" => {
                self.viewer.tab = Tab::Events;
                self.open_viewer();
            }
            "/help" => self.overlay = Some(Overlay::Help),
            "/exit" | "/quit" => self.should_quit = true,
            _ => self.toast(format!("Unknown command {name}. Type / to see the list.")),
        }
    }

    /// Look for skills again, with the settings as they are now.
    fn reload_skills(&mut self) {
        let disabled = match pigeon_config::load(&self.dirs, &self.cwd) {
            Ok(l) => l.config.skills.disabled,
            Err(_) => self.runtime.cfg.skills.disabled.clone(),
        };
        self.skills = pigeon_config::skills::discover(&self.dirs, &self.cwd, &disabled);
    }

    /// The skills the picker shows for `filter`.
    pub fn skill_rows(&self, filter: &str) -> Vec<&pigeon_core::skills::SkillEntry> {
        let f = filter.trim().to_lowercase();
        self.skills
            .iter()
            .filter(|s| {
                s.name.to_lowercase().contains(&f) || s.description.to_lowercase().contains(&f)
            })
            .collect()
    }

    fn switch_skill(&mut self, name: &str, on: bool) {
        if let Err(e) = pigeon_config::skills::set_enabled(&self.dirs, name, on) {
            self.toast(format!("Can't change {name}: {e:#}"));
            return;
        }
        self.reload_skills();
        let now = self.skills.iter().any(|s| s.name == name && s.enabled);
        self.toast(if now != on {
            format!("{name} stays off: this project's settings switch it off.")
        } else {
            format!(
                "{name} is {}. The agent sees the change in new sessions.",
                if on { "on" } else { "off" }
            )
        });
    }

    /// Save a `#` note: 0 project memory, 1 global memory, 2 the project's PIGEON.md.
    fn remember(&mut self, text: &str, where_: usize) {
        let saved = match where_ {
            2 => {
                let path = self.cwd.join("PIGEON.md");
                let old = std::fs::read_to_string(&path).unwrap_or_default();
                let sep = if old.is_empty() || old.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                std::fs::write(&path, format!("{old}{sep}- {text}\n"))
                    .map(|_| format!("Added to {}.", path.display()))
                    .map_err(anyhow::Error::from)
            }
            _ => {
                let (project, global) = pigeon_config::memory_stores(&self.runtime.dirs, &self.cwd);
                let (st, kind) = if where_ == 1 {
                    (global, "user")
                } else {
                    (project, "project")
                };
                let name = pigeon_core::memory::slug(text);
                let desc: String = text.chars().take(120).collect();
                st.save(&name, &desc, kind, text)
                    .map(|_| format!("Saved to {} memory as '{name}'.", st.scope))
            }
        };
        match saved {
            Ok(msg) => {
                // The running conversation learns it too (appended, cache-friendly).
                if let Ok(mut a) = self.agent.try_lock() {
                    a.messages.push(pigeon_core::Message::user_text(format!(
                        "(The user saved this note to memory: {text})"
                    )));
                }
                self.toast(msg);
            }
            Err(e) => self.toast(format!("Couldn't save the note: {e:#}")),
        }
    }

    fn budget_command(&mut self, arg: &str) {
        let Ok(mut a) = self.agent.try_lock() else {
            self.toast("Wait for the current request to finish (or Esc) first.");
            return;
        };
        let arg = arg.trim();
        if !arg.is_empty() {
            match pigeon_core::budget::parse_tokens(arg) {
                Some(0) | None if arg != "off" => {
                    drop(a);
                    self.toast("Give a number of tokens, e.g. /budget 5M (or /budget off).");
                    return;
                }
                n => a.config.budget.per_agent = n.filter(|n| *n > 0),
            }
        }
        let used = pigeon_core::budget::weighted(&a.usage);
        let today = a.usage_sink.as_ref().map(|s| s.today()).unwrap_or(0);
        let b = a.config.budget.clone();
        drop(a);
        let lim = |l: Option<u64>| {
            l.map(pigeon_core::budget::human)
                .unwrap_or_else(|| "no limit".into())
        };
        self.notice(
            Level::Info,
            format!(
                "This session: {} of {}. Today, all sessions: {} of {}. Set limits with [budget] per_session / daily in config; /budget <tokens> changes this session's.",
                human_tokens(used),
                lim(b.per_agent),
                human_tokens(today),
                lim(b.daily)
            ),
        );
    }

    fn compact_command(&mut self, arg: &str) {
        if self.busy {
            self.toast("Wait for the current request to finish (or Esc) first.");
            return;
        }
        let instructions = arg.trim().to_string();
        if let Some(r) = &self.remote {
            r.compact(instructions);
            self.toast("Compacting…");
            return;
        }
        let tx = self.agent.try_lock().ok().map(|a| a.event_sender());
        let Some(tx) = tx else {
            self.toast("Wait for the current request to finish (or Esc) first.");
            return;
        };
        let agent = self.agent.clone();
        let cancel = CancellationToken::new();
        self.cancel = Some(cancel.clone());
        self.busy = true;
        self.turn_started = Some(Instant::now());
        self.toast("Compacting the conversation…");
        tokio::spawn(async move {
            let mut a = agent.lock().await;
            let instr = (!instructions.is_empty()).then_some(instructions.as_str());
            let r = a.compact(instr, false, &cancel).await;
            drop(a);
            if let Err(e) = r {
                let _ = tx.send(AgentEvent::Warning(format!("Couldn't compact: {e:#}")));
            }
            let _ = tx.send(AgentEvent::TurnFinished {
                stop: pigeon_core::StopReason::EndTurn,
                duration_ms: 0,
            });
        });
    }

    fn clear(&mut self) {
        let Ok(mut a) = self.agent.try_lock() else {
            self.toast("Wait for the current request to finish (or Esc) first.");
            return;
        };
        self.todos.clear();
        match SessionWriter::create(
            &self.dirs.sessions_for(&self.cwd),
            &self.cwd,
            &self.model_label,
        ) {
            Ok(w) => {
                a.messages.clear();
                a.ctx.processes.forget_reports();
                a.usage = Usage::default();
                a.last_input_tokens = 0;
                self.session_id = w.id.clone();
                a.set_session(w);
            }
            Err(e) => {
                drop(a);
                self.notice(
                    Level::Error,
                    format!("could not start a new session: {e:#}"),
                );
                return;
            }
        }
        drop(a);
        self.items.clear();
        self.usage = Usage::default();
        self.ctx_tokens = 0;
        self.viewer = Viewer {
            tab: Tab::Diff,
            follow: true,
            file: None,
            diff: None,
            output: None,
            context: None,
            scroll: 0,
            side_by_side: false,
        };
        self.toast("Started a fresh conversation. The previous one is saved (/resume).");
    }

    fn resume(&mut self, info: &SessionInfo) {
        let Ok(mut a) = self.agent.try_lock() else {
            self.toast("Wait for the current request to finish first.");
            return;
        };
        match (
            session::load_messages(&info.path),
            SessionWriter::open(&info.path),
        ) {
            (Ok((msgs, model)), Ok(w)) => {
                self.items = items_from_history(&msgs);
                self.todos = session::load_todos(&info.path);
                a.messages = msgs;
                a.ctx.processes.forget_reports();
                self.session_id = w.id.clone();
                a.set_session(w);
                drop(a);
                self.toast(format!("Resumed: {}", info.title));
                if let Some(m) = model.filter(|m| *m != self.model_label && m != "none") {
                    self.switch_model(&m);
                }
            }
            (Err(e), _) | (_, Err(e)) => {
                drop(a);
                self.notice(Level::Error, format!("could not open the session: {e:#}"));
            }
        }
    }

    pub fn apply_theme(&mut self, id: &str) {
        if let Some(t) = self.themes.iter().find(|t| t.id == id) {
            self.theme = t.for_depth(self.depth);
            self.theme_id = id.to_string();
            self.editor.restyle(&self.theme);
            for i in &self.items {
                if let Item::Assistant { cache, .. } = i {
                    *cache.borrow_mut() = None;
                }
            }
        }
    }

    // ---------------------------------------------------------------- keys

    /// Scroll the chat; positive values move up (towards older messages).
    pub fn scroll_chat(&mut self, lines: isize) {
        self.chat_scroll = (self.chat_scroll as isize + lines).max(0) as usize;
    }

    /// Scroll the viewer; positive values move up. Output and Events are
    /// anchored to their newest line, the other tabs to their first line.
    pub fn scroll_viewer(&mut self, lines: isize) {
        let from_bottom = matches!(self.viewer.tab, Tab::Output | Tab::Events);
        let delta = if from_bottom { lines } else { -lines };
        self.viewer.scroll = (self.viewer.scroll as isize + delta).max(0) as usize;
    }

    pub fn on_mouse(&mut self, m: crossterm::event::MouseEvent) {
        use crossterm::event::{MouseButton, MouseEventKind};
        let pos = ratatui::layout::Position {
            x: m.column,
            y: m.row,
        };
        let up = match m.kind {
            MouseEventKind::ScrollUp => Some(true),
            MouseEventKind::ScrollDown => Some(false),
            _ => None,
        };
        if self.overlay.is_some() {
            if let Some(up) = up {
                let code = if up { KeyCode::Up } else { KeyCode::Down };
                self.overlay_key(KeyEvent::new(code, KeyModifiers::NONE));
            }
            return;
        }
        if let Some(up) = up {
            self.selection = None;
            let step = if up { 3 } else { -3 };
            if self.viewer_rect.contains(pos) {
                self.scroll_viewer(step);
            } else if self.chat_rect.contains(pos) || self.editor_rect.contains(pos) {
                self.scroll_chat(step);
            }
            return;
        }
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.selection = None;
                let pane = if self.chat_text_rect.contains(pos) {
                    Some(Pane::Chat)
                } else if self.viewer_text_rect.contains(pos) {
                    Some(Pane::Viewer)
                } else {
                    None
                };
                if let Some(pane) = pane {
                    self.selection = Some(Selection {
                        pane,
                        anchor: (pos.x, pos.y),
                        head: (pos.x, pos.y),
                        dragging: true,
                    });
                }
                if self.viewer_rect.contains(pos) {
                    self.focus = Focus::Viewer;
                } else if self.chat_rect.contains(pos) {
                    self.focus = Focus::Chat;
                } else if self.editor_rect.contains(pos) {
                    self.focus = Focus::Editor;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(sel) = &mut self.selection
                    && sel.dragging
                {
                    let r = match sel.pane {
                        Pane::Chat => self.chat_text_rect,
                        Pane::Viewer => self.viewer_text_rect,
                    };
                    let x = pos.x.clamp(r.x, r.x + r.width.saturating_sub(1));
                    let y = pos.y.clamp(r.y, r.y + r.height.saturating_sub(1));
                    sel.head = (x, y);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(sel) = &mut self.selection {
                    sel.dragging = false;
                    if sel.anchor == sel.head {
                        self.selection = None;
                    } else {
                        let text = self.selected_text();
                        self.copy_text(&text);
                    }
                }
            }
            _ => {}
        }
    }

    /// The text under the current selection, as drawn on screen.
    pub fn selected_text(&self) -> String {
        let Some(sel) = self.selection else {
            return String::new();
        };
        let (rect, cells) = match sel.pane {
            Pane::Chat => (self.chat_text_rect, &self.chat_cells),
            Pane::Viewer => (self.viewer_text_rect, &self.viewer_cells),
        };
        let ((sx, sy), (ex, ey)) = sel.ordered();
        let mut lines = Vec::new();
        for y in sy..=ey {
            let Some(row) = cells.get((y - rect.y) as usize) else {
                continue;
            };
            let from = if y == sy { (sx - rect.x) as usize } else { 0 };
            let to = if y == ey {
                (ex - rect.x) as usize + 1
            } else {
                row.len()
            };
            let mut line = String::new();
            let mut skip = 0;
            for cell in row.iter().take(to.min(row.len())).skip(from) {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                line.push_str(cell);
                // A wide character fills two cells; skip the filler.
                skip = crate::render::width(cell).saturating_sub(1);
            }
            // The chat's marks aren't part of the text.
            if sel.pane == Pane::Chat {
                for mark in ["● ", "❯ "] {
                    if let Some(rest) = line.strip_prefix(mark) {
                        line = format!("  {rest}");
                    }
                }
            }
            lines.push(line.trim_end().to_string());
        }
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        // Drop the indentation every line shares (the chat indents replies),
        // keeping relative indentation inside code.
        let indent = lines
            .iter()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.len() - l.trim_start_matches(' ').len())
            .min()
            .unwrap_or(0);
        lines
            .iter()
            .map(|l| l.get(indent..).unwrap_or("").to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn copy_text(&mut self, text: &str) {
        if text.trim().is_empty() {
            self.toast("Nothing to copy.");
            return;
        }
        let n = text.lines().count();
        let what = if n == 1 {
            "1 line".to_string()
        } else {
            format!("{n} lines")
        };
        match crate::clipboard::copy(text) {
            Ok(_) => self.toast(format!("Copied {what}.")),
            Err(e) => self.toast(format!("Copied {what}: {e}.")),
        }
    }

    /// Text of the latest assistant reply.
    fn last_reply(&self) -> Option<String> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Assistant { text, .. } => Some(text.clone()),
            _ => None,
        })
    }

    /// Everything shown in the current viewer tab, without line numbers.
    fn viewer_text(&self) -> Option<String> {
        match self.viewer.tab {
            Tab::File => self.viewer.file.as_ref().map(|(_, _, t)| t.clone()),
            Tab::Diff => self.viewer.diff.as_ref().map(|(_, u, ..)| u.clone()),
            Tab::Output => self
                .viewer
                .output
                .as_ref()
                .map(|(_, title, t, _)| format!("{title}\n{t}")),
            Tab::Events => Some(
                self.events_log
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            Tab::Plan => Some(plan_text(&self.todos)),
            Tab::Processes => Some(self.processes_text()),
            Tab::Problems => Some(self.problems_text()),
            Tab::Debug => Some(self.debug_text()),
            Tab::Context => None,
        }
    }

    pub fn on_paste(&mut self, text: String) {
        // Terminals paste dropped files as their paths: attach images.
        if self.overlay.is_none() && !self.read_only {
            let paths = image_paths(&text);
            if !paths.is_empty() {
                self.focus = Focus::Editor;
                for p in paths {
                    self.attach_image(&p);
                }
                return;
            }
        }
        if self.overlay.is_none() && !self.read_only {
            self.focus = Focus::Editor;
            self.editor.paste(&text);
            self.update_popup();
        }
    }

    pub fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);

        if ctrl && k.code == KeyCode::Char('c') {
            if self.selection.is_some() {
                let text = self.selected_text();
                self.copy_text(&text);
                self.selection = None;
                return;
            }
            if self.focus == Focus::Editor && self.editor.copy_selection() {
                self.toast("Copied.");
                return;
            }
            if self.quit_armed.is_some_and(|t| t.elapsed().as_secs() < 2) {
                self.should_quit = true;
            } else {
                self.quit_armed = Some(Instant::now());
                self.toast("Press Ctrl+C again to quit.");
            }
            return;
        }

        self.selection = None;
        if self.overlay.is_some() {
            self.overlay_key(k);
            return;
        }
        if self.ask.is_some() && self.ask_key(k) {
            return;
        }
        if self.question.is_some() && self.question_key(k) {
            return;
        }
        if let Some(s) = &self.step {
            let r = match k.code {
                KeyCode::Char('c') | KeyCode::Enter => Some(StepReply::Continue),
                KeyCode::Char('s') => Some(StepReply::Skip),
                KeyCode::Char('a') | KeyCode::Esc => Some(StepReply::Abort),
                _ => None,
            };
            if let Some(r) = r {
                s.reply(r);
                self.step = None;
            }
            return;
        }

        if ctrl && k.code == KeyCode::Char('b') && self.busy {
            self.background_command();
            return;
        }

        match k.code {
            KeyCode::Esc => {
                if self.popup.take().is_some() {
                    return;
                }
                if self.busy {
                    self.interrupt();
                } else if self.narrow_viewer && !self.last_wide {
                    self.narrow_viewer = false;
                    self.focus = Focus::Editor;
                } else if self.focus != Focus::Editor {
                    self.focus = Focus::Editor;
                    self.selected_tool = None;
                }
                return;
            }
            KeyCode::BackTab => {
                let m = self.mode().next();
                self.set_mode(m);
                return;
            }
            KeyCode::Char('p') if ctrl => {
                self.open_models();
                return;
            }
            KeyCode::Char('v') if ctrl && self.focus == Focus::Editor && !self.read_only => {
                self.paste_image();
                return;
            }
            KeyCode::Backspace
                if self.focus == Focus::Editor
                    && self.editor.text().is_empty()
                    && !self.attachments.is_empty() =>
            {
                self.attachments.pop();
                self.toast(match self.attachments.len() {
                    0 => "Removed the image.".to_string(),
                    n => format!("Removed the last image; {n} left."),
                });
                return;
            }
            KeyCode::Char('\\') | KeyCode::Char('4') if ctrl => {
                // Some terminals send Ctrl+\ as Ctrl+4.
                self.toggle_viewer();
                return;
            }
            KeyCode::F(12) => {
                self.viewer.tab = Tab::Events;
                self.open_viewer();
                return;
            }
            KeyCode::Char('o') if ctrl => {
                let last = self.items.iter().rposition(|i| matches!(i, Item::Tool(_)));
                if let Some(i) = last {
                    self.open_tool(i);
                }
                return;
            }
            KeyCode::Char('1') if alt => {
                self.focus = Focus::Chat;
                return;
            }
            KeyCode::Char('2') if alt => {
                self.focus = Focus::Viewer;
                self.open_viewer();
                return;
            }
            KeyCode::Char('3') if alt => {
                self.focus = Focus::Editor;
                return;
            }
            KeyCode::PageUp => {
                if self.focus == Focus::Viewer {
                    self.scroll_viewer(15);
                } else {
                    self.scroll_chat(15);
                }
                return;
            }
            KeyCode::PageDown => {
                if self.focus == Focus::Viewer {
                    self.scroll_viewer(-15);
                } else {
                    self.scroll_chat(-15);
                }
                return;
            }
            _ => {}
        }

        match self.focus {
            Focus::Editor => self.editor_key(k),
            Focus::Chat => self.chat_key(k),
            Focus::Viewer => self.viewer_key(k),
        }
    }

    pub fn viewer_open(&self) -> bool {
        if self.last_wide {
            self.show_viewer
        } else {
            self.narrow_viewer
        }
    }

    /// Show the viewer: beside the chat, or over it on narrow screens.
    fn open_viewer(&mut self) {
        if self.last_wide {
            self.show_viewer = true;
        } else {
            self.narrow_viewer = true;
        }
    }

    fn toggle_viewer(&mut self) {
        if !self.viewer_open() {
            self.open_viewer();
            return;
        }
        self.show_viewer = false;
        self.narrow_viewer = false;
        if self.focus == Focus::Viewer {
            self.focus = Focus::Editor;
        }
    }

    /// Select a step; the viewer shows it if it is open.
    fn select_tool(&mut self, idx: usize) {
        let open = (self.show_viewer, self.narrow_viewer);
        self.open_tool(idx);
        (self.show_viewer, self.narrow_viewer) = open;
    }

    fn open_tool(&mut self, idx: usize) {
        if let Some(Item::Tool(t)) = self.items.get(idx) {
            let (id, name, out, prev) = (
                t.id.clone(),
                t.name.clone(),
                t.output.clone(),
                t.preview.clone(),
            );
            self.selected_tool = Some(idx);
            self.viewer.follow = false;
            self.open_viewer();
            self.show_preview(&id, &name, &out, prev.as_ref(), true);
        }
    }

    fn chat_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let tools: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| matches!(i, Item::Tool(_)))
            .map(|(i, _)| i)
            .collect();
        match k.code {
            KeyCode::Left if ctrl => self.split = self.split.saturating_sub(5).max(30),
            KeyCode::Right if ctrl => self.split = (self.split + 5).min(75),
            KeyCode::Up => {
                let next = match self.selected_tool {
                    None => tools.last().copied(),
                    Some(s) => tools.iter().rev().find(|&&i| i < s).copied().or(Some(s)),
                };
                if let Some(n) = next {
                    self.select_tool(n);
                }
            }
            KeyCode::Down => {
                if let Some(s) = self.selected_tool
                    && let Some(n) = tools.iter().find(|&&i| i > s).copied()
                {
                    self.select_tool(n);
                }
            }
            KeyCode::Home => self.chat_scroll = usize::MAX / 2,
            KeyCode::End => self.chat_scroll = 0,
            KeyCode::Enter => {
                if let Some(s) = self.selected_tool {
                    self.open_tool(s);
                    self.focus = Focus::Viewer;
                }
            }
            KeyCode::Char('y') if !ctrl => {
                let text = match self.selected_tool.and_then(|i| self.items.get(i)) {
                    Some(Item::Tool(t)) => Some(t.output.clone()),
                    _ => self.last_reply(),
                };
                match text {
                    Some(t) => self.copy_text(&t),
                    None => self.toast("Nothing to copy yet."),
                }
            }
            KeyCode::Char(c) if !ctrl => {
                self.focus = Focus::Editor;
                self.editor
                    .handle_key(KeyEvent::new(KeyCode::Char(c), k.modifiers));
                self.update_popup();
            }
            _ => {}
        }
    }

    fn viewer_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let idx = TABS.iter().position(|t| *t == self.viewer.tab).unwrap_or(0);
        match k.code {
            KeyCode::Left if ctrl => self.split = self.split.saturating_sub(5).max(30),
            KeyCode::Right if ctrl => self.split = (self.split + 5).min(75),
            KeyCode::Left => {
                self.viewer.tab = TABS[(idx + TABS.len() - 1) % TABS.len()];
                self.viewer.scroll = 0;
            }
            KeyCode::Right | KeyCode::Tab => {
                self.viewer.tab = TABS[(idx + 1) % TABS.len()];
                self.viewer.scroll = 0;
            }
            KeyCode::Up => self.scroll_viewer(1),
            KeyCode::Down => self.scroll_viewer(-1),
            KeyCode::Home => self.scroll_viewer(100_000),
            KeyCode::End => self.scroll_viewer(-100_000),
            KeyCode::Char('f') => {
                self.viewer.follow = !self.viewer.follow;
                self.toast(if self.viewer.follow {
                    "Viewer follows the agent."
                } else {
                    "Viewer pinned."
                });
            }
            KeyCode::Char('d') => self.viewer.side_by_side = !self.viewer.side_by_side,
            KeyCode::Char('y') => match self.viewer_text() {
                Some(t) => self.copy_text(&t),
                None => self.toast("Nothing to copy in this tab."),
            },
            KeyCode::Char(c @ '1'..='5') => {
                self.viewer.tab = TABS[(c as u8 - b'1') as usize];
                self.viewer.scroll = 0;
            }
            KeyCode::Char(c) if !ctrl => {
                self.focus = Focus::Editor;
                self.editor
                    .handle_key(KeyEvent::new(KeyCode::Char(c), k.modifiers));
                self.update_popup();
            }
            _ => {}
        }
    }

    fn editor_key(&mut self, k: KeyEvent) {
        if self.read_only {
            return;
        }
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        // Popup navigation.
        if let Some(p) = &mut self.popup {
            match k.code {
                KeyCode::Up => {
                    p.sel = p.sel.saturating_sub(1);
                    self.preview_popup_file();
                    return;
                }
                KeyCode::Down => {
                    if p.sel + 1 < p.items.len() {
                        p.sel += 1;
                    }
                    self.preview_popup_file();
                    return;
                }
                KeyCode::Tab | KeyCode::Enter if !shift && !alt => {
                    let kind = p.kind;
                    let choice = p.items.get(p.sel).map(|i| i.0.clone());
                    self.popup = None;
                    if let Some(c) = choice {
                        match kind {
                            PopupKind::Files => self.editor.replace_token(&format!("@{c} ")),
                            PopupKind::Slash => {
                                self.editor.set_text("");
                                self.run_command(&c);
                            }
                        }
                    }
                    return;
                }
                _ => {}
            }
        }
        match k.code {
            KeyCode::Enter if shift || alt => self.editor.insert_newline(),
            KeyCode::Enter => self.submit(),
            KeyCode::Char('?')
                if self.editor.text().is_empty()
                    && self.ask.is_none()
                    && self.question.is_none() =>
            {
                self.overlay = Some(Overlay::Help);
            }
            _ => {
                if let EditorAction::Unhandled = self.editor.handle_key(k) {
                    match k.code {
                        KeyCode::Up => self.scroll_chat(1),
                        KeyCode::Down => self.scroll_chat(-1),
                        _ => {}
                    }
                }
            }
        }
        self.update_popup();
    }

    fn preview_popup_file(&mut self) {
        let Some(p) = &self.popup else { return };
        if p.kind != PopupKind::Files {
            return;
        }
        if let Some((f, _)) = p.items.get(p.sel) {
            let path = self.cwd.join(f);
            if let Ok(text) = std::fs::read_to_string(&path) {
                let text: String = text.lines().take(300).map(|l| format!("{l}\n")).collect();
                self.viewer.file = Some((f.clone(), 1, text));
                self.viewer.tab = Tab::File;
                self.viewer.scroll = 0;
            }
        }
    }

    pub fn update_popup(&mut self) {
        let Some((_, tok)) = self.editor.token_at_cursor() else {
            self.popup = None;
            return;
        };
        if let Some(q) = tok.strip_prefix('@') {
            let q = q.to_lowercase();
            let mut items: Vec<(String, String)> = self
                .files
                .iter()
                .filter(|f| fuzzy(&q, &f.to_lowercase()))
                .take(8)
                .map(|f| (f.clone(), String::new()))
                .collect();
            items.sort_by_key(|(f, _)| (!f.to_lowercase().contains(&q), f.len()));
            if let Some(h) = &self.mcp {
                items.extend(
                    h.resources()
                        .into_iter()
                        .map(|(s, r)| (format!("{s}:{}", r.uri), r.name.clone()))
                        .filter(|(m, n)| {
                            fuzzy(&q, &m.to_lowercase()) || fuzzy(&q, &n.to_lowercase())
                        })
                        .take(6),
                );
            }
            if items.is_empty() {
                self.popup = None;
            } else {
                let sel = self
                    .popup
                    .as_ref()
                    .filter(|p| p.kind == PopupKind::Files)
                    .map(|p| p.sel.min(items.len() - 1))
                    .unwrap_or(0);
                self.popup = Some(Popup {
                    kind: PopupKind::Files,
                    items,
                    sel,
                });
                self.preview_popup_file();
            }
        } else {
            let mut items: Vec<(String, String)> = COMMANDS
                .iter()
                .filter(|(c, _)| c.starts_with(tok.as_str()))
                .map(|(c, d)| (c.to_string(), d.to_string()))
                .collect();
            if let Some(h) = &self.mcp {
                items.extend(
                    h.prompt_commands()
                        .into_iter()
                        .filter(|(c, _)| c.starts_with(tok.as_str()))
                        .map(|(c, d)| (c, format!("MCP prompt · {d}"))),
                );
            }
            items.extend(
                self.skills
                    .iter()
                    .filter(|s| s.enabled && format!("/{}", s.name).starts_with(tok.as_str()))
                    .map(|s| (format!("/{}", s.name), format!("skill · {}", s.description))),
            );
            // A command typed in full comes first: `/mode` before `/model`.
            items.sort_by_key(|(c, _)| *c != tok);
            if items.is_empty() {
                self.popup = None;
            } else {
                let sel = self
                    .popup
                    .as_ref()
                    .filter(|p| p.kind == PopupKind::Slash)
                    .map(|p| p.sel.min(items.len() - 1))
                    .unwrap_or(0);
                self.popup = Some(Popup {
                    kind: PopupKind::Slash,
                    items,
                    sel,
                });
            }
        }
    }

    fn submit(&mut self) {
        let raw = self.editor.text();
        if raw.trim().is_empty() {
            return;
        }
        // `/skill-name …` starts a skill: its instructions go with the message.
        let first = raw.split_whitespace().next().unwrap_or("").to_string();
        // `/mcp__server__prompt …`: expanded when sent (here, or by pigeond when attached).
        let is_prompt = first.starts_with("/mcp__")
            && (self.remote.is_some()
                || self
                    .mcp
                    .as_ref()
                    .is_some_and(|h| h.prompt_commands().iter().any(|(c, _)| *c == first)));
        if is_prompt {
            let full = self.editor.take();
            self.popup = None;
            if self.busy {
                self.enqueue(full.clone(), full);
            } else {
                self.start(full.clone(), full);
            }
            return;
        }
        if let Some(name) = first.strip_prefix('/')
            && !COMMANDS.iter().any(|(c, _)| *c == first)
            && self.skills.iter().any(|s| s.enabled && s.name == name)
        {
            let full = self.editor.take();
            self.popup = None;
            let prompt = if self.remote.is_some() {
                // pigeond expands it (same skill folders).
                full.clone()
            } else {
                pigeon_core::skills::expand_command(&self.skills, &full)
                    .unwrap_or_else(|| full.clone())
            };
            if self.busy {
                self.enqueue(full, prompt);
            } else {
                self.start(full, prompt);
            }
            return;
        }
        // `# note` saves a memory (no model call).
        if let Some(note) = raw.trim_start().strip_prefix('#')
            && !note.starts_with('#')
            && !note.trim().is_empty()
        {
            let text = note.trim().to_string();
            self.editor.take();
            self.popup = None;
            self.overlay = Some(Overlay::Remember { text, sel: 0 });
            return;
        }
        if raw.trim_start().starts_with('/') && !raw.contains('\n') {
            let cmd = raw.trim().to_string();
            self.editor.take();
            self.popup = None;
            self.run_command(&cmd);
            return;
        }
        let full = self.editor.take();
        self.popup = None;
        let prompt = self.attach_files(&full);
        if self.busy {
            self.enqueue(full, prompt);
            return;
        }
        self.start(full, prompt);
    }

    /// Append the contents of small `@path` files to the prompt.
    fn attach_files(&mut self, text: &str) -> String {
        let mut out = text.to_string();
        let mut attached = Vec::new();
        for word in text.split_whitespace() {
            let Some(p) = word.strip_prefix('@') else {
                continue;
            };
            let p = p.trim_end_matches([',', '.', ')', ';', ':']);
            if p.is_empty() || attached.contains(&p.to_string()) {
                continue;
            }
            let path = self.cwd.join(p);
            // Images are attached as images.
            if std::fs::read(&path).is_ok_and(|b| pigeon_core::image::is_image(&b)) {
                if self.attach_image(&path) {
                    attached.push(p.to_string());
                }
                continue;
            }
            if let Ok(meta) = std::fs::metadata(&path)
                && meta.is_file()
                && meta.len() <= 100_000
                && let Ok(content) = std::fs::read_to_string(&path)
            {
                out.push_str(&format!("\n\n<file path=\"{p}\">\n{content}\n</file>"));
                attached.push(p.to_string());
                if let Ok(a) = self.agent.try_lock() {
                    a.ctx.mark_read(&path, content.as_bytes());
                }
            }
        }
        out
    }

    /// The Processes tab: each background command, with the tail of the newest one's output.
    pub fn processes_text(&self) -> String {
        if self.processes.is_empty() {
            return "Long-running commands the agent starts in the background (dev servers, watchers, builds) show up here.".into();
        }
        let mut out = String::new();
        for p in &self.processes {
            let state = if p.running {
                "running".to_string()
            } else if p.killed {
                "stopped".into()
            } else {
                format!(
                    "exit {}",
                    p.exit_code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "?".into())
                )
            };
            out.push_str(&format!(
                "{}  {}  {}\n",
                p.id,
                state,
                p.command.lines().next().unwrap_or("")
            ));
        }
        if let Some(last) = self.processes.last()
            && let Some(p) = self.process_table.as_ref().and_then(|t| t.get(&last.id))
        {
            out.push_str(&format!(
                "\n── {} output ──\n{}",
                last.id,
                strip_ansi(&p.tail(6000))
            ));
        }
        out
    }

    pub fn problems_text(&self) -> String {
        if self.problems.is_empty() {
            return "Errors and warnings from language servers show up here after the agent edits a file.".into();
        }
        self.problems
            .iter()
            .map(|d| {
                format!(
                    "{}:{}:{} {}: {}{}",
                    d.file,
                    d.line,
                    d.column,
                    d.severity,
                    d.message,
                    d.source
                        .as_ref()
                        .map(|s| format!(" ({s})"))
                        .unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The Debug tab: where the program stopped, the code around it, the
    /// stack and local variables.
    pub fn debug_text(&self) -> String {
        let Some(d) = &self.debug else {
            return "When the agent debugs a program (the debug tool), where it stopped, the stack and variables show up here.".into();
        };
        let mut out = vec![format!("{} · {} · {}", d.language, d.program, d.state)];
        if let (Some(file), Some(line)) = (&d.file, d.line) {
            out.push(format!(
                "Stopped{} at {file}:{line}",
                d.reason
                    .as_ref()
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default()
            ));
            let path = {
                let p = std::path::Path::new(file);
                if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    self.cwd.join(p)
                }
            };
            if let Ok(text) = std::fs::read_to_string(&path) {
                let lines: Vec<&str> = text.lines().collect();
                let at = line as usize;
                let from = at.saturating_sub(4).max(1);
                let to = (at + 3).min(lines.len());
                out.push(String::new());
                for n in from..=to {
                    let mark = if n == at { "▶" } else { " " };
                    out.push(format!(
                        "{mark}{n:>5} │ {}",
                        lines.get(n - 1).unwrap_or(&"")
                    ));
                }
            }
        }
        if let Some(c) = d.exit_code {
            out.push(format!("Exited with code {c}"));
        }
        if !d.stack.is_empty() {
            out.push(String::new());
            out.push("Stack".into());
            out.extend(d.stack.iter().map(|f| format!("  {f}")));
        }
        if !d.variables.is_empty() {
            out.push(String::new());
            out.push("Variables".into());
            out.extend(d.variables.iter().map(|(k, v)| format!("  {k} = {v}")));
        }
        out.join("\n")
    }

    fn debug_command(&mut self, arg: &str) {
        if arg.trim() == "stop" {
            let hook = self
                .agent
                .try_lock()
                .ok()
                .and_then(|a| a.ctx.debug_stop.clone());
            match hook {
                Some(stop) if self.remote.is_none() => {
                    stop();
                    if let Some(d) = self.debug.as_mut()
                        && d.state != "exited"
                    {
                        d.state = "ended".into();
                    }
                    self.toast("Debug session ended.");
                }
                _ => self.toast("Debuggers of attached sessions are stopped from the desktop app."),
            }
            return;
        }
        self.viewer.tab = Tab::Debug;
        self.open_viewer();
        if self.debug.is_none() {
            self.toast("No debug session.");
        }
    }

    fn tasks_command(&mut self, arg: &str) {
        if let Some(id) = arg
            .strip_prefix("stop")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            match &self.process_table {
                Some(t) if t.stop(id) => self.toast(format!("Stopped {id}.")),
                Some(_) => self.toast(format!("No process {id}.")),
                None => self.toast(
                    "Background commands of attached sessions are stopped from the desktop app.",
                ),
            }
            return;
        }
        self.viewer.tab = Tab::Processes;
        self.open_viewer();
        if self.processes.is_empty() {
            self.toast("No background commands.");
        }
    }

    fn mcp_command(&mut self, arg: &str) {
        let Some(hub) = self.mcp.clone() else {
            self.toast(if self.remote.is_some() {
                "MCP servers of attached sessions are shown in the desktop app and `pigeon sessions`."
            } else {
                "No MCP servers. Add one with `pigeon mcp add` or `pigeon mcp add-preset playwright`."
            });
            return;
        };
        let (cmd, name) = arg
            .split_once(' ')
            .map(|(a, b)| (a, b.trim()))
            .unwrap_or((arg, ""));
        match cmd {
            "retry" if !name.is_empty() => {
                let n = name.to_string();
                tokio::spawn(async move { hub.connect(&n).await });
                self.toast(format!("Reconnecting {name}…"));
            }
            "login" if !name.is_empty() => {
                let server = pigeon_mcp::config::discover(&self.dirs, &self.cwd)
                    .into_iter()
                    .find(|s| s.name == name);
                let Some(pigeon_mcp::Transport::Http { url, .. }) = server.map(|s| s.transport)
                else {
                    self.toast(format!("{name} isn't a remote server."));
                    return;
                };
                let n = name.to_string();
                let tx = self.agent.try_lock().ok().map(|a| a.events_sender());
                tokio::spawn(async move {
                    let say = |m: String| {
                        if let Some(t) = &tx {
                            let _ = t.send(pigeon_core::AgentEvent::Warning(m));
                        }
                    };
                    match pigeon_mcp::auth::login(
                        &n,
                        &pigeon_mcp::config::expand(&url),
                        std::time::Duration::from_secs(300),
                    )
                    .await
                    {
                        Ok(login) => {
                            say(format!(
                                "Sign in to {n} in your browser. If it didn't open: {}",
                                login.url
                            ));
                            open_browser(&login.url);
                            match login.finish.await {
                                Ok(Ok(())) => {
                                    say(format!("Signed in to {n}. Connecting…"));
                                    hub.connect(&n).await;
                                }
                                Ok(Err(e)) => say(format!("Sign-in to {n} failed: {e:#}")),
                                Err(e) => say(format!("Sign-in to {n} failed: {e}")),
                            }
                        }
                        Err(e) => say(format!("Could not start the sign-in to {n}: {e:#}")),
                    }
                });
            }
            _ => {
                let mut lines = vec!["MCP servers:".to_string()];
                for s in hub.statuses() {
                    let st = match &s.status {
                        pigeon_mcp::Status::Ready {
                            tools,
                            prompts,
                            resources,
                        } => format!(
                            "ready · {tools} tools, {prompts} prompts, {resources} resources"
                        ),
                        pigeon_mcp::Status::Connecting => "connecting…".into(),
                        pigeon_mcp::Status::Disabled => "off".into(),
                        pigeon_mcp::Status::NeedsAuth => {
                            format!("needs sign-in · /mcp login {}", s.name)
                        }
                        pigeon_mcp::Status::Failed { error } => format!(
                            "failed · {} · /mcp retry {}",
                            error.lines().next().unwrap_or(""),
                            s.name
                        ),
                    };
                    lines.push(format!("  {}  ({})  {st}", s.name, s.source.label()));
                }
                lines.push("Logs: `pigeon mcp logs NAME`. Manage: `pigeon mcp`.".into());
                self.notice(Level::Info, lines.join("\n"));
            }
        }
    }

    fn close_question(&mut self) {
        if self.question.take().is_some_and(|q| q.typing) {
            self.editor
                .set_placeholder("Ask Pigeon… (@ files, / commands)");
        }
    }

    fn answer_question(&mut self, reply: pigeon_core::QuestionReply) {
        if let Some(q) = self.question.take() {
            q.ask.reply(reply);
            if q.typing {
                self.editor
                    .set_placeholder("Ask Pigeon… (@ files, / commands)");
            }
        }
    }

    /// Returns true when the key was used by the question card.
    fn question_key(&mut self, k: KeyEvent) -> bool {
        use pigeon_core::QuestionReply;
        let Some(st) = &mut self.question else {
            return false;
        };
        let n = st.ask.question.options.len();
        if st.typing {
            match k.code {
                KeyCode::Enter
                    if !k
                        .modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
                {
                    let text = self.editor.take();
                    if !text.trim().is_empty() {
                        self.answer_question(QuestionReply::Other {
                            text: text.trim().to_string(),
                        });
                    }
                }
                KeyCode::Esc => {
                    st.typing = false;
                    self.editor
                        .set_placeholder("Ask Pigeon… (@ files, / commands)");
                }
                _ => self.editor_key(k),
            }
            return true;
        }
        let multi = st.ask.question.multi_select;
        let label = |i: usize, st: &QuestionState| st.ask.question.options[i].label.clone();
        match k.code {
            KeyCode::Up => st.sel = st.sel.saturating_sub(1),
            KeyCode::Down => st.sel = (st.sel + 1).min(n),
            KeyCode::Char(' ') if multi && st.sel < n => st.picked[st.sel] = !st.picked[st.sel],
            KeyCode::Char(c @ '1'..='9') => {
                let i = (c as usize) - ('1' as usize);
                if i < n {
                    st.sel = i;
                    if multi {
                        st.picked[i] = !st.picked[i];
                    } else {
                        let l = label(i, st);
                        self.answer_question(QuestionReply::Chosen { labels: vec![l] });
                    }
                } else if i == n {
                    st.sel = n;
                    st.typing = true;
                    self.editor
                        .set_placeholder("Type your answer · Enter sends · Esc goes back");
                }
            }
            KeyCode::Enter if st.sel == n => {
                st.typing = true;
                self.focus = Focus::Editor;
                self.editor
                    .set_placeholder("Type your answer · Enter sends · Esc goes back");
            }
            KeyCode::Enter => {
                let labels: Vec<String> = if multi && st.picked.iter().any(|p| *p) {
                    (0..n)
                        .filter(|i| st.picked[*i])
                        .map(|i| label(i, st))
                        .collect()
                } else {
                    vec![label(st.sel, st)]
                };
                self.answer_question(QuestionReply::Chosen { labels });
            }
            KeyCode::Esc => self.answer_question(QuestionReply::Dismissed),
            KeyCode::PageUp | KeyCode::PageDown => return false,
            _ => {}
        }
        true
    }

    /// Returns true when the key was used by the permission prompt.
    fn ask_key(&mut self, k: KeyEvent) -> bool {
        let Some(st) = &mut self.ask else {
            return false;
        };
        if st.noting {
            match k.code {
                KeyCode::Enter
                    if !k
                        .modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
                {
                    let note = self.editor.take();
                    let st = self.ask.take().unwrap();
                    st.ask.reply(PermissionReply::Deny { note: Some(note) });
                    self.editor
                        .set_placeholder("Ask Pigeon… (@ files, / commands)");
                    return true;
                }
                KeyCode::Esc => {
                    let st = self.ask.take().unwrap();
                    st.ask.reply(PermissionReply::Deny { note: None });
                    self.editor
                        .set_placeholder("Ask Pigeon… (@ files, / commands)");
                    return true;
                }
                _ => {
                    self.editor_key(k);
                    return true;
                }
            }
        }
        let choice = match k.code {
            KeyCode::Up => {
                st.sel = st.sel.saturating_sub(1);
                None
            }
            KeyCode::Down => {
                st.sel = (st.sel + 1).min(2);
                None
            }
            KeyCode::Enter => Some(st.sel),
            KeyCode::Char('1') | KeyCode::Char('y') => Some(0),
            KeyCode::Char('2') | KeyCode::Char('a') => Some(1),
            KeyCode::Char('3') | KeyCode::Char('n') => Some(2),
            KeyCode::Esc => {
                let st = self.ask.take().unwrap();
                st.ask.reply(PermissionReply::Deny { note: None });
                return true;
            }
            // Show or hide the viewer.
            KeyCode::Char('\\') | KeyCode::Char('4')
                if k.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                return false;
            }
            // The first press opens the viewer; then it switches the diff's
            // layout, or closes the viewer where it covers the prompt.
            KeyCode::Char('d') => {
                let open = if self.last_wide {
                    self.show_viewer
                } else {
                    self.narrow_viewer
                };
                if !open || !self.last_wide {
                    self.toggle_viewer();
                    return true;
                } else {
                    self.viewer.side_by_side = !self.viewer.side_by_side;
                }
                None
            }
            KeyCode::PageUp | KeyCode::PageDown => return false,
            _ => None,
        };
        if let Some(c) = choice {
            match c {
                0 => self
                    .ask
                    .take()
                    .unwrap()
                    .ask
                    .reply(PermissionReply::AllowOnce),
                1 => self
                    .ask
                    .take()
                    .unwrap()
                    .ask
                    .reply(PermissionReply::AllowSession),
                _ => {
                    st.noting = true;
                    self.focus = Focus::Editor;
                    self.editor.set_placeholder(
                        "Tell Pigeon what to do instead (Enter sends, Esc just denies)",
                    );
                }
            }
        }
        true
    }

    pub fn ask_options(&self) -> [String; 3] {
        let Some(st) = &self.ask else {
            return Default::default();
        };
        if self.remote.is_some() {
            return [
                "Yes".into(),
                format!(
                    "Yes, and always allow `{}` in this project",
                    st.ask.summary.chars().take(40).collect::<String>()
                ),
                "No, and tell Pigeon what to do instead".into(),
            ];
        }
        let second = match st.ask.kind {
            ToolKind::Write => "Yes, and accept all edits this session".to_string(),
            ToolKind::Execute => {
                let sub = st.ask.summary.clone();
                match PermissionState::session_rule_for(&st.ask.tool, st.ask.kind, &sub)
                    .and_then(|r| r.pattern)
                {
                    Some(p) => format!(
                        "Yes, and always allow `{}` this session",
                        p.trim_end_matches('*')
                    ),
                    None => "Yes, and allow it for this session".into(),
                }
            }
            ToolKind::Observe => "Yes, and allow screenshots this session".to_string(),
            ToolKind::Control => "Yes, and allow mouse/keyboard control this session".to_string(),
            _ => format!(
                "Yes, and allow {} this session",
                pigeon_core::tool_label(&st.ask.tool)
            ),
        };
        [
            "Yes".into(),
            second,
            "No, and tell Pigeon what to do instead".into(),
        ]
    }

    fn overlay_key(&mut self, k: KeyEvent) {
        let Some(ov) = self.overlay.as_mut() else {
            return;
        };
        match ov {
            Overlay::Help => {
                self.overlay = None;
            }
            Overlay::Modes { sel } => match k.code {
                KeyCode::Up => *sel = sel.saturating_sub(1),
                KeyCode::Down => *sel = (*sel + 1).min(Mode::ALL.len() - 1),
                KeyCode::Enter => {
                    let m = Mode::ALL[*sel];
                    if m == Mode::Bypass {
                        self.overlay = Some(Overlay::BypassConfirm { sel: 0 });
                    } else {
                        self.overlay = None;
                        self.set_mode(m);
                    }
                }
                KeyCode::Esc => self.overlay = None,
                _ => {}
            },
            Overlay::Skills { filter, sel } => {
                let (f, i) = (filter.clone(), *sel);
                match k.code {
                    KeyCode::Up => *sel = sel.saturating_sub(1),
                    KeyCode::Down => {
                        let n = self.skill_rows(&f).len();
                        if let Some(Overlay::Skills { sel, .. }) = &mut self.overlay {
                            *sel = (i + 1).min(n.saturating_sub(1));
                        }
                    }
                    KeyCode::Backspace => {
                        filter.pop();
                        *sel = 0;
                    }
                    KeyCode::Esc => self.overlay = None,
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        let Some((name, on)) = self
                            .skill_rows(&f)
                            .get(i)
                            .map(|s| (s.name.clone(), s.enabled))
                        else {
                            return;
                        };
                        if k.code == KeyCode::Char(' ') {
                            self.switch_skill(&name, !on);
                        } else if on {
                            self.overlay = None;
                            self.focus = Focus::Editor;
                            self.editor.set_text(&format!("/{name} "));
                        } else {
                            self.toast(format!("{name} is off. Space switches it on."));
                        }
                    }
                    KeyCode::Char(c)
                        if !k
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                    {
                        filter.push(c);
                        *sel = 0;
                    }
                    _ => {}
                }
            }
            Overlay::Remember { text, sel } => match k.code {
                KeyCode::Up => *sel = sel.saturating_sub(1),
                KeyCode::Down => *sel = (*sel + 1).min(2),
                KeyCode::Enter => {
                    let (text, where_) = (text.clone(), *sel);
                    self.overlay = None;
                    self.remember(&text, where_);
                }
                KeyCode::Esc => self.overlay = None,
                _ => {}
            },
            Overlay::Plan { sel } => match k.code {
                KeyCode::Up => *sel = sel.saturating_sub(1),
                KeyCode::Down => *sel = (*sel + 1).min(PLAN_CHOICES.len() - 1),
                KeyCode::Enter => {
                    let sel = *sel;
                    self.overlay = None;
                    match sel {
                        0 => self.approve_plan(None),
                        1 => self.approve_plan(Some("default")),
                        2 => self.approve_plan(Some("accept-edits")),
                        _ => {}
                    }
                }
                KeyCode::Esc => self.overlay = None,
                _ => {}
            },
            Overlay::BypassConfirm { sel } => match k.code {
                KeyCode::Up | KeyCode::Down => *sel = 1 - *sel,
                KeyCode::Enter => {
                    let yes = *sel == 1;
                    self.overlay = None;
                    if yes {
                        self.set_mode(Mode::Bypass);
                    }
                }
                KeyCode::Esc => self.overlay = None,
                _ => {}
            },
            Overlay::Resume { list, sel } => match k.code {
                KeyCode::Up => *sel = sel.saturating_sub(1),
                KeyCode::Down => *sel = (*sel + 1).min(list.len().saturating_sub(1)),
                KeyCode::Enter => {
                    let info = list[*sel].clone();
                    self.overlay = None;
                    self.resume(&info);
                }
                KeyCode::Char('i') => {
                    let info = list[*sel].clone();
                    self.overlay = None;
                    match session::timeline(&info.path) {
                        Ok(t) => {
                            self.viewer.output = Some((
                                String::new(),
                                format!("timeline {}", &info.id[..13.min(info.id.len())]),
                                t,
                                false,
                            ));
                            self.viewer.tab = Tab::Output;
                            self.viewer.follow = false;
                            self.open_viewer();
                        }
                        Err(e) => self.notice(Level::Error, format!("{e:#}")),
                    }
                }
                KeyCode::Esc => self.overlay = None,
                _ => {}
            },
            Overlay::Themes { sel, before } => {
                let n = self.themes.len();
                match k.code {
                    KeyCode::Up => {
                        *sel = sel.saturating_sub(1);
                        let id = self.themes[*sel].id.clone();
                        self.apply_theme(&id);
                    }
                    KeyCode::Down => {
                        *sel = (*sel + 1).min(n - 1);
                        let id = self.themes[*sel].id.clone();
                        self.apply_theme(&id);
                    }
                    KeyCode::Enter => {
                        let id = self.themes[*sel].id.clone();
                        self.overlay = None;
                        self.apply_theme(&id);
                        match theme::save_choice(&self.dirs.config_file(), &id) {
                            Ok(()) => self.toast(format!("Theme {id} saved in config.toml.")),
                            Err(e) => {
                                self.notice(Level::Error, format!("could not save the theme: {e}"))
                            }
                        }
                    }
                    KeyCode::Esc => {
                        let b = before.clone();
                        self.overlay = None;
                        self.apply_theme(&b);
                    }
                    _ => {}
                }
            }
            Overlay::Models(mp) => {
                let rows = {
                    // borrow juggling: compute rows from a temporary view
                    let entries = mp.entries.take();
                    let tmp = ModelPicker {
                        entries,
                        filter: mp.filter.clone(),
                        sel: mp.sel,
                        rx: None,
                    };
                    let rows = self.model_rows(&tmp);
                    if let Some(Overlay::Models(mp)) = self.overlay.as_mut() {
                        mp.entries = tmp.entries;
                    }
                    rows
                };
                let Some(Overlay::Models(mp)) = self.overlay.as_mut() else {
                    return;
                };
                let selectable: Vec<usize> = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.pick.is_some())
                    .map(|(i, _)| i)
                    .collect();
                match k.code {
                    KeyCode::Up => {
                        if let Some(p) = selectable.iter().rev().find(|&&i| i < mp.sel) {
                            mp.sel = *p;
                        }
                    }
                    KeyCode::Down => {
                        if let Some(p) = selectable.iter().find(|&&i| i > mp.sel) {
                            mp.sel = *p;
                        }
                    }
                    KeyCode::Enter => {
                        let pick = rows
                            .get(mp.sel)
                            .and_then(|r| r.pick.clone())
                            .or_else(|| selectable.first().and_then(|&i| rows[i].pick.clone()));
                        if let Some(p) = pick {
                            self.switch_model(&p);
                        }
                    }
                    KeyCode::Esc => {
                        self.overlay = None;
                    }
                    KeyCode::Backspace => {
                        mp.filter.pop();
                        mp.sel = 0;
                    }
                    KeyCode::Char(c) => {
                        mp.filter.push(c);
                        mp.sel = 0;
                    }
                    _ => {}
                }
                // Keep the selection on a selectable row.
                if let Some(Overlay::Models(mp)) = self.overlay.as_mut() {
                    let entries = mp.entries.take();
                    let tmp = ModelPicker {
                        entries,
                        filter: mp.filter.clone(),
                        sel: mp.sel,
                        rx: None,
                    };
                    let rows = self.model_rows(&tmp);
                    if let Some(Overlay::Models(mp)) = self.overlay.as_mut() {
                        mp.entries = tmp.entries;
                        if rows.get(mp.sel).is_none_or(|r| r.pick.is_none())
                            && let Some(i) = rows.iter().position(|r| r.pick.is_some())
                        {
                            mp.sel = i;
                        }
                    }
                }
            }
        }
    }

    pub fn session_short(&self) -> String {
        self.session_id.chars().take(8).collect()
    }

    pub fn resume_label(info: &SessionInfo) -> String {
        ago(info.modified)
    }
}

fn fuzzy(q: &str, s: &str) -> bool {
    let mut it = s.chars();
    q.chars().all(|c| it.any(|x| x == c))
}

fn list_files(root: &std::path::Path) -> Vec<String> {
    let mut v = Vec::new();
    let mut w = ignore::WalkBuilder::new(root);
    w.hidden(true).max_depth(Some(12));
    for e in w.build().flatten().take(20_000) {
        if e.file_type().is_some_and(|t| t.is_file())
            && let Ok(rel) = e.path().strip_prefix(root)
        {
            v.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    v.sort();
    v
}

/// Rebuild chat items from a saved conversation.
pub fn items_from_history(msgs: &[Message]) -> Vec<Item> {
    let mut items = Vec::new();
    for m in msgs {
        for b in &m.content {
            match (m.role, b) {
                (Role::User, Block::Text { text }) => {
                    let shown = pigeon_core::skills::collapse_command(text).unwrap_or_else(|| {
                        text.split("\n\n<file path=")
                            .next()
                            .unwrap_or(text)
                            .to_string()
                    });
                    items.push(Item::User(shown));
                }
                (_, Block::Notice { text }) => items.push(Item::Notice(
                    Level::Info,
                    text.lines().next().unwrap_or("").to_string(),
                )),
                (Role::User, Block::Image(im)) => {
                    let label = format!("[{}]", im.label());
                    match items.last_mut() {
                        Some(Item::User(t)) => {
                            t.push('\n');
                            t.push_str(&label);
                        }
                        _ => items.push(Item::User(label)),
                    }
                }
                (Role::Assistant, Block::Text { text }) => items.push(Item::Assistant {
                    text: text.clone(),
                    cache: RefCell::new(None),
                }),
                (
                    Role::Assistant,
                    Block::ToolCall {
                        id, name, input, ..
                    },
                ) => {
                    let summary = match name.as_str() {
                        "shell" => input["command"]
                            .as_str()
                            .unwrap_or("")
                            .lines()
                            .next()
                            .unwrap_or("")
                            .to_string(),
                        "web_fetch" => input["url"].as_str().unwrap_or("").to_string(),
                        "web_search" => input["query"].as_str().unwrap_or("").to_string(),
                        "glob" | "grep" => input["pattern"].as_str().unwrap_or("").to_string(),
                        _ => input["path"].as_str().unwrap_or("").to_string(),
                    };
                    items.push(Item::Tool(ToolItem {
                        id: id.clone(),
                        name: name.clone(),
                        summary,
                        state: ToolState::Done,
                        meta: None,
                        output: String::new(),
                        preview: None,
                        started: Instant::now(),
                        ms: None,
                        children: Vec::new(),
                    }));
                }
                (
                    Role::User,
                    Block::ToolResult {
                        id,
                        output,
                        is_error,
                        ..
                    },
                ) => {
                    for it in items.iter_mut().rev() {
                        if let Item::Tool(t) = it
                            && t.id == *id
                        {
                            t.output = output.clone();
                            if *is_error {
                                t.state = if output.starts_with("Permission denied")
                                    || output.starts_with("The user denied")
                                {
                                    ToolState::Denied
                                } else {
                                    ToolState::Error
                                };
                            }
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    items
}

/// Open a URL in the default browser.
fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(target_os = "windows")]
    let cmd = "explorer";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let cmd = "xdg-open";
    let _ = std::process::Command::new(cmd)
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// A message waiting to be sent.
#[derive(Clone, Debug)]
pub struct Queued {
    pub prompt: String,
    pub images: Vec<pigeon_core::ImageRef>,
}

/// The chat line for a message, with its images listed.
pub fn with_images(display: String, images: &[pigeon_core::ImageRef]) -> String {
    if images.is_empty() {
        return display;
    }
    let list: Vec<String> = images
        .iter()
        .enumerate()
        .map(|(i, im)| format!("[Image #{} {}×{}]", i + 1, im.width, im.height))
        .collect();
    if display.trim().is_empty() {
        list.join(" ")
    } else {
        format!("{display}\n{}", list.join(" "))
    }
}

/// Image files named in pasted text (one path per line or space-separated,
/// optionally quoted or as file:// URLs). Empty unless every piece is an
/// existing image file, so ordinary text pastes are untouched.
pub fn image_paths(text: &str) -> Vec<std::path::PathBuf> {
    let t = text.trim();
    if t.is_empty() || t.len() > 4096 {
        return vec![];
    }
    let pieces: Vec<String> = if t.contains('\n') {
        t.lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    } else if std::path::Path::new(t.trim_matches(['\'', '"'])).exists() {
        vec![t.to_string()]
    } else {
        t.split_whitespace().map(String::from).collect()
    };
    let mut out = Vec::new();
    for p in pieces {
        let p = p.trim_matches(['\'', '"']);
        let p = p
            .strip_prefix("file://")
            .unwrap_or(p)
            .replace("%20", " ")
            .replace("\\ ", " ");
        let path = std::path::PathBuf::from(&p);
        let ok = path.is_file()
            && std::fs::File::open(&path)
                .and_then(|mut f| {
                    use std::io::Read;
                    let mut head = [0u8; 32];
                    let n = f.read(&mut head)?;
                    Ok(pigeon_core::image::is_image(&head[..n]))
                })
                .unwrap_or(false);
        if !ok {
            return vec![];
        }
        out.push(path);
    }
    out
}

fn service_error(what: &str, e: &anyhow::Error) -> String {
    if format!("{e:#}").contains("unknown method") {
        format!(
            "{what}: the running service is older than this pigeon. Restart it: pigeon daemon stop"
        )
    } else {
        format!("{what}: {e:#}")
    }
}

/// The model picker's rows: every provider's models by readable name, the one in
/// use (also when no provider lists it), and what was typed when it's an id of
/// its own.
pub fn model_rows(
    entries: Option<&[pigeon_config::runtime::ProviderEntry]>,
    filter: &str,
    current: &str,
) -> Vec<ModelRow> {
    let words: Vec<String> = filter
        .to_lowercase()
        .split_whitespace()
        .map(String::from)
        .collect();
    let hit = |hay: &str| {
        let hay = hay.to_lowercase();
        words.iter().all(|w| hay.contains(w))
    };
    let row = |label: String, detail: String, pick: String| ModelRow {
        current: pick == current,
        label,
        detail,
        pick: Some(pick),
        header: false,
    };
    let header = |label: &str, detail: String| ModelRow {
        label: label.into(),
        detail,
        pick: None,
        header: true,
        current: false,
    };
    let mut rows = Vec::new();
    for e in entries.unwrap_or_default() {
        let status = match (&e.models, &e.key) {
            (Ok(_), Some(src)) => format!("✓ key: {src}"),
            (Ok(_), None) => format!("● {}", e.base_url),
            (Err(err), _) => format!("✗ {err}"),
        };
        let models: Vec<ModelRow> = e
            .models
            .iter()
            .flatten()
            .map(|m| {
                let title = pigeon_core::model_title(&m.id);
                let detail = match &m.detail {
                    Some(d) if !d.is_empty() => format!("{} · {d}", m.id),
                    _ => m.id.clone(),
                };
                row(title, detail, format!("{}:{}", e.name, m.id))
            })
            .filter(|r| {
                hit(&format!(
                    "{} {} {}",
                    e.label,
                    r.label,
                    r.pick.as_deref().unwrap_or_default()
                ))
            })
            .collect();
        if models.is_empty() && !hit(&format!("{} {}", e.label, e.name)) {
            continue;
        }
        rows.push(header(&e.label, status));
        rows.extend(models);
    }
    let listed = rows.iter().any(|r| r.current);
    let known = |id: &str| {
        entries.unwrap_or_default().iter().any(|e| {
            e.models
                .iter()
                .flatten()
                .any(|m| format!("{}:{}", e.name, m.id) == id)
        })
    };
    let name = pigeon_core::model_name(current);
    if entries.is_some()
        && !listed
        && current.contains(':')
        && !known(current)
        && hit(&format!("{name} {current}"))
    {
        rows.insert(0, row(name, current.into(), current.into()));
        rows.insert(0, header("Current", String::new()));
    }
    let typed = filter.trim();
    if typed.contains(':') && !typed.contains(char::is_whitespace) && !known(typed) {
        rows.push(row(
            format!("Use {typed}"),
            "provider:model, as typed".into(),
            typed.into(),
        ));
    }
    rows
}

#[cfg(test)]
mod model_picker_tests {
    use super::*;
    use pigeon_config::runtime::ProviderEntry;
    use pigeon_providers::models::ModelInfo;

    fn entry(name: &str, label: &str, ids: &[&str]) -> ProviderEntry {
        ProviderEntry {
            name: name.into(),
            label: label.into(),
            key: None,
            needs_key: false,
            base_url: "x".into(),
            models: Ok(ids
                .iter()
                .map(|i| ModelInfo {
                    id: i.to_string(),
                    detail: None,
                })
                .collect()),
        }
    }

    #[test]
    fn rows() {
        let many: Vec<String> = (0..30).map(|i| format!("qwen-m{i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let es = vec![
            entry("ollama", "Ollama", &["gemma4:e2b", "gemma4:e4b"]),
            entry("dashscope", "Alibaba DashScope", &many),
        ];
        let picks = |f: &str, cur: &str| -> Vec<String> {
            model_rows(Some(&es), f, cur)
                .into_iter()
                .filter_map(|r| r.pick)
                .collect()
        };
        assert_eq!(
            picks("", "ollama:gemma4:e2b").len(),
            32,
            "nothing is cut off"
        );
        let rows = model_rows(Some(&es), "", "dashscope:qwen-m29");
        let cur: Vec<_> = rows.iter().filter(|r| r.current).collect();
        assert_eq!(cur.len(), 1);
        assert_eq!(cur[0].label, "Qwen M29");
        // An id with a tag isn't a provider: the listed model comes first.
        assert_eq!(
            picks("gemma4:e2b", "x:y"),
            ["ollama:gemma4:e2b", "gemma4:e2b"]
        );
        assert_eq!(picks("ollama:gemma4:e2b", "x:y"), ["ollama:gemma4:e2b"]);
        assert_eq!(picks("lab:mine", "x:y"), ["lab:mine"]);
        assert_eq!(picks("ALIBABA m7", "x:y"), ["dashscope:qwen-m7"]);
        // The model in use is there even if no provider lists it.
        assert_eq!(picks("", "lab:mine")[0], "lab:mine");
        assert!(model_rows(None, "", "lab:mine").is_empty());
        assert_eq!(model_rows(None, "lab:mine", "").len(), 1);
    }
}
