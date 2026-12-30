//! The window frame: title bar, the sessions sidebar (grouped by project),
//! status bar and the routed page.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use crate::theme::px;
use gpui_kit::component::{Icon, IconName, TitleBar, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    actions, div,
};
use pigeon_protocol::{AgentInfo, AgentStatus, Answer, SessionSummary};

use crate::state::timeline::{Item as Item2, ToolState};
use crate::state::{Conn, Store, StoreEvent};
use crate::theme::tokens;
use crate::ui::{self, Status};
use crate::views::agent::AgentView;
use crate::views::approvals::ApprovalsView;
use crate::views::board::{project_name, status_label, status_of};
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
        GoSettings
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
    ]);
    palette::bind_keys(cx);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// The start screen: open a folder or a recent project.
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

impl Route {
    fn title(&self) -> &'static str {
        match self {
            Route::Home => "Start",
            Route::Agent(_) | Route::Replay(_) => "Sessions",
            Route::Approvals => "Approvals",
            Route::Board => "Tickets",
            Route::Settings => "Settings",
        }
    }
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
    /// The project switcher's menu is open.
    switcher_open: bool,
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
                    this.open_agent(id.clone(), window, cx);
                    this.store.update(cx, |s, cx| s.refresh_history(cx));
                }
                StoreEvent::SkillsReady => this.open_skill_picker(window, cx),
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
            Route::Home => self.store.update(cx, |s, cx| s.refresh_history(cx)),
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

    fn new_session(&mut self, project: String, cx: &mut Context<Self>) {
        self.project = Some(project.clone());
        self.store.update(cx, |s, cx| {
            s.toast(format!("Starting a session in {}…", tilde(&project)), cx);
            s.create_session(project, cx);
        });
    }

    fn open_folder(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open project".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| this.new_session(p.display().to_string(), cx));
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
        if matches!(self.route, Route::Agent(_)) {
            items.push(cmd(
                IconName::Star,
                "Choose a skill",
                "/skills",
                Action::PickSkill,
            ));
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

    /// Read the open session's skills; the picker opens when they are there.
    fn pick_skill(&mut self, cx: &mut Context<Self>) {
        let Route::Agent(id) = &self.route else {
            return;
        };
        let Some(project) = self.store.read(cx).agent(id).map(|a| a.project.clone()) else {
            return;
        };
        self.store.update(cx, |s, cx| s.pick_skill(&project, cx));
    }

    pub(crate) fn open_skill_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The user went somewhere else while they were read.
        if !matches!(self.route, Route::Agent(_)) {
            return;
        }
        let skills = &self.store.read(cx).skills;
        let off = skills.iter().filter(|k| !k.enabled).count();
        let mut items: Vec<Item> = skills
            .iter()
            .filter(|k| k.enabled)
            .map(|k| Item {
                group: "Skills for this project".into(),
                icon: IconName::Star,
                label: k.name.clone(),
                hint: k.description.chars().take(90).collect(),
                current: false,
                action: Action::Skill(k.name.clone()),
            })
            .collect();
        items.push(Item {
            group: "Settings".into(),
            icon: IconName::Settings,
            label: "Switch skills on or off…".into(),
            hint: if off > 0 {
                format!("{off} switched off")
            } else {
                String::new()
            },
            current: false,
            action: Action::Settings(Section::Skills),
        });
        self.open_overlay("Skills", "Search skills", items, false, window, cx);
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
            None => store.settings.as_ref().and_then(|s| s.model.clone()),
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
        let title = if agent.is_some() {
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
                self.new_session(p, cx);
            }
            Action::OpenFolder => self.open_folder(cx),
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
            Action::SetModel { agent: None, model } => self
                .store
                .update(cx, |s, cx| s.set_setting("model", model, cx)),
            Action::Settings(section) => self.settings_at(section, window, cx),
            Action::ZoomIn => crate::theme::set_zoom(crate::theme::zoom() + 0.1, window, cx),
            Action::ZoomOut => crate::theme::set_zoom(crate::theme::zoom() - 0.1, window, cx),
            Action::ZoomReset => crate::theme::set_zoom(1.0, window, cx),
            Action::Theme(id) => crate::views::settings::apply_theme(&self.store, &id, window, cx),
            Action::PickSkill => self.pick_skill(cx),
            Action::MoveToBackground => self.move_to_background(cx),
            Action::Skill(name) => {
                let text = format!("/{name} ");
                match (&self.route, &self.agent) {
                    (Route::Agent(_), Some(a)) => {
                        a.update(cx, |a, cx| a.set_composer(&text, window, cx))
                    }
                    _ => self.store.update(cx, |s, cx| {
                        s.toast("Open or start a session first, then pick the skill.", cx)
                    }),
                }
            }
        }
        cx.notify();
    }

    fn side_link(
        &self,
        id: &str,
        icon: IconName,
        label: &str,
        selected: bool,
        trailing: Option<AnyElement>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let t = tokens();
        let mut row = h_flex()
            .id(SharedString::from(id.to_string()))
            .gap(px(10.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(7.))
            .cursor_pointer()
            .text_color(if selected { t.text } else { t.muted })
            .hover(|s| s.bg(t.s3))
            .child(
                Icon::new(icon)
                    .size(px(15.))
                    .text_color(if selected { t.text } else { t.dim }),
            )
            .child(label.to_string());
        if selected {
            row = row.bg(t.s4);
        }
        if let Some(tr) = trailing {
            row = row.child(div().ml_auto().child(tr));
        }
        row
    }

    /// A full-width button in the sidebar or start screen: icon, label, and
    /// a shortcut hint on the right.
    fn wide_button(
        &self,
        id: &str,
        icon: IconName,
        label: &str,
        hint: &str,
        primary: bool,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let t = tokens();
        let (bg, fg, hint_fg) = if primary {
            let (bg, _, _, fg) = crate::theme::primary(&t);
            (bg, fg, fg.opacity(0.55))
        } else {
            (t.s2, t.text, t.dim)
        };
        let mut b = h_flex()
            .id(SharedString::from(id.to_string()))
            .gap(px(8.))
            .px(px(12.))
            .py(px(9.))
            .rounded(px(9.))
            .bg(bg)
            .text_color(fg)
            .cursor_pointer()
            .child(Icon::new(icon).size(px(15.)).text_color(fg))
            .child(
                div()
                    .font_weight(if primary {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .child(label.to_string()),
            )
            .child(
                div()
                    .ml_auto()
                    .text_size(px(11.))
                    .text_color(hint_fg)
                    .child(hint.to_string()),
            );
        if primary {
            let (_, hover, _, _) = crate::theme::primary(&t);
            b = b.hover(move |s| s.bg(hover));
        } else {
            b = b.border_1().border_color(t.line2).hover(|s| s.bg(t.s3));
        }
        b
    }

    fn session_row(&self, a: &AgentInfo, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let selected = self.route == Route::Agent(a.id.clone());
        let status = status_of(a.status);
        let subs = self
            .store
            .read(cx)
            .timelines
            .get(&a.id)
            .map(|tl| {
                tl.items
                    .iter()
                    .filter(|i| {
                        matches!(i, Item2::Tool(e) if e.name == "task" && e.state == ToolState::Running)
                    })
                    .count()
            })
            .unwrap_or(0);
        let sub = match a.status {
            AgentStatus::Waiting => "needs you".to_string(),
            AgentStatus::Running => match subs {
                0 => "running".to_string(),
                1 => "running · 1 sub-agent".to_string(),
                n => format!("running · {n} sub-agents"),
            },
            other => format!(
                "{} · {}",
                status_label(other).to_lowercase(),
                crate::views::history::ago(&a.updated)
            ),
        };
        let id = a.id.clone();
        let mut row = h_flex()
            .id(SharedString::from(format!("sess-{}", a.id)))
            .gap(px(10.))
            .items_start()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(t.s3))
            .on_click(
                cx.listener(move |this, _, window, cx| this.open_agent(id.clone(), window, cx)),
            )
            .child(div().flex_none().pt(px(5.)).child(ui::dot(status)))
            .child(
                v_flex()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text)
                            .child(a.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(if a.status == AgentStatus::Waiting {
                                t.yellow
                            } else {
                                t.muted
                            })
                            .child(sub),
                    ),
            );
        if selected {
            row = row.bg(t.s4);
        }
        row.into_any_element()
    }

    fn earlier_row(&self, s: &SessionSummary, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let selected = self.route == Route::Replay(s.path.clone());
        let path = s.path.clone();
        let turns = match s.turns {
            1 => "1 turn".to_string(),
            n => format!("{n} turns"),
        };
        let mut row = h_flex()
            .id(SharedString::from(format!("saved-{}", s.id)))
            .gap(px(10.))
            .items_start()
            .px(px(10.))
            .py(px(7.))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|st| st.bg(t.s3))
            .on_click(cx.listener(move |this, _, _, cx| this.open_replay(path.clone(), cx)))
            .child(div().flex_none().pt(px(5.)).child(ui::dot(Status::Idle)))
            .child(
                v_flex()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(t.muted)
                            .child(s.title.clone()),
                    )
                    .child(div().text_size(px(11.)).text_color(t.dim).child(format!(
                        "{turns} · {}",
                        crate::views::history::ago(&s.modified)
                    ))),
            );
        if selected {
            row = row.bg(t.s4);
        }
        row.into_any_element()
    }

    /// The project switcher's list: every project, then Open folder and the
    /// start screen.
    fn switcher_menu(&self, groups: &[Group], current: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let mut menu = v_flex()
            .id("switcher-menu")
            .absolute()
            .top(px(66.))
            .left(px(12.))
            .right(px(12.))
            .p(px(6.))
            .gap(px(2.))
            .rounded(px(10.))
            .bg(t.s2)
            .border_1()
            .border_color(t.line2)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.switcher_open = false;
                cx.notify();
            }))
            .child(
                ui::section_inline("Projects")
                    .px(px(8.))
                    .pt(px(4.))
                    .pb(px(4.)),
            );
        for g in groups {
            let p = g.path.clone();
            let active = g
                .live
                .iter()
                .filter(|a| matches!(a.status, AgentStatus::Running | AgentStatus::Waiting))
                .count();
            let waiting = g.live.iter().any(|a| a.status == AgentStatus::Waiting);
            let (dot, note) = if waiting {
                (Status::Waiting, "needs you".to_string())
            } else if active > 0 {
                (Status::Running, format!("{active} running"))
            } else {
                (Status::Idle, crate::views::history::ago(&g.rank.1))
            };
            let mut row = h_flex()
                .id(SharedString::from(format!("switch-{}", g.path)))
                .gap(px(10.))
                .px(px(8.))
                .py(px(7.))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(t.s3))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.project = Some(p.clone());
                    this.switcher_open = false;
                    if this.route == Route::Board {
                        this.board.update(cx, |b, cx| b.show(p.clone(), cx));
                    }
                    cx.notify();
                }))
                .child(ui::dot(dot))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::MEDIUM).child(g.name.clone()))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.dim)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(short_path(&g.path)),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(t.dim)
                        .child(note),
                );
            if g.path == current {
                row = row.bg(t.s4);
            }
            menu = menu.child(row);
        }
        menu.child(div().h(px(1.)).my(px(4.)).bg(t.line))
            .child(
                self.side_link(
                    "switch-open",
                    IconName::FolderOpen,
                    "Open folder…",
                    false,
                    Some(ui::kbd("Ctrl O").into_any_element()),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.switcher_open = false;
                    this.open_folder(cx);
                })),
            )
            .child(
                self.side_link(
                    "switch-home",
                    IconName::LayoutDashboard,
                    "Start screen",
                    false,
                    None,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.switcher_open = false;
                    this.go(Route::Home, window, cx);
                })),
            )
            .into_any_element()
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let n_approvals = {
            let s = self.store.read(cx);
            s.approvals.len() + s.questions.len()
        };
        let badge = (n_approvals > 0).then(|| {
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.canvas)
                .bg(t.yellow)
                .rounded_full()
                .px(px(6.))
                .child(n_approvals.to_string())
                .into_any_element()
        });
        let current = self.current_project(cx);
        let groups = self.groups(cx);
        let here = groups.iter().find(|g| g.path == current);
        let elsewhere = groups
            .iter()
            .filter(|g| g.path != current)
            .flat_map(|g| g.live.iter())
            .filter(|a| matches!(a.status, AgentStatus::Running | AgentStatus::Waiting))
            .count();
        let mut sub = short_path(&current);
        if elsewhere > 0 {
            sub.push_str(&format!(" · {elsewhere} running elsewhere"));
        }
        let switcher = h_flex()
            .id("project-switcher")
            .mx(px(12.))
            .mt(px(12.))
            .mb(px(8.))
            .gap(px(10.))
            .px(px(12.))
            .py(px(9.))
            .rounded(px(10.))
            .bg(t.s2)
            .border_1()
            .border_color(t.line2)
            .cursor_pointer()
            .hover(|s| s.bg(t.s3))
            .on_click(cx.listener(|this, _, _, cx| {
                this.switcher_open = !this.switcher_open;
                cx.notify();
            }))
            .child(
                Icon::new(IconName::Folder)
                    .size(px(16.))
                    .text_color(t.muted),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(group_name(&current)),
                    )
                    .child(div().text_size(px(11.)).text_color(t.muted).child(sub)),
            )
            .child(
                Icon::new(IconName::ChevronsUpDown)
                    .size(px(14.))
                    .text_color(t.dim),
            );
        let new_session = self
            .wide_button(
                "side-new-session",
                IconName::Plus,
                "New session",
                "Ctrl N",
                true,
            )
            .mx(px(12.))
            .mb(px(12.))
            .on_click(cx.listener(|this, _, _, cx| {
                let p = this.current_project(cx);
                this.new_session(p, cx);
            }));
        let mut list = v_flex().gap(px(2.)).px(px(8.)).pb(px(10.));
        match here {
            Some(g) if !g.live.is_empty() || !g.earlier.is_empty() => {
                if !g.live.is_empty() {
                    let (tickets, own): (Vec<_>, Vec<_>) =
                        g.live.iter().partition(|a| a.ticket.is_some());
                    if !own.is_empty() {
                        list = list.child(ui::section("Active"));
                    }
                    for a in own {
                        list = list.child(self.session_row(a, cx));
                    }
                    // Sessions of one plan stay together.
                    let mut roots: BTreeMap<i64, Vec<&AgentInfo>> = BTreeMap::new();
                    for a in tickets {
                        if let Some(t) = &a.ticket {
                            roots.entry(t.root).or_default().push(a);
                        }
                    }
                    for (_, mut sessions) in roots {
                        sessions.sort_by_key(|a| a.ticket.as_ref().map(|t| t.number));
                        let title = sessions[0]
                            .ticket
                            .as_ref()
                            .map(|t| t.root_title.clone())
                            .unwrap_or_default();
                        list = list.child(ui::section(title));
                        for a in sessions {
                            list = list.child(self.session_row(a, cx));
                        }
                    }
                }
                if !g.earlier.is_empty() {
                    list = list.child(ui::section("Earlier"));
                    let all = self.expanded.contains(&g.path);
                    let shown = if all {
                        g.earlier.len()
                    } else {
                        8.min(g.earlier.len())
                    };
                    for s in g.earlier.iter().take(shown) {
                        list = list.child(self.earlier_row(s, cx));
                    }
                    if g.earlier.len() > 8 {
                        let p = g.path.clone();
                        let more = g.earlier.len() - shown;
                        list = list.child(
                            div()
                                .id("earlier-more")
                                .px(px(10.))
                                .py(px(4.))
                                .text_size(px(11.5))
                                .text_color(t.dim)
                                .cursor_pointer()
                                .hover(|s| s.text_color(t.muted))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.expanded.remove(&p) {
                                        this.expanded.insert(p.clone());
                                    }
                                    cx.notify();
                                }))
                                .child(if all {
                                    "Show fewer".to_string()
                                } else {
                                    format!("{more} more…")
                                }),
                        );
                    }
                }
            }
            _ => {
                list = list.child(
                    div()
                        .px(px(10.))
                        .py(px(8.))
                        .text_size(px(12.))
                        .text_color(t.dim)
                        .child("No sessions in this project yet. Start one with New session."),
                );
            }
        }
        let menu = self
            .switcher_open
            .then(|| self.switcher_menu(&groups, &current, cx));
        v_flex()
            .relative()
            .w(px(260.))
            .h_full()
            .flex_none()
            .bg(t.s1)
            .border_r_1()
            .border_color(t.line)
            .child(switcher)
            .child(new_session)
            .child(
                div()
                    .id("side-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(list),
            )
            .child(
                v_flex()
                    .p(px(8.))
                    .gap(px(2.))
                    .border_t_1()
                    .border_color(t.line)
                    .child(
                        self.side_link(
                            "side-board",
                            IconName::LayoutDashboard,
                            "Tickets",
                            self.route == Route::Board,
                            None,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.go(Route::Board, window, cx)),
                        ),
                    )
                    .child(
                        self.side_link(
                            "side-approvals",
                            IconName::Inbox,
                            "Approvals",
                            self.route == Route::Approvals,
                            badge,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| {
                                this.go(Route::Approvals, window, cx)
                            }),
                        ),
                    )
                    .child(
                        self.side_link(
                            "side-settings",
                            IconName::Settings,
                            "Settings",
                            false,
                            None,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.go(Route::Settings, window, cx)),
                        ),
                    ),
            )
            .children(menu.map(|m| gpui_kit::deferred(m).with_priority(1)))
    }

    /// Start screen (full window, as in the design): open a folder, start
    /// without one, or pick a recent project.
    fn home(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let groups = self.groups(cx);
        let any_sessions = groups
            .iter()
            .any(|g| !g.live.is_empty() || !g.earlier.is_empty());
        let mut recent = v_flex().gap(px(2.));
        for g in groups.iter().take(8) {
            let p = g.path.clone();
            let latest = g.live.first().map(|a| a.id.clone());
            let running = g
                .live
                .iter()
                .filter(|a| a.status == AgentStatus::Running)
                .count();
            let waiting = g
                .live
                .iter()
                .filter(|a| a.status == AgentStatus::Waiting)
                .count();
            let total = match g.live.len() + g.earlier.len() {
                1 => "· 1 session".to_string(),
                n => format!("· {n} sessions"),
            };
            let (dot, note, note_color, tail) = if waiting > 0 {
                (
                    Status::Waiting,
                    format!("{waiting} need you"),
                    t.yellow,
                    None,
                )
            } else if running > 0 {
                (
                    Status::Running,
                    format!("{running} running"),
                    t.blue,
                    Some(total),
                )
            } else {
                (
                    Status::Idle,
                    crate::views::history::ago(&g.rank.1),
                    t.dim,
                    None,
                )
            };
            let is_home = g.path == home_dir();
            let (name, path) = if is_home {
                (
                    "Home".to_string(),
                    "~ (sessions without a folder)".to_string(),
                )
            } else {
                (g.name.clone(), short_path(&g.path))
            };
            recent = recent.child(
                h_flex()
                    .id(SharedString::from(format!("home-{}", g.path)))
                    .gap(px(12.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(t.canvas)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.s2).border_color(t.line2))
                    .on_click(cx.listener(move |this, _, window, cx| match &latest {
                        // A project with a live session opens it; otherwise start one.
                        Some(id) => this.open_agent(id.clone(), window, cx),
                        None => this.new_session(p.clone(), cx),
                    }))
                    .child(ui::dot(dot))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                            .child(
                                div()
                                    .font_family(crate::theme::MONO_FONT)
                                    .text_size(px(11.))
                                    .text_color(t.muted)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(path),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.5))
                            .text_color(note_color)
                            .child(note),
                    )
                    .children(tail.map(|x| {
                        div()
                            .flex_none()
                            .text_size(px(12.5))
                            .text_color(t.dim)
                            .child(x)
                    })),
            );
        }
        let back = any_sessions.then(|| {
            h_flex()
                .id("home-back")
                .absolute()
                .top(px(14.))
                .left(px(16.))
                .gap(px(8.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(8.))
                .cursor_pointer()
                .text_color(t.muted)
                .hover(|s| s.bg(t.s3))
                .on_click(cx.listener(|this, _, window, cx| {
                    let last = this
                        .agent
                        .as_ref()
                        .map(|a| a.read(cx).id.clone())
                        .or_else(|| {
                            this.store
                                .read(cx)
                                .agents
                                .iter()
                                .max_by(|a, b| a.updated.cmp(&b.updated))
                                .map(|a| a.id.clone())
                        });
                    // No live session: the latest saved one, read-only.
                    let saved = this.store.read(cx).sessions.first().map(|s| s.path.clone());
                    match (last, saved) {
                        (Some(id), _) => this.open_agent(id, window, cx),
                        (None, Some(path)) => this.open_replay(path, cx),
                        (None, None) => {}
                    }
                }))
                .child(Icon::new(IconName::ChevronLeft).size(px(15.)))
                .child("Back to sessions")
        });
        div()
            .relative()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(t.canvas)
            .children(back)
            .child(
                v_flex()
                    .w(px(560.))
                    .gap(px(20.))
                    .child(
                        v_flex()
                            .gap(px(6.))
                            .child(div().text_size(px(26.)).font_weight(FontWeight::SEMIBOLD).child("Where do you want to work?"))
                            .child(div().text_color(t.muted).child(
                                "Pick a project folder. Sessions you start belong to it and work inside it. No folder? Start in your home folder.",
                            )),
                    )
                    .child(
                        h_flex()
                            .gap(px(10.))
                            .child(
                                self.wide_button("home-open", IconName::FolderOpen, "Open folder…", "Ctrl O", false)
                                    .flex_1()
                                    .py(px(11.))
                                    .bg(t.s3)
                                    .border_color(t.s3)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx))),
                            )
                            .child(
                                self.wide_button("home-nofolder", IconName::Folder, "Start without a folder", "~", false)
                                    .flex_1()
                                    .py(px(11.))
                                    .bg(t.canvas)
                                    .on_click(cx.listener(|this, _, _, cx| this.new_session(home_dir(), cx))),
                            ),
                    )
                    .children((!groups.is_empty()).then(|| {
                        v_flex()
                            .gap(px(4.))
                            .child(ui::section_inline("Recent projects").px(px(4.)).pb(px(2.)))
                            .child(recent)
                    }))
                    .child(div().text_color(t.dim).child(
                        "All projects' sessions are in the sidebar, so you can switch any time. Running sessions keep going when you switch.",
                    )),
            )
            .into_any_element()
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let store = self.store.read(cx);
        let (conn_status, conn_text) = match &store.conn {
            Conn::Connected => (Status::Done, "Connected".to_string()),
            Conn::Connecting => (
                Status::Idle,
                "Connecting to the session service…".to_string(),
            ),
            Conn::Failed(e) => (
                Status::Stopped,
                e.lines().next().unwrap_or("").chars().take(90).collect(),
            ),
        };
        let right: AnyElement = match &store.toast {
            Some((m, _)) => div().text_color(t.text).child(m.clone()).into_any_element(),
            None => div()
                .child("Ctrl K commands · Ctrl N new session · Ctrl O open folder · Ctrl M model")
                .into_any_element(),
        };
        h_flex()
            .h(px(28.))
            .flex_none()
            .px(px(12.))
            .gap(px(16.))
            .bg(t.s1)
            .border_t_1()
            .border_color(t.line)
            .text_size(px(12.))
            .text_color(t.dim)
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(ui::dot(conn_status))
                    .child(conn_text),
            )
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(ui::dot(Status::Running))
                    .child(format!("{} running", store.running())),
            )
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(ui::dot(Status::Waiting))
                    .child(format!("{} waiting", store.waiting())),
            )
            .child(div().flex_1())
            .child(right)
    }

    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        TitleBar::new().child(
            h_flex()
                .w_full()
                .h_full()
                .items_center()
                .gap(px(10.))
                .pl(px(4.))
                .child(ui::mark(22.))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text)
                        .child("Pigeon"),
                )
                .child(
                    div()
                        .text_color(t.dim)
                        .child(format!("/ {}", self.route.title())),
                )
                .child(div().flex_1())
                .child(
                    h_flex()
                        .id("titlebar-search")
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx)))
                        .w(px(340.))
                        .h(px(26.))
                        .px(px(10.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .bg(t.s3)
                        .border_1()
                        .border_color(t.line)
                        .text_color(t.dim)
                        .text_size(px(12.5))
                        .child(Icon::new(IconName::Search).size(px(13.)).text_color(t.dim))
                        .child("Search sessions and commands")
                        .child(div().ml_auto().child(ui::kbd("Ctrl K"))),
                )
                .child(div().flex_1()),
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
        // Settings brings its own navigation in place of the sessions sidebar.
        // Settings brings its own navigation; the start screen stands alone.
        let body = if matches!(self.route, Route::Settings | Route::Home) {
            h_flex()
                .flex_1()
                .min_h_0()
                .child(div().flex_1().min_w_0().h_full().child(page))
        } else {
            h_flex()
                .flex_1()
                .min_h_0()
                .child(self.sidebar(cx))
                .child(div().flex_1().min_w_0().h_full().child(page))
        };
        v_flex()
            .relative()
            .size_full()
            .bg(t.canvas)
            .text_color(t.text)
            .font_family(crate::theme::UI_FONT)
            .text_size(px(13.))
            .on_action(cx.listener(|this, _: &NewAgent, _, cx| {
                let p = this.current_project(cx);
                this.new_session(p, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenFolder, _, cx| this.open_folder(cx)))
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
            .on_action(cx.listener(|this, _: &PickSkill, _, cx| this.pick_skill(cx)))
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
            .child(self.title_bar(cx))
            .child(body)
            .child(self.status_bar(cx))
            .children(self.palette.clone())
    }
}
