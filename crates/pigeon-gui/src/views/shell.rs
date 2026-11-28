//! The window frame: title bar, sidebar, status bar and the routed page.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, TitleBar, h_flex, v_flex};
use gpui_kit::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::theme::tokens;
use crate::ui::{self, Status};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Agents,
    Approvals,
    Sessions,
    Projects,
    Skills,
    Mcp,
    Settings,
}

impl Route {
    fn title(&self) -> &'static str {
        match self {
            Route::Agents => "Agents",
            Route::Approvals => "Approvals",
            Route::Sessions => "Sessions",
            Route::Projects => "Projects",
            Route::Skills => "Skills",
            Route::Mcp => "MCP servers",
            Route::Settings => "Settings",
        }
    }
}

pub struct Shell {
    route: Route,
}

impl Shell {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            route: Route::Agents,
        }
    }

    fn nav(
        &self,
        route: Route,
        icon: &'static str,
        trailing: Option<gpui_kit::AnyElement>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.route == route;
        ui::nav_row(icon, route.title(), selected, trailing)
            .id(SharedString::from(format!("nav-{:?}", route)))
            .cursor_pointer()
            .hover(|s| s.bg(tokens().s3))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.route = route;
                cx.notify();
            }))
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
                        .child("⌕  Search agents, files, commands")
                        .child(div().ml_auto().child(ui::kbd("Ctrl K"))),
                )
                .child(div().flex_1()),
        )
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        v_flex()
            .w(px(210.))
            .h_full()
            .flex_none()
            .bg(t.s1)
            .border_r_1()
            .border_color(t.line)
            .px(px(8.))
            .py(px(10.))
            .gap(px(2.))
            .child(self.nav(Route::Agents, "▦", Some(ui::count(0)), cx))
            .child(self.nav(Route::Approvals, "◔", None, cx))
            .child(self.nav(Route::Sessions, "☰", None, cx))
            .child(self.nav(Route::Projects, "▣", None, cx))
            .child(ui::section("Extend"))
            .child(self.nav(Route::Skills, "✦", None, cx))
            .child(self.nav(Route::Mcp, "⇄", None, cx))
            .child(div().flex_1())
            .child(self.nav(Route::Settings, "⚙", None, cx))
    }

    fn status_bar(&self) -> impl IntoElement {
        let t = tokens();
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
                    .child(ui::dot(Status::Idle))
                    .child("Not connected to the agent service"),
            )
            .child(div().flex_1())
            .child("Ctrl K commands · Ctrl N new agent · Ctrl Q quit")
    }

    fn page(&self) -> impl IntoElement {
        let t = tokens();
        let (title, body): (&'static str, &'static str) = match self.route {
            Route::Agents => (
                "No agents yet",
                "Start an agent to work on a task. Every agent shows up here with its status, latest steps and cost.",
            ),
            Route::Approvals => (
                "Nothing to approve",
                "When an agent wants to edit a file or run a command that no rule covers, the request waits here.",
            ),
            Route::Sessions => (
                "No sessions yet",
                "Finished and past conversations appear here, ready to resume or replay.",
            ),
            Route::Projects => ("No projects yet", "Open a folder to start working in it."),
            Route::Skills => (
                "Skills are coming",
                "Reusable instructions that agents load when a task matches. This screen arrives with skill support.",
            ),
            Route::Mcp => (
                "MCP servers are coming",
                "Connect tools such as a browser or GitHub. This screen arrives with MCP support.",
            ),
            Route::Settings => (
                "Settings",
                "Providers and keys, models, permissions, appearance and keyboard shortcuts.",
            ),
        };
        let action = match self.route {
            Route::Agents => Some(
                Button::new("new-agent")
                    .primary()
                    .label("New agent")
                    .disabled(true)
                    .into_any_element(),
            ),
            Route::Projects => Some(
                Button::new("open-folder")
                    .primary()
                    .label("Open folder")
                    .disabled(true)
                    .into_any_element(),
            ),
            _ => None,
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
                        .text_color(t.text)
                        .child(self.route.title()),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ui::empty_state(title, body, action)),
            )
    }
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        v_flex()
            .size_full()
            .bg(t.canvas)
            .text_color(t.text)
            .font_family(crate::theme::UI_FONT)
            .text_size(px(13.))
            .child(self.title_bar())
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(cx))
                    .child(self.page()),
            )
            .child(self.status_bar())
    }
}
