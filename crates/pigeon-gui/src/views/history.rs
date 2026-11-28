//! Projects and sessions: where past work lives, and a way back into it.

use crate::theme::px;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div,
};

use crate::state::Store;
use crate::state::timeline::{Item, Timeline, ToolState};
use crate::theme::{MONO_FONT, tokens};
use crate::ui::{self, Status};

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
                    .label("Continue this session")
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
                                .child(crate::views::board::tool_label(&e.name)),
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
