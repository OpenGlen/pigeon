//! The window: the sidebar with every project's sessions, the start screen
//! and the routed page.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use crate::theme::px;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    actions, div,
};
use pigeon_protocol::{AgentInfo, AgentStatus, Answer, SessionSummary};

use crate::state::{Conn, Store, StoreEvent};
use crate::theme::tokens;
use crate::ui::{self, Status};
use crate::views::agent::{AgentView, PromptAllow, PromptAlways, PromptDeny};
use crate::views::approvals::ApprovalsView;
use crate::views::board::{project_name, status_label};
use crate::views::composer::{Composer, ComposerEvent, Target};
use crate::views::history::ReplayView;
use crate::views::palette::{self, Action, Item, PaletteEvent, PaletteView};
use crate::views::settings::{Section, SettingsEvent, SettingsView};

actions!(
    pigeon,
    [
        NewAgent,
        OpenFolder,
        GoHome,
        GoApprovals,
        StopAgent,
        NextApproval,
        PrevApproval,
        AllowApproval,
        DenyApproval,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        OpenPalette,
        PickModel,
        PickSkill,
        MoveToBackground,
        GoSettings,
        GoSkills
    ]
);

pub fn bind_keys(cx: &mut gpui_kit::App) {
    use gpui_kit::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("ctrl-n", NewAgent, None),
        KeyBinding::new("ctrl-o", OpenFolder, None),
        KeyBinding::new("ctrl-1", GoHome, None),
        KeyBinding::new("ctrl-2", GoApprovals, None),
        KeyBinding::new("ctrl-.", StopAgent, None),
        KeyBinding::new("j", NextApproval, Some("Approvals")),
        KeyBinding::new("k", PrevApproval, Some("Approvals")),
        KeyBinding::new("a", AllowApproval, Some("Approvals")),
        KeyBinding::new("d", DenyApproval, Some("Approvals")),
        KeyBinding::new("ctrl-=", ZoomIn, None),
        KeyBinding::new("ctrl-+", ZoomIn, None),
        KeyBinding::new("ctrl-shift-=", ZoomIn, None),
        KeyBinding::new("ctrl--", ZoomOut, None),
        KeyBinding::new("ctrl-0", ZoomReset, None),
        KeyBinding::new("ctrl-k", OpenPalette, None),
        KeyBinding::new("ctrl-m", PickModel, None),
        KeyBinding::new("ctrl-b", MoveToBackground, None),
        KeyBinding::new("ctrl-,", GoSettings, None),
        KeyBinding::new("enter", PromptAllow, Some("PermissionPrompt")),
        KeyBinding::new("a", PromptAlways, Some("PermissionPrompt")),
        KeyBinding::new("escape", PromptDeny, Some("PermissionPrompt")),
    ]);
    palette::bind_keys(cx);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// The start screen: write a task, choose its project.
    Home,
    /// A live session.
    Agent(String),
    Approvals,
    /// The current project's tickets.
    Board,
    /// A saved session, read-only (with "Continue this session").
    Replay(String),
    Settings,
}

/// One project in the sidebar: its live sessions and earlier saved ones.
struct Group {
    path: String,
    name: String,
    live: Vec<AgentInfo>,
    earlier: Vec<SessionSummary>,
    /// For ordering: waiting first, then running, then most recent.
    rank: (u8, String),
}

fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

/// `Home (~)` for the home folder, else the folder's name.
fn group_name(path: &str) -> String {
    if path == home_dir() {
        "Home (~)".into()
    } else {
        project_name(path)
    }
}

/// The path with `~` for home, shortened to its last two folders when long.
fn short_path(path: &str) -> String {
    let p = tilde(path);
    if p.chars().count() <= 34 {
        return p;
    }
    let parts: Vec<&str> = p.trim_end_matches('/').rsplitn(3, '/').collect();
    match parts.as_slice() {
        [last, parent, _] => format!("…/{parent}/{last}"),
        _ => p,
    }
}

fn tilde(path: &str) -> String {
    let home = home_dir();
    match path.strip_prefix(&home) {
        Some(rest) => format!("~{rest}"),
        None => path.to_string(),
    }
}

