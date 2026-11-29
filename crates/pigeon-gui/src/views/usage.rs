//! Usage: tokens per day, and by project and model (from the usage log).

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, Window, div,
};
use pigeon_config::usage::Row;
use pigeon_core::budget::human;

use crate::state::Store;
use crate::theme::{MONO_FONT, px, tokens};

pub struct UsageView {
    store: Entity<Store>,
    days: u32,
}

impl UsageView {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self { store, days: 14 }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let days = self.days;
        self.store.update(cx, |s, cx| {
            s.refresh_usage(days, cx);
            s.refresh_summary(cx);
        });
    }

    fn table(&self, title: &str, rows: &[Row], cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let _ = cx;
        let max = rows.iter().map(|r| r.tokens).max().unwrap_or(1).max(1);
        let mut col = v_flex().gap(px(6.)).child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_string()),
        );
        if rows.is_empty() {
            return col
                .child(
                    div()
                        .text_color(t.dim)
                        .text_size(px(12.5))
                        .child("Nothing yet."),
                )
                .into_any_element();
        }
        for r in rows.iter().take(12) {
            let input = r.usage.input + r.usage.cache_read + r.usage.cache_write;
            let cached = (r.usage.cache_read * 100).checked_div(input).unwrap_or(0);
            let name: String = std::path::Path::new(&r.key)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&r.key)
                .chars()
                .take(40)
                .collect();
            col = col.child(
                h_flex()
                    .gap(px(10.))
                    .items_center()
                    .child(
                        div()
                            .w(px(220.))
                            .flex_none()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.5))
                            .child(name),
                    )
                    .child(
                        div()
                            .w(px(70.))
                            .flex_none()
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .child(human(r.tokens)),
                    )
                    .child(
                        div()
                            .w(px(((r.tokens as f32 / max as f32) * 320.0).max(2.0)))
                            .h(px(10.))
                            .rounded(px(3.))
                            .bg(t.blue),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.dim)
                            .child(format!("{} calls · {cached}% cached", r.calls)),
                    ),
            );
        }
        col.into_any_element()
    }
}

impl Render for UsageView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let s = self.store.read(cx);
        let sum = s.summary.clone();
        let tile = |label: &str, value: String, note: Option<String>| {
            v_flex()
                .gap(px(6.))
                .p(px(14.))
                .rounded(px(12.))
                .bg(t.s2)
                .border_1()
                .border_color(t.line)
                .child(div().text_color(t.muted).child(label.to_string()))
                .child(
                    div()
                        .text_size(px(24.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .font_family(MONO_FONT)
                        .child(value),
                )
                .children(note.map(|n| div().text_size(px(11.5)).text_color(t.dim).child(n)))
        };
        let today = h_flex()
            .gap(px(12.))
            .child(div().flex_1().child(tile(
                "Model calls today",
                sum.model_calls_today.to_string(),
                None,
            )))
            .child(div().flex_1().child(tile(
                "Tool calls today",
                sum.tool_calls_today.to_string(),
                None,
            )))
            .child(
                div()
                    .flex_1()
                    .child(tile("Tokens today", human(sum.tokens_today), None)),
            )
            .child(div().flex_1().child(tile(
                "Denied calls today",
                sum.denied_today.to_string(),
                None,
            )));
        let (by_day, by_project, by_model) = (
            s.usage_by_day.clone(),
            s.usage_by_project.clone(),
            s.usage_by_model
                .iter()
                .map(|r| Row {
                    key: match r.key.split_once(':') {
                        Some((p, _)) => {
                            format!("{} · {p}", crate::views::choices::model_name(&r.key))
                        }
                        None => r.key.clone(),
                    },
                    ..r.clone()
                })
                .collect::<Vec<_>>(),
        );
        let total: u64 = by_day.iter().map(|r| r.tokens).sum();
        let (cache_read, input): (u64, u64) = by_day.iter().fold((0, 0), |(c, i), r| {
            (
                c + r.usage.cache_read,
                i + r.usage.input + r.usage.cache_read + r.usage.cache_write,
            )
        });
        let cached = (cache_read * 100).checked_div(input).unwrap_or(0);
        let mut ranges = h_flex().gap(px(6.));
        for d in [1u32, 7, 14, 30] {
            let on = d == self.days;
            let b = Button::new(gpui_kit::SharedString::from(format!("usage-days-{d}")))
                .label(if d == 1 {
                    "Today".to_string()
                } else {
                    format!("{d} days")
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.days = d;
                    this.refresh(cx);
                }));
            ranges = ranges.child(if on { b.primary() } else { b.ghost() });
        }
        div()
            .id("usage-scroll")
            .size_full()
            .bg(t.canvas)
            .overflow_y_scroll()
            .child(
                v_flex()
                    .max_w(px(900.))
                    .gap(px(20.))
                    .px(px(26.))
                    .py(px(20.))
                    .child(
                        h_flex()
                            .gap(px(10.))
                            .items_center()
                            .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child("Usage"))
                            .child(div().flex_1())
                            .child(ranges),
                    )
                    .child(today)
                    .child(div().text_size(px(13.)).text_color(t.muted).child(format!(
                        "{} tokens · {cached}% of input read from the prompt cache. Cache reads count a tenth towards budgets ([budget] in config).",
                        human(total)
                    )))
                    .child(self.table("By day", &by_day, cx))
                    .child(self.table("By project", &by_project, cx))
                    .child(self.table("By model", &by_model, cx)),
            )
    }
}
