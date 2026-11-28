//! Agents board: a card per agent, a "new agent" form and the approvals rail.

use crate::theme::px;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable, IconName, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, EventEmitter, Focusable, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, relative,
};
use pigeon_protocol::{AgentInfo, AgentStatus, Answer, ApprovalInfo};

use crate::state::Store;
use crate::theme::{MONO_FONT, tokens};
use crate::ui::{self, Status};

pub enum BoardEvent {
    Open(String),
}

pub struct BoardView {
    store: Entity<Store>,
    project: Entity<InputState>,
    model: Entity<InputState>,
    prompt: Entity<TextareaState>,
    pub creating: bool,
    filter: Option<AgentStatus>,
}

impl EventEmitter<BoardEvent> for BoardView {}

pub fn status_of(s: AgentStatus) -> Status {
    match s {
        AgentStatus::Running => Status::Running,
        AgentStatus::Waiting => Status::Waiting,
        AgentStatus::Done => Status::Done,
        AgentStatus::Stopped | AgentStatus::Failed => Status::Stopped,
    }
}

pub fn status_label(s: AgentStatus) -> &'static str {
    match s {
        AgentStatus::Running => "Running",
        AgentStatus::Waiting => "Waiting for you",
        AgentStatus::Done => "Done",
        AgentStatus::Stopped => "Stopped",
        AgentStatus::Failed => "Failed",
    }
}

pub fn project_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

