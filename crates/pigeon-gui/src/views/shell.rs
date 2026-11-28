//! The window frame: title bar, sidebar, status bar and the routed page.

use std::time::Duration;

use gpui_kit::component::{Icon, IconName, TitleBar, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    actions, div, px,
};
use pigeon_protocol::Answer;

use crate::state::{Conn, Store, StoreEvent};
use crate::theme::tokens;
use crate::ui::{self, Status};
use crate::views::agent::AgentView;
use crate::views::approvals::ApprovalsView;
use crate::views::board::{BoardEvent, BoardView, project_name};
use crate::views::history::{HistoryEvent, HistoryView, ReplayView};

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
        DenyApproval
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
    ]);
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
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = cx.new(Store::new);
        let board = cx.new(|cx| BoardView::new(store.clone(), window, cx));
        let approvals = cx.new(|cx| ApprovalsView::new(store.clone(), cx));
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
            _ => {}
        }
        self.route = route;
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
        let n_approvals = store.approvals.len();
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
            None => div().child("Ctrl N new agent · Ctrl 1 agents · Ctrl 2 approvals · Ctrl . stop · Ctrl Q quit").into_any_element(),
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
            .child(format!("Spend today ${:.2}", store.summary.spend_today))
            .child(div().flex_1())
            .child(right)
    }

    fn title_bar(&self) -> impl IntoElement {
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

    fn placeholder(&self) -> AnyElement {
        let t = tokens();
        let (title, body): (&'static str, &'static str) = match self.route {
            Route::Skills => (
                "Skills are coming",
                "Reusable instructions agents load when a task matches. This screen arrives with skill support.",
            ),
            Route::Mcp => (
                "MCP servers are coming",
                "Connect tools such as a browser or GitHub. This screen arrives with MCP support.",
            ),
            Route::Settings => (
                "Settings arrive in a later update",
                "Providers and keys, models, permission rules, appearance and shortcuts. Until then: config.toml and `pigeon login`.",
            ),
            _ => ("", ""),
        };
        v_flex()
            .flex_1()
            .h_full()
            .bg(t.canvas)
            .child(
                h_flex().px(px(18.)).pt(px(14.)).pb(px(10.)).child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.route.title()),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ui::empty_state(title, body, None)),
            )
            .into_any_element()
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
            Route::Approvals => div()
                .size_full()
                .key_context("Approvals")
                .track_focus(&self.approvals_focus)
                .child(self.approvals.clone())
                .into_any_element(),
            _ => self.placeholder(),
        };
        v_flex()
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
            .child(self.title_bar())
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(cx))
                    .child(div().flex_1().min_w_0().h_full().child(page)),
            )
            .child(self.status_bar(cx))
    }
}
