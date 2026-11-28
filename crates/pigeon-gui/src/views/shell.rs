//! The window frame: title bar, sidebar, status bar and the routed page.

use std::time::Duration;

use crate::theme::px;
use gpui_kit::component::{Icon, IconName, TitleBar, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    actions, div,
};
use pigeon_protocol::Answer;

use crate::state::{Conn, Store, StoreEvent};
use crate::theme::tokens;
use crate::ui::{self, Status};
use crate::views::agent::AgentView;
use crate::views::approvals::ApprovalsView;
use crate::views::board::{BoardEvent, BoardView, project_name};
use crate::views::history::{HistoryEvent, HistoryView, ReplayView};
use crate::views::mcp::McpView;
use crate::views::palette::{self, Action, Item, PaletteEvent, PaletteView};
use crate::views::settings::{Section, SettingsView};
use crate::views::skills::SkillsView;

actions!(
    pigeon,
    [
        NewAgent,
        GoAgents,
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
        GoSessions,
        GoProjects,
        GoSettings
    ]
);

pub fn bind_keys(cx: &mut gpui_kit::App) {
    use gpui_kit::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("ctrl-n", NewAgent, None),
        KeyBinding::new("ctrl-1", GoAgents, None),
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
        KeyBinding::new("ctrl-3", GoSessions, None),
        KeyBinding::new("ctrl-4", GoProjects, None),
        KeyBinding::new("ctrl-,", GoSettings, None),
    ]);
    palette::bind_keys(cx);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    Agents,
    Agent(String),
    Approvals,
    Replay(String),
    Sessions,
    Projects,
    Skills,
    Mcp,
    Usage,
    Settings,
}

impl Route {
    fn title(&self) -> &'static str {
        match self {
            Route::Agents | Route::Agent(_) => "Agents",
            Route::Approvals => "Approvals",
            Route::Sessions | Route::Replay(_) => "Sessions",
            Route::Projects => "Projects",
            Route::Skills => "Skills",
            Route::Mcp => "MCP servers",
            Route::Usage => "Usage",
            Route::Settings => "Settings",
        }
    }
}

