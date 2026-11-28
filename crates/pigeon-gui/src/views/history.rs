//! Projects and sessions: where past work lives, and a way back into it.

use crate::theme::px;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{IconName, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, Entity, EventEmitter, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathPromptOptions, Render, SharedString, StatefulInteractiveElement, Styled,
    Window, div, relative,
};

use crate::state::Store;
use crate::state::timeline::{Item, Timeline, ToolState};
use crate::theme::{MONO_FONT, tokens};
use crate::ui::{self, Status};
use crate::views::board::project_name;

pub enum HistoryEvent {
    /// Start a new agent in this folder.
    NewAgentIn(String),
    /// Open a session read-only.
    Replay(String),
}

/// Projects (cards) and recent sessions (table). `sessions_only` hides the cards.
pub struct HistoryView {
    store: Entity<Store>,
    sessions_only: bool,
}

impl EventEmitter<HistoryEvent> for HistoryView {}

pub fn ago(rfc3339: &str) -> String {
    let Ok(t) = chrono::DateTime::parse_from_rfc3339(rfc3339) else {
        return rfc3339.to_string();
    };
    let secs = (chrono::Local::now().fixed_offset() - t)
        .num_seconds()
        .max(0);
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86400 => format!("{} h ago", secs / 3600),
        86400..172800 => "yesterday".into(),
        _ => format!("{} days ago", secs / 86400),
    }
}

impl HistoryView {
    pub fn new(store: Entity<Store>, sessions_only: bool, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        store.update(cx, |s, cx| s.refresh_history(cx));
        Self {
            store,
            sessions_only,
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| s.refresh_history(cx));
    }

    fn open_folder(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open project".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.into_iter().next()
            {
                let _ = this.update(cx, |_, cx| {
                    cx.emit(HistoryEvent::NewAgentIn(p.display().to_string()))
                });
            }
        })
        .detach();
    }

    fn project_cards(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let projects = self.store.read(cx).projects.clone();
        if projects.is_empty() {
            return div()
                .px(px(26.))
                .text_color(t.dim)
                .text_size(px(12.5))
                .child("No projects yet. Open a folder to start an agent in it.")
                .into_any_element();
        }
        let cards = projects.into_iter().take(12).map(|p| {
            let path = p.path.clone();
            let status = if p.waiting > 0 {
                (Status::Waiting, format!("{} waiting", p.waiting))
            } else if p.running > 0 {
                (Status::Running, format!("{} running", p.running))
            } else {
                (Status::Done, "idle".to_string())
            };
            let files = if p.instruction_files.is_empty() {
                "no instruction file".to_string()
            } else {
                p.instruction_files.join(", ")
            };
            v_flex()
                .w(relative(0.32))
                .min_w(px(240.))
                .flex_grow(1.)
                .p(px(14.))
                .gap(px(8.))
                .rounded(px(10.))
                .bg(t.s2)
                .border_1()
                .border_color(t.line)
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(p.name.clone()),
                        )
                        .child(
                            div()
                                .ml_auto()
                                .flex()
                                .gap(px(6.))
                                .items_center()
                                .child(ui::dot(status.0))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(status.0.color(&t))
                                        .child(status.1),
                                ),
                        ),
                )
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(t.dim)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(p.path.clone()),
                )
                .child(div().text_size(px(12.)).text_color(t.muted).child(format!(
                    "{}{}",
                    p.branch.map(|b| format!("⎇ {b} · ")).unwrap_or_default(),
                    files
                )))
                .child(
                    h_flex()
                        .gap(px(10.))
                        .pt(px(9.))
                        .border_t_1()
                        .border_color(t.line)
                        .text_size(px(11.5))
                        .text_color(t.dim)
                        .child(format!("{} sessions", p.sessions))
                        .child(p.last_active.as_deref().map(ago).unwrap_or_default())
                        .child(div().flex_1())
                        .child(
                            Button::new(SharedString::from(format!("new-in-{}", p.path)))
                                .icon(IconName::Plus)
                                .label("New agent here")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(HistoryEvent::NewAgentIn(path.clone()))
                                })),
                        ),
                )
        });
        div()
            .flex()
            .flex_wrap()
            .gap(px(12.))
            .px(px(26.))
            .children(cards)
            .into_any_element()
    }

    fn sessions_table(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let sessions = self.store.read(cx).sessions.clone();
        if sessions.is_empty() {
            return div()
                .px(px(26.))
                .text_color(t.dim)
                .text_size(px(12.5))
                .child("No saved sessions yet.")
                .into_any_element();
        }
        let head = h_flex()
            .px(px(14.))
            .py(px(8.))
            .gap(px(12.))
            .border_b_1()
            .border_color(t.line)
            .text_size(px(11.))
            .text_color(t.dim)
            .child(div().flex_1().child("SESSION"))
            .child(div().w(px(130.)).child("PROJECT"))
            .child(div().w(px(170.)).child("MODEL"))
            .child(div().w(px(50.)).child("TURNS"))
            .child(div().w(px(90.)).child("WHEN"))
            .child(div().w(px(170.)));
        let rows = sessions.into_iter().take(200).map(|s| {
            let (resume, replay) = (s.path.clone(), s.path.clone());
            h_flex()
                .px(px(14.))
                .py(px(8.))
                .gap(px(12.))
                .border_b_1()
                .border_color(t.line)
                .text_size(px(12.5))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(s.title.clone()),
                )
                .child(
                    div()
                        .w(px(130.))
                        .text_color(t.muted)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(project_name(&s.project)),
                )
                .child(
                    div()
                        .w(px(170.))
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(t.muted)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(s.model.clone()),
                )
                .child(
                    div()
                        .w(px(50.))
                        .font_family(MONO_FONT)
                        .child(s.turns.to_string()),
                )
                .child(div().w(px(90.)).text_color(t.dim).child(ago(&s.modified)))
                .child(
                    h_flex()
                        .w(px(170.))
                        .gap(px(6.))
                        .child(
                            Button::new(SharedString::from(format!("resume-{}", s.id)))
                                .label("Resume")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let p = resume.clone();
                                    this.store.update(cx, |st, cx| st.resume(&p, cx));
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("replay-{}", s.id)))
                                .ghost()
                                .label("Replay")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(HistoryEvent::Replay(replay.clone()))
                                })),
                        ),
                )
        });
        v_flex()
            .mx(px(26.))
            .mb(px(20.))
            .rounded(px(10.))
            .border_1()
            .border_color(t.line)
            .child(head)
            .children(rows)
            .into_any_element()
    }
}