impl BoardView {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let default_project = std::env::current_dir()
            .ok()
            .filter(|d| d.parent().is_some())
            .or_else(|| std::env::var_os("HOME").map(Into::into))
            .map(|p: std::path::PathBuf| p.display().to_string())
            .unwrap_or_default();
        let project = cx.new(|cx| {
            let mut s =
                InputState::new(window, cx).placeholder("Project folder, e.g. ~/work/my-app");
            s.set_value(default_project, window, cx);
            s
        });
        let model = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Model (default from config), e.g. dashscope:qwen-plus")
        });
        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("What should the agent do?")
                .auto_grow(3, 10)
                .submit_on_enter(true)
        });
        cx.subscribe_in(
            &prompt,
            window,
            |this, _, ev: &gpui_kit::component::input::InputEvent, window, cx| {
                if let gpui_kit::component::input::InputEvent::PressEnter { shift: false, .. } = ev
                {
                    this.start(window, cx);
                }
            },
        )
        .detach();
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            project,
            model,
            prompt,
            creating: false,
            filter: None,
        }
    }

    /// Pre-fill the project folder (from Projects → "New agent here").
    pub fn set_project(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = path.to_string();
        self.project
            .update(cx, |s, cx| s.set_value(path, window, cx));
    }

    pub fn set_prompt(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.prompt
            .update(cx, |s, cx| s.set_value(text, window, cx));
    }

    pub fn open_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.creating = true;
        let fh = self.prompt.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.prompt.read(cx).value().to_string();
        if prompt.trim().is_empty() {
            return;
        }
        let mut project = self.project.read(cx).value().trim().to_string();
        if let Some(rest) = project.strip_prefix("~/")
            && let Some(home) = std::env::var_os("HOME")
        {
            project = std::path::Path::new(&home).join(rest).display().to_string();
        }
        let model = Some(self.model.read(cx).value().trim().to_string()).filter(|m| !m.is_empty());
        self.store
            .update(cx, |s, cx| s.create_agent(project, prompt, model, cx));
        self.prompt.update(cx, |s, cx| s.set_value("", window, cx));
        self.creating = false;
        cx.notify();
    }

    fn form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        v_flex()
            .mx(px(18.))
            .mb(px(12.))
            .p(px(14.))
            .gap(px(10.))
            .rounded(px(10.))
            .bg(t.s2)
            .border_1()
            .border_color(t.line2)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("New agent"))
            .child(
                h_flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.project).aria_label("Project folder")),
                    )
                    .child(
                        div()
                            .w(px(320.))
                            .child(Input::new(&self.model).aria_label("Model")),
                    ),
            )
            .child(Textarea::new(&self.prompt).aria_label("Task for the new agent"))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.dim)
                            .child("Enter starts it · Shift+Enter new line"),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("cancel-new")
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.creating = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("start-new")
                            .primary()
                            .label("Start agent")
                            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                    ),
            )
    }

    fn card(
        &self,
        a: &AgentInfo,
        pending: Option<&ApprovalInfo>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = tokens();
        let id = a.id.clone();
        let steps = a
            .recent
            .iter()
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|s| {
                h_flex()
                    .gap(px(8.))
                    .font_family(MONO_FONT)
                    .text_size(px(11.5))
                    .text_color(t.muted)
                    .min_w_0()
                    .child(
                        div()
                            .flex_none()
                            .text_color(if s.is_error { t.red } else { t.text })
                            .child(s.tool.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(s.summary.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(t.dim)
                            .child(s.result.clone().unwrap_or_else(|| "…".into())),
                    )
            });
        let cost = a
            .cost
            .map(|c| format!("${c:.2}"))
            .unwrap_or_else(|| "–".into());
        let mut card = v_flex()
            .id(SharedString::from(format!("card-{}", a.id)))
            .w(relative(0.32))
            .min_w(px(260.))
            .flex_grow(1.)
            .p(px(14.))
            .gap(px(10.))
            .rounded(px(10.))
            .bg(t.s2)
            .border_1()
            .border_color(t.line)
            .cursor_pointer()
            .hover(|s| s.border_color(t.line2).bg(t.s3))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(BoardEvent::Open(id.clone()))))
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(ui::dot(status_of(a.status)))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(status_of(a.status).color(&t))
                            .child(status_label(a.status)),
                    )
                    .child(div().ml_auto().child(ui::tag(project_name(&a.project)))),
            )
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(13.5))
                    .child(a.title.clone()),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.dim)
                    .child(format!("{} · {}", a.model, a.mode)),
            )
            .child(v_flex().gap(px(4.)).children(steps));
        if let Some(p) = pending {
            card = card.child(
                h_flex()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.yellow.opacity(0.35))
                    .bg(t.yellow.opacity(0.06))
                    .text_size(px(12.))
                    .child(
                        div()
                            .text_color(t.yellow)
                            .font_weight(FontWeight::MEDIUM)
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(format!("{} {}?", verb(&p.request.tool), p.request.summary)),
                    ),
            );
        }
        if let Some(e) = &a.last_error
            && a.status == AgentStatus::Failed
        {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.red)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(e.clone()),
            );
        }
        card.child(
            h_flex()
                .gap(px(12.))
                .pt(px(9.))
                .border_t_1()
                .border_color(t.line)
                .text_size(px(11.5))
                .text_color(t.dim)
                .child(format!("{} steps", a.steps))
                .child({
                    let errs = a.problems.iter().filter(|d| d.severity == "error").count();
                    div().text_color(t.red).child(if errs > 0 {
                        format!("{errs} errors")
                    } else {
                        String::new()
                    })
                })
                .child({
                    let live = a.debug.as_ref().is_some_and(|d| {
                        matches!(d.state.as_str(), "starting" | "stopped" | "running")
                    });
                    let controlling = a
                        .computer
                        .as_ref()
                        .is_some_and(|c| c.state == "controlling");
                    div().text_color(t.yellow).child(if controlling {
                        "controlling computer".to_string()
                    } else if live {
                        "debugging".to_string()
                    } else {
                        String::new()
                    })
                })
                .child({
                    let (done, total, _) = pigeon_core::todo_progress(&a.todos);
                    if total > 0 {
                        format!("{done}/{total} tasks")
                    } else {
                        String::new()
                    }
                })
                .child(format!("{} ctx", human(a.context_tokens)))
                .child(cost)
                .child(div().flex_1())
                .child(if a.queued > 0 {
                    format!("{} queued", a.queued)
                } else {
                    String::new()
                }),
        )
        .into_any_element()
    }

    fn rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let store = self.store.read(cx);
        let approvals = store.approvals.clone();
        let summary = store.summary.clone();
        let mut rail = v_flex()
            .w(px(300.))
            .h_full()
            .flex_none()
            .bg(t.s1)
            .border_l_1()
            .border_color(t.line)
            .child(
                h_flex()
                    .px(px(14.))
                    .pt(px(14.))
                    .pb(px(8.))
                    .child(ui::section_inline("Approvals"))
                    .child(
                        div()
                            .ml_auto()
                            .text_size(px(12.))
                            .text_color(t.dim)
                            .child(format!("{} waiting", approvals.len())),
                    ),
            );
        if approvals.is_empty() {
            rail = rail.child(
                div()
                    .px(px(14.))
                    .text_size(px(12.5))
                    .text_color(t.dim)
                    .child("Nothing waiting. Requests that no rule covers show up here."),
            );
        }
        for a in approvals.iter().take(6) {
            let (once, deny) = (a.id.clone(), a.id.clone());
            rail = rail.child(
                v_flex()
                    .mx(px(10.))
                    .mb(px(10.))
                    .p(px(10.))
                    .gap(px(8.))
                    .rounded(px(10.))
                    .bg(t.s2)
                    .border_1()
                    .border_color(t.line)
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .text_size(px(12.))
                            .child(ui::dot(Status::Waiting))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(verb(&a.request.tool).to_string()),
                            )
                            .child(
                                div()
                                    .text_color(t.dim)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(format!("· {}", a.agent_title)),
                            ),
                    )
                    .child(ui::code_block(&a.request.summary))
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .child(
                                Button::new(SharedString::from(format!("allow-{}", a.id)))
                                    .primary()
                                    .label("Allow")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let id = once.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.answer(&id, Answer::AllowOnce, None, cx)
                                        });
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("deny-{}", a.id)))
                                    .danger()
                                    .label("Deny")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let id = deny.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.answer(&id, Answer::Deny, None, cx)
                                        });
                                    })),
                            ),
                    ),
            );
        }
        rail.child(div().flex_1()).child(
            v_flex()
                .px(px(14.))
                .pb(px(14.))
                .gap(px(6.))
                .text_size(px(12.))
                .text_color(t.muted)
                .child(ui::section_inline("Today"))
                .child(stat("Model calls", summary.model_calls_today.to_string()))
                .child(stat("Tool calls", summary.tool_calls_today.to_string()))
                .child(stat("Spend", format!("${:.2}", summary.spend_today)))
                .child(stat("Denied calls", summary.denied_today.to_string())),
        )
    }
}