pub struct Shell {
    store: Entity<Store>,
    route: Route,
    board: Entity<BoardView>,
    agent: Option<Entity<AgentView>>,
    approvals: Entity<ApprovalsView>,
    approvals_focus: FocusHandle,
    projects: Entity<HistoryView>,
    sessions: Entity<HistoryView>,
    replay: Option<Entity<ReplayView>>,
    settings: Entity<SettingsView>,
    skills: Entity<SkillsView>,
    usage: Entity<crate::views::usage::UsageView>,
    mcp: Entity<McpView>,
    palette: Option<Entity<PaletteView>>,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = cx.new(Store::new);
        let board = cx.new(|cx| BoardView::new(store.clone(), window, cx));
        let approvals = cx.new(|cx| ApprovalsView::new(store.clone(), cx));
        let settings = cx.new(|cx| SettingsView::new(store.clone(), window, cx));
        let skills = cx.new(|cx| SkillsView::new(store.clone(), window, cx));
        let usage = cx.new(|cx| crate::views::usage::UsageView::new(store.clone(), cx));
        let mcp = cx.new(|cx| McpView::new(store.clone(), cx));
        let projects = cx.new(|cx| HistoryView::new(store.clone(), false, cx));
        let sessions = cx.new(|cx| HistoryView::new(store.clone(), true, cx));
        for h in [&projects, &sessions] {
            cx.subscribe_in(
                h,
                window,
                |this, _, ev: &HistoryEvent, window, cx| match ev {
                    HistoryEvent::NewAgentIn(path) => {
                        let path = path.clone();
                        this.board.update(cx, |b, cx| {
                            b.set_project(&path, window, cx);
                            b.open_form(window, cx);
                        });
                        this.route = Route::Agents;
                        cx.notify();
                    }
                    HistoryEvent::Replay(path) => {
                        let store = this.store.clone();
                        let path = path.clone();
                        this.replay = Some(cx.new(|_| ReplayView::new(store, path.clone())));
                        this.route = Route::Replay(path);
                        cx.notify();
                    }
                },
            )
            .detach();
        }
        cx.subscribe_in(
            &board,
            window,
            |this, _, ev: &BoardEvent, window, cx| match ev {
                BoardEvent::Open(id) => this.open_agent(id.clone(), window, cx),
            },
        )
        .detach();
        cx.subscribe_in(
            &store,
            window,
            |this, _, ev: &StoreEvent, window, cx| match ev {
                StoreEvent::Created(id) => this.open_agent(id.clone(), window, cx),
                StoreEvent::QuestionAdded(q) => {
                    if !window.is_window_active() {
                        crate::prefs::notify(
                            &format!("{} has a question", q.agent_title),
                            &q.question.question,
                        );
                    }
                }
                StoreEvent::ControlStarted(title) => {
                    // Always: the agent's clicks may be going to another window.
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
            route: Route::Agents,
            board,
            agent: None,
            approvals,
            approvals_focus: cx.focus_handle(),
            projects,
            sessions,
            replay: None,
            settings,
            skills,
            usage,
            mcp,
            palette: None,
        }
    }

    fn open_agent(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent.as_ref().is_none_or(|a| a.read(cx).id != id) {
            let store = self.store.clone();
            let id2 = id.clone();
            self.agent = Some(cx.new(|cx| AgentView::new(store, id2, window, cx)));
        }
        self.route = Route::Agent(id);
        if let Some(a) = &self.agent {
            a.update(cx, |a, cx| a.focus_composer(window, cx));
        }
        cx.notify();
    }

    fn go(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        if route == Route::Approvals {
            window.focus(&self.approvals_focus, cx);
        }
        match route {
            Route::Projects => self.projects.update(cx, |h, cx| h.refresh(cx)),
            Route::Sessions => self.sessions.update(cx, |h, cx| h.refresh(cx)),
            Route::Settings => self.settings.update(cx, |v, cx| v.refresh(cx)),
            Route::Skills => self.skills.update(cx, |v, cx| v.refresh(cx)),
            Route::Mcp => self.mcp.update(cx, |v, cx| v.refresh(cx)),
            Route::Usage => self.usage.update(cx, |v, cx| v.refresh(cx)),
            _ => {}
        }
        self.route = route;
        cx.notify();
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
            group: "Commands",
            icon,
            label: label.into(),
            hint: hint.into(),
            action,
        };
        let mut items = vec![
            cmd(IconName::Plus, "New agent", "Ctrl N", Action::NewAgent),
            cmd(
                IconName::LayoutDashboard,
                "Go to Agents",
                "Ctrl 1",
                Action::Go(Route::Agents),
            ),
            cmd(
                IconName::Inbox,
                "Go to Approvals",
                "Ctrl 2",
                Action::Go(Route::Approvals),
            ),
            cmd(
                IconName::BookOpen,
                "Go to Sessions",
                "Ctrl 3",
                Action::Go(Route::Sessions),
            ),
            cmd(
                IconName::FolderOpen,
                "Go to Projects",
                "Ctrl 4",
                Action::Go(Route::Projects),
            ),
            cmd(
                IconName::Settings,
                "Settings",
                "Ctrl ,",
                Action::Go(Route::Settings),
            ),
            cmd(
                IconName::Settings,
                "Settings: Providers & keys",
                "",
                Action::Settings(Section::Providers),
            ),
            cmd(
                IconName::Settings,
                "Settings: Permission rules",
                "",
                Action::Settings(Section::Permissions),
            ),
            cmd(
                IconName::Settings,
                "Settings: Defaults",
                "",
                Action::Settings(Section::Defaults),
            ),
            cmd(
                IconName::Settings,
                "Settings: Keyboard shortcuts",
                "",
                Action::Settings(Section::Keyboard),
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
        items.push(cmd(
            IconName::Network,
            "MCP servers",
            "",
            Action::Go(Route::Mcp),
        ));
        for k in self.store.read(cx).skills.iter().filter(|k| k.enabled) {
            items.push(Item {
                group: "Skills",
                icon: IconName::Star,
                label: format!("Skill: {}", k.name),
                hint: k.description.chars().take(60).collect(),
                action: Action::Skill(k.name.clone()),
            });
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
                    "Stop this agent",
                    "Ctrl .",
                    Action::StopAgent,
                ),
            );
        }
        let store = self.store.read(cx);
        for a in &store.agents {
            items.push(Item {
                group: "Agents",
                icon: IconName::Bot,
                label: a.title.clone(),
                hint: format!("{} · {:?}", project_name(&a.project), a.status).to_lowercase(),
                action: Action::OpenAgent(a.id.clone()),
            });
        }
        for s in store.sessions.iter().take(40) {
            items.push(Item {
                group: "Sessions",
                icon: IconName::BookOpen,
                label: s.title.clone(),
                hint: format!(
                    "{} · {}",
                    project_name(&s.project),
                    crate::views::history::ago(&s.modified)
                ),
                action: Action::Replay(s.path.clone()),
            });
        }
        for s in store.sessions.iter().take(10) {
            items.push(Item {
                group: "Resume as agent",
                icon: IconName::Play,
                label: s.title.clone(),
                hint: project_name(&s.project),
                action: Action::Resume(s.path.clone()),
            });
        }
        self.open_overlay(
            "Go to",
            "Search commands, agents and sessions",
            items,
            false,
            window,
            cx,
        );
    }