impl Render for HistoryView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let title = if self.sessions_only {
            "Sessions"
        } else {
            "Projects"
        };
        let header = h_flex()
            .px(px(26.))
            .pt(px(20.))
            .pb(px(12.))
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().flex_1())
            .child(
                Button::new("refresh-history")
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .label("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                Button::new("open-folder")
                    .primary()
                    .icon(IconName::FolderOpen)
                    .label("Open folder")
                    .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx))),
            );
        let mut body = v_flex().gap(px(16.)).pb(px(20.)).child(header);
        if !self.sessions_only {
            body = body.child(self.project_cards(cx)).child(
                h_flex().px(px(26.)).child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Recent sessions"),
                ),
            );
        }
        body = body.child(self.sessions_table(cx));
        div()
            .id("history-scroll")
            .size_full()
            .bg(t.canvas)
            .overflow_y_scroll()
            .child(body)
    }
}

/// A saved session shown read-only.
pub struct ReplayView {
    store: Entity<Store>,
    pub path: String,
    title: String,
    timeline: Timeline,
    error: Option<String>,
}

impl ReplayView {
    pub fn new(store: Entity<Store>, path: String) -> Self {
        let mut timeline = Timeline::default();
        let (title, error) = match pigeon_core::session::load_messages(std::path::Path::new(&path))
        {
            Ok((msgs, _)) => {
                timeline.load_history(&msgs);
                let title = timeline
                    .items
                    .iter()
                    .find_map(|i| {
                        if let Item::User(t) = i {
                            Some(t.lines().next().unwrap_or("").to_string())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| "Session".into());
                (title, None)
            }
            Err(e) => ("Session".into(), Some(format!("{e:#}"))),
        };
        Self {
            store,
            path,
            title,
            timeline,
            error,
        }
    }
}

impl Render for ReplayView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let path = self.path.clone();
        let header = h_flex()
            .px(px(18.))
            .pt(px(14.))
            .pb(px(10.))
            .gap(px(10.))
            .child(ui::tag("read-only"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title.clone()),
            )
            .child(
                Button::new("resume-replay")
                    .primary()
                    .label("Resume as agent")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let p = path.clone();
                        this.store.update(cx, |s, cx| s.resume(&p, cx));
                    })),
            );
        let mut tl = v_flex().gap(px(10.)).px(px(22.)).py(px(8.));
        if let Some(e) = &self.error {
            tl = tl.child(div().text_color(t.red).child(e.clone()));
        }
        for (i, item) in self.timeline.items.iter().enumerate() {
            tl = tl.child(match item {
                Item::Images(paths) => div()
                    .text_size(px(12.))
                    .text_color(t.dim)
                    .child(
                        paths
                            .iter()
                            .map(|p| format!("[image {}]", p.display()))
                            .collect::<Vec<_>>()
                            .join("  "),
                    )
                    .into_any_element(),
                Item::User(text) => div()
                    .max_w(px(640.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(t.s3)
                    .border_1()
                    .border_color(t.line)
                    .child(text.clone())
                    .into_any_element(),
                Item::Assistant(text) => div()
                    .max_w(px(680.))
                    .child(
                        TextView::markdown(SharedString::from(format!("replay-{i}")), text.clone())
                            .selectable(true),
                    )
                    .into_any_element(),
                Item::Tool(e) => {
                    let st = match e.state {
                        ToolState::Done => Status::Done,
                        ToolState::Running => Status::Running,
                        _ => Status::Stopped,
                    };
                    h_flex()
                        .gap(px(10.))
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(t.line)
                        .bg(t.s1)
                        .child(ui::dot(st))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .child(e.name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .text_color(t.muted)
                                .child(e.summary.clone()),
                        )
                        .into_any_element()
                }
                Item::Notice { error, text } => div()
                    .text_size(px(12.5))
                    .text_color(if *error { t.red } else { t.muted })
                    .child(text.clone())
                    .into_any_element(),
            });
        }
        v_flex().size_full().bg(t.canvas).child(header).child(
            div()
                .id("replay-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(tl),
        )
    }
}