pub fn verb(tool: &str) -> &'static str {
    match tool {
        "edit_file" | "write_file" => "Edit file",
        "shell" => "Run command",
        "web_fetch" => "Fetch page",
        "web_search" => "Search the web",
        _ => "Use tool",
    }
}

fn stat(label: &'static str, value: String) -> impl IntoElement {
    let t = tokens();
    h_flex().child(label).child(
        div()
            .ml_auto()
            .font_family(MONO_FONT)
            .text_color(t.text)
            .child(value),
    )
}

pub fn human(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

impl Render for BoardView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let store = self.store.read(cx);
        let connected = store.connected();
        let agents: Vec<AgentInfo> = store
            .agents
            .iter()
            .filter(|a| self.filter.is_none_or(|f| a.status == f))
            .cloned()
            .collect();
        let all = store.agents.len();
        let (running, waiting) = (store.running(), store.waiting());
        let done = store
            .agents
            .iter()
            .filter(|a| a.status == AgentStatus::Done)
            .count();
        let pending: Vec<ApprovalInfo> = store.approvals.clone();
        let chip = |label: String,
                    f: Option<AgentStatus>,
                    current: Option<AgentStatus>,
                    cx: &mut Context<Self>| {
            let on = f == current;
            div()
                .id(SharedString::from(format!("chip-{label}")))
                .px(px(9.))
                .rounded_full()
                .border_1()
                .border_color(if on { t.line2 } else { t.line })
                .bg(if on { t.s4 } else { t.canvas })
                .text_size(px(12.))
                .text_color(if on { t.text } else { t.muted })
                .cursor_pointer()
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.filter = f;
                    cx.notify();
                }))
        };
        let cur = self.filter;
        let header = h_flex()
            .px(px(18.))
            .pt(px(14.))
            .pb(px(10.))
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Agents"),
            )
            .child(chip(format!("All {all}"), None, cur, cx))
            .child(chip(
                format!("Running {running}"),
                Some(AgentStatus::Running),
                cur,
                cx,
            ))
            .child(chip(
                format!("Waiting {waiting}"),
                Some(AgentStatus::Waiting),
                cur,
                cx,
            ))
            .child(chip(
                format!("Done {done}"),
                Some(AgentStatus::Done),
                cur,
                cx,
            ))
            .child(div().flex_1())
            .child(
                Button::new("new-agent")
                    .primary()
                    .icon(IconName::Plus)
                    .label("New agent")
                    .disabled(!connected)
                    .on_click(cx.listener(|this, _, window, cx| this.open_form(window, cx))),
            );
        let mut body = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(t.canvas)
            .child(header);
        if self.creating {
            body = body.child(self.form(cx));
        }
        if agents.is_empty() && !self.creating {
            let (title, text) = if connected {
                (
                    "No agents yet",
                    "Start an agent to work on a task. Every agent shows up here with its status, latest steps and cost.",
                )
            } else {
                (
                    "Connecting to the agent service",
                    "Pigeon Desktop starts pigeond on its own. If this doesn't go away, check `pigeon daemon logs`.",
                )
            };
            body = body.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ui::empty_state(title, text, None)),
            );
        } else {
            let cards: Vec<AnyElement> = agents
                .iter()
                .map(|a| self.card(a, pending.iter().find(|p| p.agent_id == a.id), cx))
                .collect();
            body = body.child(
                div()
                    .id("board-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(12.))
                            .px(px(18.))
                            .pb(px(18.))
                            .children(cards),
                    ),
            );
        }
        h_flex()
            .size_full()
            .min_h_0()
            .child(body)
            .child(self.rail(cx))
    }
}