    fn open_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let agent = match &self.route {
            Route::Agent(id) => Some(id.clone()),
            _ => None,
        };
        let store = self.store.read(cx);
        let current = match &agent {
            Some(id) => store.agent(id).map(|a| a.model.clone()),
            None => store.settings.as_ref().and_then(|s| s.model.clone()),
        };
        let models = store.all_models();
        let loading = store.providers.is_empty();
        if loading {
            self.store.update(cx, |s, cx| s.refresh_providers(cx));
        }
        let items: Vec<Item> = models
            .into_iter()
            .map(|m| Item {
                group: "Models",
                icon: IconName::Bot,
                hint: if current.as_deref() == Some(m.as_str()) {
                    "current".into()
                } else {
                    String::new()
                },
                action: Action::SetModel {
                    agent: agent.clone(),
                    model: m.clone(),
                },
                label: m,
            })
            .collect();
        let title = if agent.is_some() {
            "Model for this agent"
        } else {
            "Default model"
        };
        let ph = if loading {
            "Loading models… or type provider:model"
        } else {
            "Filter models, or type provider:model"
        };
        // Keep the agent id for typed entries even when the list is empty.
        let mut items = items;
        if items.is_empty() {
            items.push(Item {
                group: "Models",
                icon: IconName::Bot,
                label: current.clone().unwrap_or_else(|| "no models listed".into()),
                hint: "current".into(),
                action: Action::SetModel {
                    agent: agent.clone(),
                    model: current.unwrap_or_default(),
                },
            });
        }
        self.open_overlay(title, ph, items, true, window, cx);
    }

    fn run(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) {
        match a {
            Action::Go(r) => self.go(r, window, cx),
            Action::NewAgent => {
                self.route = Route::Agents;
                self.board.update(cx, |b, cx| b.open_form(window, cx));
            }
            Action::StopAgent => {
                if let Some(a) = &self.agent {
                    a.update(cx, |a, cx| a.stop(cx));
                }
            }
            Action::OpenAgent(id) => self.open_agent(id, window, cx),
            Action::Replay(path) => {
                let store = self.store.clone();
                self.replay = Some(cx.new(|_| ReplayView::new(store, path.clone())));
                self.route = Route::Replay(path);
            }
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
            Action::Settings(section) => {
                self.settings.update(cx, |v, cx| v.show(section, cx));
                self.go(Route::Settings, window, cx);
            }
            Action::ZoomIn => crate::theme::set_zoom(crate::theme::zoom() + 0.1, window, cx),
            Action::ZoomOut => crate::theme::set_zoom(crate::theme::zoom() - 0.1, window, cx),
            Action::ZoomReset => crate::theme::set_zoom(1.0, window, cx),
            Action::Theme(id) => crate::views::settings::apply_theme(&self.store, &id, window, cx),
            Action::Skill(name) => {
                let text = format!("/{name} ");
                match (&self.route, &self.agent) {
                    (Route::Agent(_), Some(a)) => {
                        a.update(cx, |a, cx| a.set_composer(&text, window, cx))
                    }
                    _ => {
                        self.route = Route::Agents;
                        self.board.update(cx, |b, cx| {
                            b.set_prompt(&text, window, cx);
                            b.open_form(window, cx);
                        });
                    }
                }
            }
        }
        cx.notify();
    }

    fn nav(
        &self,
        route: Route,
        icon: IconName,
        trailing: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = tokens();
        let selected = match (&self.route, &route) {
            (Route::Agent(_), Route::Agents) => true,
            (Route::Replay(_), Route::Sessions) => true,
            (a, b) => a == b,
        };
        let r = route.clone();
        let mut row = h_flex()
            .id(SharedString::from(format!("nav-{}", route.title())))
            .gap(px(10.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(7.))
            .cursor_pointer()
            .text_color(if selected { t.text } else { t.muted })
            .hover(|s| s.bg(t.s3))
            .on_click(cx.listener(move |this, _, window, cx| this.go(r.clone(), window, cx)))
            .child(
                Icon::new(icon)
                    .size(px(15.))
                    .text_color(if selected { t.text } else { t.dim }),
            )
            .child(route.title());
        if selected {
            row = row.bg(t.s4);
        }
        if let Some(tr) = trailing {
            row = row.child(div().ml_auto().child(tr));
        }
        row
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let store = self.store.read(cx);
        let n_agents = store.agents.len();
        let n_approvals = store.approvals.len() + store.questions.len();
        let mut projects: Vec<(String, Status)> = Vec::new();
        for a in &store.agents {
            let name = project_name(&a.project);
            let st = crate::views::board::status_of(a.status);
            match projects.iter_mut().find(|(n, _)| *n == name) {
                Some((_, s)) => {
                    if st == Status::Waiting || (st == Status::Running && *s != Status::Waiting) {
                        *s = st;
                    }
                }
                None => projects.push((name, st)),
            }
        }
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
        let mut side = v_flex()
            .w(px(210.))
            .h_full()
            .flex_none()
            .bg(t.s1)
            .border_r_1()
            .border_color(t.line)
            .px(px(8.))
            .py(px(10.))
            .gap(px(2.))
            .child(self.nav(
                Route::Agents,
                IconName::LayoutDashboard,
                Some(ui::count(n_agents)),
                cx,
            ))
            .child(self.nav(Route::Approvals, IconName::Inbox, badge, cx))
            .child(self.nav(Route::Sessions, IconName::BookOpen, None, cx))
            .child(self.nav(Route::Projects, IconName::FolderOpen, None, cx))
            .child(self.nav(Route::Usage, IconName::ChartPie, None, cx))
            .child(ui::section("Extend"))
            .child(self.nav(Route::Skills, IconName::Star, None, cx))
            .child(self.nav(Route::Mcp, IconName::Network, None, cx));
        if !projects.is_empty() {
            side = side.child(ui::section("Projects"));
            for (name, st) in projects.into_iter().take(8) {
                side = side.child(
                    h_flex()
                        .gap(px(10.))
                        .px(px(10.))
                        .py(px(5.))
                        .text_color(t.muted)
                        .child(ui::dot(st))
                        .child(name),
                );
            }
        }
        side.child(div().flex_1())
            .child(self.nav(Route::Settings, IconName::Settings, None, cx))
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let store = self.store.read(cx);
        let (conn_status, conn_text) = match &store.conn {
            Conn::Connected => (Status::Done, "Connected".to_string()),
            Conn::Connecting => (Status::Idle, "Connecting to the agent service…".to_string()),
            Conn::Failed(e) => (
                Status::Stopped,
                e.lines().next().unwrap_or("").chars().take(90).collect(),
            ),
        };
        let right: AnyElement = match &store.toast {
            Some((m, _)) => div().text_color(t.text).child(m.clone()).into_any_element(),
            None => div()
                .child("Ctrl K commands · Ctrl M model · Ctrl N new agent · Ctrl = / − zoom")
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
            .child(format!(
                "Tokens today {}",
                pigeon_core::budget::human(store.summary.tokens_today)
            ))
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
                        .child("Search agents, files, commands")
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
            Route::Agents => self.board.clone().into_any_element(),
            Route::Agent(_) => match &self.agent {
                Some(a) => a.clone().into_any_element(),
                None => self.board.clone().into_any_element(),
            },
            Route::Projects => self.projects.clone().into_any_element(),
            Route::Sessions => self.sessions.clone().into_any_element(),
            Route::Replay(_) => match &self.replay {
                Some(r) => r.clone().into_any_element(),
                None => self.sessions.clone().into_any_element(),
            },
            Route::Settings => self.settings.clone().into_any_element(),
            Route::Skills => self.skills.clone().into_any_element(),
            Route::Mcp => self.mcp.clone().into_any_element(),
            Route::Usage => self.usage.clone().into_any_element(),
            Route::Approvals => div()
                .size_full()
                .key_context("Approvals")
                .track_focus(&self.approvals_focus)
                .child(self.approvals.clone())
                .into_any_element(),
        };
        v_flex()
            .relative()
            .size_full()
            .bg(t.canvas)
            .text_color(t.text)
            .font_family(crate::theme::UI_FONT)
            .text_size(px(13.))
            .on_action(cx.listener(|this, _: &NewAgent, window, cx| {
                this.route = Route::Agents;
                this.board.update(cx, |b, cx| b.open_form(window, cx));
                cx.notify();
            }))
            .on_action(
                cx.listener(|this, _: &GoAgents, window, cx| this.go(Route::Agents, window, cx)),
            )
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
            .on_action(
                cx.listener(|this, _: &GoSessions, window, cx| {
                    this.go(Route::Sessions, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &GoProjects, window, cx| {
                    this.go(Route::Projects, window, cx)
                }),
            )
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
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(cx))
                    .child(div().flex_1().min_w_0().h_full().child(page)),
            )
            .child(self.status_bar(cx))
            .children(self.palette.clone())
    }
}