pub struct Shell {
    store: Entity<Store>,
    route: Route,
    agent: Option<Entity<AgentView>>,
    approvals: Entity<ApprovalsView>,
    approvals_focus: FocusHandle,
    replay: Option<Entity<ReplayView>>,
    board: Entity<crate::views::kanban::BoardView>,
    settings: Entity<SettingsView>,
    palette: Option<Entity<PaletteView>>,
    /// Project groups showing all their earlier sessions.
    expanded: HashSet<String>,
    /// The project the sidebar shows (and new sessions go to).
    project: Option<String>,
    /// The start screen's project menu is open.
    switcher_open: bool,
    /// The start screen's message box.
    start: Entity<Composer>,
    /// Its message is on the way to a new session.
    starting: bool,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = cx.new(Store::new);
        Self::with_store(store, window, cx)
    }

    pub fn with_store(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let approvals = cx.new(|cx| ApprovalsView::new(store.clone(), cx));
        let settings = cx.new(|cx| SettingsView::new(store.clone(), window, cx));
        cx.subscribe_in(
            &settings,
            window,
            |this, _, ev: &SettingsEvent, window, cx| match ev {
                SettingsEvent::Back => match this.agent.as_ref().map(|a| a.read(cx).id.clone()) {
                    Some(id) => this.open_agent(id, window, cx),
                    None => this.go(Route::Home, window, cx),
                },
            },
        )
        .detach();
        cx.subscribe_in(
            &store,
            window,
            |this, _, ev: &StoreEvent, window, cx| match ev {
                StoreEvent::Created(id) => {
                    if std::mem::take(&mut this.starting) {
                        this.start.update(cx, |c, cx| c.clear(window, cx));
                    }
                    this.open_agent(id.clone(), window, cx);
                    this.store.update(cx, |s, cx| s.refresh_history(cx));
                }
                StoreEvent::CreateFailed => this.starting = false,
                StoreEvent::QuestionAdded(q) => {
                    if !window.is_window_active() {
                        crate::prefs::notify(
                            &format!("{} has a question", q.agent_title),
                            &q.question.question,
                        );
                    }
                }
                StoreEvent::ControlStarted(title) => {
                    // Always: the session's clicks may be going to another window.
                    crate::prefs::notify(
                        &format!("{title} is controlling your computer"),
                        "Pigeon is using the mouse and keyboard. Moving the mouse or pressing Stop ends it.",
                    );
                }
                StoreEvent::ApprovalAdded(a) => {
                    if !window.is_window_active() {
                        crate::prefs::notify(
                            &format!("{} needs approval", a.agent_title),
                            &format!(
                                "{} {}\n{}",
                                crate::views::board::verb(&a.request.tool),
                                a.request.summary,
                                project_name(&a.project)
                            ),
                        );
                    }
                }
            },
        )
        .detach();
        let board = {
            let st = store.clone();
            cx.new(|cx| crate::views::kanban::BoardView::new(st, cx))
        };
        cx.subscribe_in(
            &board,
            window,
            |this, _, ev: &crate::views::kanban::BoardEvent, window, cx| {
                let crate::views::kanban::BoardEvent::OpenSession { agent, path } = ev;
                // Live sessions open; ended ones are shown read-only.
                let live = agent
                    .clone()
                    .filter(|a| this.store.read(cx).agent(a).is_some());
                match (live, path) {
                    (Some(a), _) => this.open_agent(a, window, cx),
                    (None, Some(p)) => this.open_replay(p.clone(), cx),
                    _ => {}
                }
            },
        )
        .detach();
        let start = {
            let st = store.clone();
            cx.new(|cx| Composer::new(st, Target::Start, window, cx))
        };
        cx.subscribe(&start, |this, start, ev: &ComposerEvent, cx| {
            let ComposerEvent::Send { text, images } = ev;
            // One session, also when Enter is pressed twice.
            if std::mem::replace(&mut this.starting, true) {
                return;
            }
            let project = this.current_project(cx);
            this.project = Some(project.clone());
            let (mode, model) = {
                let c = start.read(cx);
                (c.mode.clone(), c.model.clone())
            };
            this.store.update(cx, |s, cx| {
                s.create_session(project, mode, model, (text.clone(), images.clone()), cx)
            });
        })
        .detach();
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        // Expire toasts.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let ok = this.update(cx, |this, cx| {
                    this.store.update(cx, |s, cx| {
                        if s.toast
                            .as_ref()
                            .is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(4))
                        {
                            s.toast = None;
                            cx.notify();
                        }
                    });
                });
                if ok.is_err() {
                    return;
                }
            }
        })
        .detach();
        Self {
            store,
            route: Route::Home,
            agent: None,
            approvals,
            approvals_focus: cx.focus_handle(),
            replay: None,
            board,
            settings,
            palette: None,
            expanded: HashSet::new(),
            project: None,
            switcher_open: false,
            start,
            starting: false,
        }
    }

    pub(crate) fn open_agent(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent.as_ref().is_none_or(|a| a.read(cx).id != id) {
            let store = self.store.clone();
            let id2 = id.clone();
            self.agent = Some(cx.new(|cx| AgentView::new(store, id2, window, cx)));
        }
        if let Some(a) = self.store.read(cx).agent(&id) {
            self.project = Some(a.project.clone());
        }
        self.route = Route::Agent(id);
        if let Some(a) = &self.agent {
            a.update(cx, |a, cx| a.focus_composer(window, cx));
        }
        cx.notify();
    }

    fn open_replay(&mut self, path: String, cx: &mut Context<Self>) {
        let store = self.store.clone();
        if let Some(s) = self.store.read(cx).sessions.iter().find(|s| s.path == path) {
            self.project = Some(s.project.clone());
        }
        self.replay = Some(cx.new(|_| ReplayView::new(store, path.clone())));
        self.route = Route::Replay(path);
        cx.notify();
    }

    fn go(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        match &route {
            Route::Approvals => window.focus(&self.approvals_focus, cx),
            Route::Settings => self.settings.update(cx, |v, cx| v.refresh(cx)),
            Route::Home => {
                self.store.update(cx, |s, cx| s.refresh_history(cx));
                let p = self.current_project(cx);
                self.start.update(cx, |c, cx| {
                    c.set_project(p);
                    c.focus(window, cx);
                });
            }
            Route::Board => {
                let p = self.current_project(cx);
                self.board.update(cx, |b, cx| b.show(p, cx));
            }
            _ => {}
        }
        self.route = route;
        cx.notify();
    }

    #[cfg(test)]
    pub fn open_start(&mut self, project: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.new_session(project.into(), window, cx);
    }

    #[cfg(test)]
    pub fn start_text(&self, cx: &gpui_kit::App) -> String {
        self.start.read(cx).text(cx)
    }

    #[cfg(test)]
    pub fn store(&self) -> Entity<Store> {
        self.store.clone()
    }

    #[cfg(test)]
    pub fn agent_view(&self) -> Entity<AgentView> {
        self.agent.clone().unwrap()
    }

    #[cfg(test)]
    pub fn open_board(&mut self, ticket: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        self.go(Route::Board, window, cx);
        if let Some(id) = ticket {
            self.board.update(cx, |b, _| b.open_ticket(id));
        }
    }

    fn settings_at(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.go(Route::Settings, window, cx);
        self.settings.update(cx, |v, cx| v.show(section, cx));
    }

    /// The project new sessions go to: the open session's, else the most
    /// recently active one, else the home folder.
    fn current_project(&self, cx: &Context<Self>) -> String {
        let store = self.store.read(cx);
        if let Some(p) = &self.project {
            return p.clone();
        }
        if let Route::Agent(id) = &self.route
            && let Some(a) = store.agent(id)
        {
            return a.project.clone();
        }
        store
            .projects
            .first()
            .map(|p| p.path.clone())
            .unwrap_or_else(home_dir)
    }

    /// The start screen with `project` chosen: the session begins with its
    /// first message.
    fn new_session(&mut self, project: String, window: &mut Window, cx: &mut Context<Self>) {
        self.project = Some(project);
        self.switcher_open = false;
        self.go(Route::Home, window, cx);
    }

    fn open_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open project".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.new_session(p.display().to_string(), window, cx)
                });
            }
        })
        .detach();
    }

    /// Every project with live or saved sessions, best first.
    fn groups(&self, cx: &Context<Self>) -> Vec<Group> {
        let store = self.store.read(cx);
        let mut map: BTreeMap<String, Group> = BTreeMap::new();
        fn entry(map: &mut BTreeMap<String, Group>, path: &str) -> String {
            map.entry(path.to_string()).or_insert_with(|| Group {
                path: path.to_string(),
                name: group_name(path),
                live: Vec::new(),
                earlier: Vec::new(),
                rank: (3, String::new()),
            });
            path.to_string()
        }
        let mut keys = Vec::new();
        for a in &store.agents {
            keys.push((entry(&mut map, &a.project), Some(a.clone()), None));
        }
        let live_ids: HashSet<&str> = store.agents.iter().map(|a| a.session_id.as_str()).collect();
        for s in &store.sessions {
            if !live_ids.contains(s.id.as_str()) && !s.project.is_empty() {
                keys.push((entry(&mut map, &s.project), None, Some(s.clone())));
            }
        }
        for p in &store.projects {
            entry(&mut map, &p.path);
            if let (Some(g), Some(t)) = (map.get_mut(&p.path), &p.last_active)
                && *t > g.rank.1
            {
                g.rank.1 = t.clone();
            }
        }
        for (k, a, s) in keys {
            let g = map.get_mut(&k).unwrap();
            if let Some(a) = a {
                let r = match a.status {
                    AgentStatus::Waiting => 0,
                    AgentStatus::Running => 1,
                    _ => 2,
                };
                g.rank.0 = g.rank.0.min(r);
                if a.updated > g.rank.1 {
                    g.rank.1 = a.updated.clone();
                }
                g.live.push(a);
            }
            if let Some(s) = s {
                if s.modified > g.rank.1 {
                    g.rank.1 = s.modified.clone();
                }
                g.earlier.push(s);
            }
        }
        let mut v: Vec<Group> = map.into_values().collect();
        for g in &mut v {
            g.live.sort_by(|a, b| b.updated.cmp(&a.updated));
            g.earlier.sort_by(|a, b| b.modified.cmp(&a.modified));
        }
        v.sort_by(|a, b| a.rank.0.cmp(&b.rank.0).then(b.rank.1.cmp(&a.rank.1)));
        v
    }

    fn open_overlay(
        &mut self,
        title: &str,
        placeholder: &str,
        items: Vec<Item>,
        mono: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, placeholder) = (title.to_string(), placeholder.to_string());
        let p = cx.new(|cx| PaletteView::new(&title, &placeholder, items, mono, window, cx));
        cx.subscribe_in(&p, window, |this, _, ev: &PaletteEvent, window, cx| {
            this.palette = None;
            if let PaletteEvent::Pick(a) = ev {
                this.run(a.clone(), window, cx);
            }
            cx.notify();
        })
        .detach();
        self.palette = Some(p);
        cx.notify();
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cmd = |icon, label: &str, hint: &str, action| Item {
            group: "Commands".into(),
            icon,
            label: label.into(),
            hint: hint.into(),
            current: false,
            action,
        };
        let mut items = vec![
            cmd(IconName::Plus, "New session", "Ctrl N", Action::NewAgent),
            cmd(
                IconName::FolderOpen,
                "Open folder…",
                "Ctrl O",
                Action::OpenFolder,
            ),
            cmd(
                IconName::Inbox,
                "Go to Approvals",
                "Ctrl 2",
                Action::Go(Route::Approvals),
            ),
            cmd(
                IconName::LayoutDashboard,
                "Tickets",
                "",
                Action::Go(Route::Board),
            ),
            cmd(
                IconName::Settings,
                "Settings",
                "Ctrl ,",
                Action::Go(Route::Settings),
            ),
            cmd(
                IconName::Bot,
                "Change model",
                "Ctrl M",
                Action::SetModel {
                    agent: None,
                    model: String::new(),
                },
            ),
            cmd(IconName::Plus, "Zoom in", "Ctrl =", Action::ZoomIn),
            cmd(IconName::Minus, "Zoom out", "Ctrl −", Action::ZoomOut),
            cmd(IconName::Search, "Reset zoom", "Ctrl 0", Action::ZoomReset),
        ];
        for s in [
            Section::Providers,
            Section::Defaults,
            Section::Permissions,
            Section::Keyboard,
            Section::Skills,
            Section::Subagents,
            Section::Memory,
            Section::Mcp,
            Section::Hooks,
            Section::Usage,
        ] {
            items.push(cmd(
                IconName::Settings,
                &format!("Settings: {}", s.title()),
                "",
                Action::Settings(s),
            ));
        }
        for k in self.store.read(cx).skills.iter().filter(|k| k.enabled) {
            items.push(Item {
                group: "Skills".into(),
                icon: IconName::Star,
                label: format!("Skill: {}", k.name),
                hint: k.description.chars().take(60).collect(),
                current: false,
                action: Action::Skill(k.name.clone()),
            });
        }
        items.push(cmd(
            IconName::Star,
            "Choose a skill",
            "/skills",
            Action::PickSkill,
        ));
        if matches!(self.route, Route::Agent(_)) {
            items.push(cmd(
                IconName::Play,
                "Move the running command to the background",
                "Ctrl B",
                Action::MoveToBackground,
            ));
        }
        for (id, name) in crate::theme::THEMES {
            let hint = if *id == crate::theme::theme_id() {
                "current"
            } else {
                ""
            };
            items.push(cmd(
                IconName::Palette,
                &format!("Theme: {name}"),
                hint,
                Action::Theme(id.to_string()),
            ));
        }
        if matches!(self.route, Route::Agent(_)) {
            items.insert(
                1,
                cmd(
                    IconName::Close,
                    "Stop this session",
                    "Ctrl .",
                    Action::StopAgent,
                ),
            );
        }
        let store = self.store.read(cx);
        for a in &store.agents {
            items.push(Item {
                group: "Sessions".into(),
                icon: IconName::Bot,
                label: a.title.clone(),
                hint: format!("{} · {}", group_name(&a.project), status_label(a.status))
                    .to_lowercase(),
                current: false,
                action: Action::OpenAgent(a.id.clone()),
            });
        }
        for s in store.sessions.iter().take(40) {
            items.push(Item {
                group: "Earlier sessions".into(),
                icon: IconName::BookOpen,
                label: s.title.clone(),
                hint: format!(
                    "{} · {}",
                    group_name(&s.project),
                    crate::views::history::ago(&s.modified)
                ),
                current: false,
                action: Action::Replay(s.path.clone()),
            });
        }
        for s in store.sessions.iter().take(10) {
            items.push(Item {
                group: "Continue an earlier session".into(),
                icon: IconName::Play,
                label: s.title.clone(),
                hint: group_name(&s.project),
                current: false,
                action: Action::Resume(s.path.clone()),
            });
        }
        self.open_overlay(
            "Go to",
            "Search commands and sessions",
            items,
            false,
            window,
            cx,
        );
    }

    /// Open the skills list above the message box.
    pub(crate) fn pick_skill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.write("/", window, cx);
    }

    /// Put `text` in the message box on screen (the start screen's, if none is).
    fn write(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        match (&self.route, &self.agent) {
            (Route::Agent(_), Some(a)) => a.update(cx, |a, cx| a.set_composer(text, window, cx)),
            _ => {
                self.go(Route::Home, window, cx);
                self.start.update(cx, |c, cx| c.set_text(text, window, cx));
            }
        }
    }

    fn move_to_background(&mut self, cx: &mut Context<Self>) {
        if let Some(a) = &self.agent
            && matches!(self.route, Route::Agent(_))
        {
            a.update(cx, |a, cx| a.move_to_background(cx));
        }
    }

    pub(crate) fn open_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let agent = match &self.route {
            Route::Agent(id) => Some(id.clone()),
            _ => None,
        };
        let store = self.store.read(cx);
        let current = match &agent {
            Some(id) => store.agent(id).map(|a| a.model.clone()),
            None => self
                .start
                .read(cx)
                .model
                .clone()
                .filter(|_| self.route == Route::Home)
                .or_else(|| store.settings.as_ref().and_then(|s| s.model.clone())),
        };
        let loading = store.providers.is_empty();
        let mut items: Vec<Item> = Vec::new();
        let row = |group: &str, label: String, hint: &str, model: &str| Item {
            group: group.to_string(),
            icon: IconName::Bot,
            label,
            hint: hint.to_string(),
            current: current.as_deref() == Some(model),
            action: Action::SetModel {
                agent: agent.clone(),
                model: model.to_string(),
            },
        };
        for p in &store.providers {
            for m in &p.models {
                items.push(row(
                    &p.label,
                    pigeon_core::model_title(m),
                    m,
                    &format!("{}:{m}", p.name),
                ));
            }
        }
        // The model in use is always there, also when no provider lists it.
        if let Some(c) = current.as_deref().filter(|c| !c.is_empty())
            && !items.iter().any(|i| i.current)
        {
            let name = pigeon_core::model_name(c);
            items.insert(0, row("Current", name, c, c));
        }
        // Keeps the session id for typed entries even when nothing is listed.
        if items.is_empty() {
            items.push(row("", "Automatic".into(), "the first local model", ""));
        }
        if loading {
            self.store.update(cx, |s, cx| s.refresh_providers(cx));
        }
        let title = if agent.is_some() || self.route == Route::Home {
            "Model for this session"
        } else {
            "Default model"
        };
        let ph = if loading {
            "Loading models…"
        } else {
            "Search models"
        };
        self.open_overlay(title, ph, items, true, window, cx);
    }

    fn run(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) {
        match a {
            Action::Go(r) => self.go(r, window, cx),
            Action::NewAgent => {
                let p = self.current_project(cx);
                self.new_session(p, window, cx);
            }
            Action::OpenFolder => self.open_folder(window, cx),
            Action::StopAgent => {
                if let Some(a) = &self.agent {
                    a.update(cx, |a, cx| a.stop(cx));
                }
            }
            Action::OpenAgent(id) => self.open_agent(id, window, cx),
            Action::Replay(path) => self.open_replay(path, cx),
            Action::Resume(path) => self.store.update(cx, |s, cx| s.resume(&path, cx)),
            Action::SetModel { model, .. } if model.is_empty() => {
                self.open_model_picker(window, cx)
            }
            Action::SetModel {
                agent: Some(id),
                model,
            } => self
                .store
                .update(cx, |s, cx| s.set_agent_model(&id, &model, cx)),
            // On the start screen it is for the session being written.
            Action::SetModel { agent: None, model } if self.route == Route::Home => {
                self.start.update(cx, |c, cx| {
                    c.model = Some(model);
                    c.focus(window, cx);
                })
            }
            Action::SetModel { agent: None, model } => self
                .store
                .update(cx, |s, cx| s.set_setting("model", model, cx)),
            Action::Settings(section) => self.settings_at(section, window, cx),
            Action::ZoomIn => crate::theme::set_zoom(crate::theme::zoom() + 0.1, window, cx),
            Action::ZoomOut => crate::theme::set_zoom(crate::theme::zoom() - 0.1, window, cx),
            Action::ZoomReset => crate::theme::set_zoom(1.0, window, cx),
            Action::Theme(id) => crate::views::settings::apply_theme(&self.store, &id, window, cx),
            Action::PickSkill => self.pick_skill(window, cx),
            Action::MoveToBackground => self.move_to_background(cx),
            Action::Skill(name) => {
                self.write(&format!("/{name} "), window, cx);
            }
        }
        cx.notify();
    }

    /// A plain sidebar row: icon and label.
    fn side_link(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        selected: bool,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let t = tokens();
        h_flex()
            .id(id)
            .gap(px(10.))
            .h(px(32.))
            .px(px(10.))
            .rounded(px(8.))
            .cursor_pointer()
            .text_color(if selected { t.text } else { t.muted })
            .bg(if selected { t.s4 } else { t.s1 })
            .hover(|s| s.bg(t.s4))
            .child(Icon::new(icon).size(px(15.)))
            .child(label)
    }

    /// One session: its title, with a dot only while it works or asks.
    fn side_row(
        &self,
        id: String,
        title: &str,
        status: Option<Status>,
        selected: bool,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let t = tokens();
        h_flex()
            .id(SharedString::from(id))
            .gap(px(9.))
            .h(px(32.))
            .px(px(10.))
            .rounded(px(8.))
            .cursor_pointer()
            .text_color(if selected { t.text } else { t.muted })
            .bg(if selected { t.s4 } else { t.s1 })
            .hover(|s| s.bg(t.s4))
            .children(status.map(|s| ui::dot(s).size(px(7.))))
            .child(div().flex_1().min_w_0().truncate().child(title.to_string()))
            .children((status == Some(Status::Waiting)).then(|| {
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(t.yellow)
                    .child("asks you")
            }))
    }

    fn session_row(&self, a: &AgentInfo, cx: &mut Context<Self>) -> AnyElement {
        let status = match a.status {
            AgentStatus::Waiting => Some(Status::Waiting),
            AgentStatus::Running => Some(Status::Running),
            _ => None,
        };
        let id = a.id.clone();
        let selected = self.route == Route::Agent(a.id.clone());
        self.side_row(format!("sess-{}", a.id), &a.title, status, selected)
            .on_click(
                cx.listener(move |this, _, window, cx| this.open_agent(id.clone(), window, cx)),
            )
            .into_any_element()
    }

    fn earlier_row(&self, s: &SessionSummary, cx: &mut Context<Self>) -> AnyElement {
        let path = s.path.clone();
        let selected = self.route == Route::Replay(s.path.clone());
        self.side_row(format!("saved-{}", s.id), &s.title, None, selected)
            .on_click(cx.listener(move |this, _, _, cx| this.open_replay(path.clone(), cx)))
            .into_any_element()
    }

    /// One project in the sidebar: its name, then its sessions.
    fn side_group(&self, g: &Group, cx: &mut Context<Self>) -> AnyElement {
        /// Rows shown before "more".
        const SHORT: usize = 5;
        let t = tokens();
        let on_board = self.route == Route::Board;
        let p = g.path.clone();
        let tip = if on_board {
            "Show this project's tickets"
        } else {
            "New session in this project"
        };
        let mut col = v_flex().gap(px(1.)).child(
            div()
                .id(SharedString::from(format!("proj-{}", g.path)))
                .px(px(10.))
                .pb(px(4.))
                .truncate()
                .text_size(px(12.5))
                .cursor_pointer()
                .text_color(if on_board && self.current_project(cx) == g.path {
                    t.text
                } else {
                    t.dim
                })
                .hover(|s| s.text_color(t.text))
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.route == Route::Board {
                        this.project = Some(p.clone());
                        this.go(Route::Board, window, cx);
                    } else {
                        this.new_session(p.clone(), window, cx);
                    }
                }))
                .child(g.name.clone()),
        );
        // A plan's sessions stay together, in the order of its steps.
        let mut live: Vec<&AgentInfo> = g.live.iter().collect();
        live.sort_by_key(|a| a.ticket.as_ref().map(|t| (t.root, t.number)));
        for a in &live {
            col = col.child(self.session_row(a, cx));
        }
        let all = self.expanded.contains(&g.path);
        let room = if all {
            g.earlier.len()
        } else {
            SHORT.saturating_sub(live.len()).min(g.earlier.len())
        };
        for s in g.earlier.iter().take(room) {
            col = col.child(self.earlier_row(s, cx));
        }
        if g.earlier.len() > room || all && live.len() + g.earlier.len() > SHORT {
            let p = g.path.clone();
            col = col.child(
                div()
                    .id(SharedString::from(format!("more-{}", g.path)))
                    .px(px(10.))
                    .py(px(5.))
                    .text_size(px(12.5))
                    .text_color(t.dim)
                    .cursor_pointer()
                    .hover(|s| s.text_color(t.text))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.expanded.remove(&p) {
                            this.expanded.insert(p.clone());
                        }
                        cx.notify();
                    }))
                    .child(if all {
                        "Show fewer".to_string()
                    } else {
                        format!("{} more", g.earlier.len() - room)
                    }),
            );
        }
        col.into_any_element()
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let groups = self.groups(cx);
        let mut list = v_flex().gap(px(16.)).px(px(10.)).pt(px(14.)).pb(px(10.));
        for g in groups
            .iter()
            .filter(|g| !g.live.is_empty() || !g.earlier.is_empty())
        {
            list = list.child(self.side_group(g, cx));
        }
        let conn = match &self.store.read(cx).conn {
            Conn::Connected => None,
            Conn::Connecting => Some((t.muted, "Connecting to the session service…".to_string())),
            Conn::Failed(e) => Some((
                t.red,
                e.lines().next().unwrap_or("").chars().take(160).collect(),
            )),
        };
        let top = ui::drag_area(h_flex().id("side-top"))
            .h(px(56.))
            .flex_none()
            // macOS draws its window buttons here.
            .pl(px(if cfg!(target_os = "macos") { 84. } else { 18. }))
            .pr(px(12.))
            .gap(px(9.))
            .child(ui::logo(20.))
            .child(
                div()
                    .flex_1()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Pigeon"),
            )
            .child(
                Button::new("side-search")
                    .ghost()
                    .icon(IconName::Search)
                    .tooltip("Search sessions and commands (Ctrl K)")
                    .on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx))),
            );
        v_flex()
            .w(px(244.))
            .h_full()
            .flex_none()
            .bg(t.s1)
            .child(top)
            .child(
                div().px(px(10.)).child(
                    self.side_link(
                        "side-new-session",
                        IconName::Plus,
                        "New session",
                        self.route == Route::Home,
                    )
                    .text_color(t.text)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let p = this.current_project(cx);
                        this.new_session(p, window, cx);
                    })),
                ),
            )
            .child(
                div()
                    .id("side-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(list),
            )
            .children(conn.map(|(color, text)| {
                div()
                    .px(px(20.))
                    .py(px(8.))
                    .text_size(px(12.5))
                    .text_color(color)
                    .child(text)
            }))
            .child(
                v_flex()
                    .p(px(10.))
                    .gap(px(1.))
                    .child(
                        self.side_link(
                            "side-board",
                            IconName::LayoutDashboard,
                            "Tickets",
                            self.route == Route::Board,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.go(Route::Board, window, cx)),
                        ),
                    )
                    .child(
                        self.side_link("side-settings", IconName::Settings, "Settings", false)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.go(Route::Settings, window, cx)
                            })),
                    ),
            )
    }

    /// A project line on the start screen: folder, name, path and a note.
    fn project_row(&self, id: String, path: &str) -> gpui_kit::Stateful<gpui_kit::Div> {
        let t = tokens();
        let (name, path) = if path == home_dir() {
            ("Home".to_string(), "~, without a project".to_string())
        } else {
            (project_name(path), short_path(path))
        };
        h_flex()
            .id(SharedString::from(id))
            .gap(px(12.))
            .h(px(40.))
            .px(px(12.))
            .rounded(px(10.))
            .cursor_pointer()
            .child(
                Icon::new(IconName::Folder)
                    .size(px(15.))
                    .text_color(t.muted),
            )
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .child(name),
            )
            .child(div().min_w_0().truncate().text_color(t.dim).child(path))
    }

    /// The start screen: write a task and choose where it happens.
    fn home(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let current = self.current_project(cx);
        let mut groups = self.groups(cx);
        // A folder just opened has no sessions yet, home can always be chosen.
        for p in [home_dir(), current.clone()] {
            if !groups.iter().any(|g| g.path == p) {
                groups.push(Group {
                    name: group_name(&p),
                    path: p,
                    live: Vec::new(),
                    earlier: Vec::new(),
                    rank: (3, String::new()),
                });
            }
        }
        let chosen = h_flex()
            .relative()
            .child(
                self.project_row("home-project".into(), &current)
                    .h(px(34.))
                    .gap(px(8.))
                    .hover(|s| s.bg(t.s4))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.switcher_open = !this.switcher_open;
                        cx.notify();
                    }))
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(px(12.))
                            .text_color(t.dim),
                    ),
            )
            .children(self.switcher_open.then(|| {
                let mut menu = ui::menu("project-menu")
                    .top(px(38.))
                    .left_0()
                    .w(px(420.))
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.switcher_open = false;
                        cx.notify();
                    }));
                for g in &groups {
                    let p = g.path.clone();
                    menu = menu.child(
                        self.project_row(format!("choose-{p}"), &p)
                            .flex_none()
                            .h(px(36.))
                            .bg(if p == current { t.s4 } else { t.s2 })
                            .hover(|s| s.bg(t.s4))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.new_session(p.clone(), window, cx)
                            })),
                    );
                }
                menu = menu.child(ui::menu_row("choose-open", "Open folder…").on_click(
                    cx.listener(|this, _, window, cx| {
                        this.switcher_open = false;
                        this.open_folder(window, cx);
                    }),
                ));
                gpui_kit::deferred(menu).with_priority(1)
            }));
        let mut recent = v_flex();
        for g in groups.iter().filter(|g| !g.rank.1.is_empty()).take(5) {
            let p = g.path.clone();
            recent = recent.child(
                self.project_row(format!("home-{p}"), &p)
                    .hover(|s| s.bg(t.s1))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.new_session(p.clone(), window, cx)
                    }))
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_color(t.dim)
                            .child(crate::views::history::ago(&g.rank.1)),
                    ),
            );
        }
        div()
            .size_full()
            .flex()
            .justify_center()
            .bg(t.canvas)
            .px(px(24.))
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(640.))
                    // From a fixed height, so the box doesn't move as it grows.
                    .pt(gpui_kit::relative(0.28))
                    .child(
                        h_flex()
                            .gap(px(14.))
                            .pb(px(20.))
                            .child(ui::logo(44.))
                            .child(
                                div()
                                    .text_size(px(27.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("What should we work on?"),
                            ),
                    )
                    .child(self.start.clone())
                    .child(div().pt(px(6.)).child(chosen))
                    .child(
                        h_flex()
                            .px(px(12.))
                            .pt(px(24.))
                            .pb(px(6.))
                            .text_color(t.dim)
                            .child(div().flex_1().child("Recent projects"))
                            .child(
                                div()
                                    .id("home-open")
                                    .cursor_pointer()
                                    .text_color(t.muted)
                                    .hover(|s| s.text_color(t.text))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_folder(window, cx)
                                    }))
                                    .child("Open folder…"),
                            ),
                    )
                    .child(recent),
            )
            .into_any_element()
    }

    /// What just happened, floating for a few seconds.
    fn note(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let t = tokens();
        let (text, _) = self.store.read(cx).toast.as_ref()?;
        Some(
            h_flex()
                .absolute()
                .top(px(60.))
                .left_0()
                .right_0()
                .justify_center()
                .child(
                    div()
                        .max_w(px(560.))
                        .px(px(14.))
                        .py(px(9.))
                        .rounded(px(12.))
                        .bg(t.s4)
                        .border_1()
                        .border_color(t.line2)
                        .shadow_lg()
                        .child(text.clone()),
                )
                .into_any_element(),
        )
    }
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let page: AnyElement = match &self.route {
            Route::Home => self.home(cx),
            Route::Agent(_) => match &self.agent {
                Some(a) => a.clone().into_any_element(),
                None => self.home(cx),
            },
            Route::Replay(_) => match &self.replay {
                Some(r) => r.clone().into_any_element(),
                None => self.home(cx),
            },
            Route::Settings => self.settings.clone().into_any_element(),
            Route::Board => self.board.clone().into_any_element(),
            Route::Approvals => div()
                .size_full()
                .key_context("Approvals")
                .track_focus(&self.approvals_focus)
                .child(self.approvals.clone())
                .into_any_element(),
        };
        // The session has the window's top row in its header; others get a thin one.
        let page = if matches!(self.route, Route::Agent(_)) && self.agent.is_some() {
            page
        } else {
            v_flex()
                .size_full()
                .child(ui::top_bar(t.canvas, 0.).h(px(34.)))
                .child(div().flex_1().min_h_0().child(page))
                .into_any_element()
        };
        // Settings brings its own navigation in place of the sessions sidebar.
        let side = (self.route != Route::Settings).then(|| self.sidebar(cx));
        let body = h_flex()
            .flex_1()
            .min_h_0()
            .children(side)
            .child(div().flex_1().min_w_0().h_full().child(page));
        v_flex()
            .relative()
            .size_full()
            .bg(t.canvas)
            .text_color(t.text)
            .font_family(crate::theme::UI_FONT)
            .text_size(px(13.5))
            .on_action(cx.listener(|this, _: &NewAgent, window, cx| {
                let p = this.current_project(cx);
                this.new_session(p, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| this.open_folder(window, cx)))
            .on_action(cx.listener(|this, _: &GoHome, window, cx| this.go(Route::Home, window, cx)))
            .on_action(cx.listener(|this, _: &GoApprovals, window, cx| {
                this.go(Route::Approvals, window, cx)
            }))
            .on_action(cx.listener(|this, _: &StopAgent, _, cx| {
                if let Some(a) = &this.agent
                    && matches!(this.route, Route::Agent(_))
                {
                    a.update(cx, |a, cx| a.stop(cx));
                }
            }))
            .on_action(
                cx.listener(|this, _: &OpenPalette, window, cx| this.open_palette(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PickModel, window, cx| this.open_model_picker(window, cx)),
            )
            .on_action(cx.listener(|this, _: &PickSkill, window, cx| this.pick_skill(window, cx)))
            .on_action(cx.listener(|this, _: &GoSkills, window, cx| {
                this.settings_at(Section::Skills, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveToBackground, _, cx| this.move_to_background(cx)))
            .on_action(
                cx.listener(|this, _: &GoSettings, window, cx| {
                    this.go(Route::Settings, window, cx)
                }),
            )
            .on_action(cx.listener(|_, _: &ZoomIn, window, cx| {
                crate::theme::set_zoom(crate::theme::zoom() + 0.1, window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|_, _: &ZoomOut, window, cx| {
                crate::theme::set_zoom(crate::theme::zoom() - 0.1, window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|_, _: &ZoomReset, window, cx| {
                crate::theme::set_zoom(1.0, window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &NextApproval, _, cx| {
                this.approvals.update(cx, |v, cx| v.move_selection(1, cx))
            }))
            .on_action(cx.listener(|this, _: &PrevApproval, _, cx| {
                this.approvals.update(cx, |v, cx| v.move_selection(-1, cx))
            }))
            .on_action(cx.listener(|this, _: &AllowApproval, _, cx| {
                this.approvals
                    .update(cx, |v, cx| v.answer_selected(Answer::AllowOnce, cx))
            }))
            .on_action(cx.listener(|this, _: &DenyApproval, _, cx| {
                this.approvals
                    .update(cx, |v, cx| v.answer_selected(Answer::Deny, cx))
            }))
            .child(body)
            .children(self.note(cx))
            .children(self.palette.clone())
    }
}
