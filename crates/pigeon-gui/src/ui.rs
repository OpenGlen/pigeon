//! Small building blocks shared by every screen. Screens use these instead of
//! gpui-component directly, so a GPUI upgrade touches this file, not every view.
// Some helpers are used only by the screens added in G2 and later.
#![allow(dead_code)]

use crate::theme::px;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, Div, FontWeight, Hsla, IntoElement, ParentElement, SharedString, Styled, div,
};

use crate::theme::{MONO_FONT, Tokens, tokens};

/// Agent status, as shown by its color everywhere in the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Waiting,
    Done,
    Stopped,
    Idle,
}

impl Status {
    pub fn color(&self, t: &Tokens) -> Hsla {
        match self {
            Status::Running => t.blue,
            Status::Waiting => t.yellow,
            Status::Done => t.green,
            Status::Stopped => t.red,
            Status::Idle => t.dim,
        }
    }
}

pub fn dot(status: Status) -> Div {
    let t = tokens();
    div()
        .size(px(8.))
        .rounded_full()
        .bg(status.color(&t))
        .flex_none()
}

/// A keyboard shortcut chip, e.g. `Ctrl K`.
pub fn kbd(keys: impl Into<SharedString>) -> Div {
    let t = tokens();
    div()
        .font_family(MONO_FONT)
        .text_size(px(11.))
        .text_color(t.muted)
        .px(px(5.))
        .rounded(px(5.))
        .border_1()
        .border_color(t.line2)
        .bg(t.s2)
        .child(keys.into())
}

/// A small pill label.
pub fn tag(text: impl Into<SharedString>) -> Div {
    let t = tokens();
    div()
        .text_size(px(11.))
        .text_color(t.muted)
        .px(px(7.))
        .rounded_full()
        .border_1()
        .border_color(t.line2)
        .child(text.into())
}

/// Uppercase section label in sidebars and rails.
pub fn section(text: impl Into<SharedString>) -> Div {
    let t = tokens();
    div()
        .text_size(px(11.))
        .text_color(t.dim)
        .px(px(10.))
        .pt(px(12.))
        .pb(px(4.))
        .child(text.into().to_uppercase())
}

/// The Pigeon mark (a pigeon in flight) on its dark tile, as in the app icon.
pub fn mark(size: f32) -> Div {
    use std::sync::{Arc, OnceLock};
    static LOGO: OnceLock<Arc<gpui_kit::Image>> = OnceLock::new();
    let logo = LOGO
        .get_or_init(|| {
            Arc::new(gpui_kit::Image::from_bytes(
                gpui_kit::ImageFormat::Svg,
                include_bytes!("../assets/logo-mark.svg").to_vec(),
            ))
        })
        .clone();
    div()
        .size(px(size))
        .flex_none()
        .rounded(px(size * 0.26))
        .bg(gpui_kit::rgb(0x1c1a28))
        .border_1()
        .border_color(gpui_kit::rgb(0x332f48))
        .flex()
        .items_center()
        .justify_center()
        .child(gpui_kit::img(logo).size(px(size * 0.7)))
}

/// A sidebar navigation row.
pub fn nav_row(
    icon: &'static str,
    label: impl Into<SharedString>,
    selected: bool,
    trailing: Option<AnyElement>,
) -> Div {
    let t = tokens();
    let mut row = h_flex()
        .gap(px(10.))
        .px(px(10.))
        .py(px(6.))
        .rounded(px(7.))
        .text_color(if selected { t.text } else { t.muted })
        .child(div().w(px(16.)).text_color(t.dim).child(icon))
        .child(label.into());
    if selected {
        row = row.bg(t.s4);
    }
    if let Some(tr) = trailing {
        row = row.child(div().ml_auto().child(tr));
    }
    row
}

/// Count shown at the end of a nav row.
pub fn count(n: usize) -> AnyElement {
    let t = tokens();
    div()
        .text_size(px(11.5))
        .text_color(t.dim)
        .child(n.to_string())
        .into_any_element()
}

/// Empty-state block: a title, an explanation and an optional action.
pub fn empty_state(title: &'static str, body: &'static str, action: Option<AnyElement>) -> Div {
    let t = tokens();
    let mut v = v_flex()
        .items_center()
        .gap(px(8.))
        .max_w(px(420.))
        .child(
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child(title),
        )
        .child(div().text_color(t.muted).text_center().child(body));
    if let Some(a) = action {
        v = v.child(div().mt(px(8.)).child(a));
    }
    v
}

/// Uppercase label used inside rows (no padding of its own).
pub fn section_inline(text: impl Into<SharedString>) -> Div {
    let t = tokens();
    div()
        .text_size(px(11.))
        .text_color(t.dim)
        .child(text.into().to_uppercase())
}

/// Monospace text in a dark box (commands, paths).
pub fn code_block(text: &str) -> Div {
    let t = tokens();
    div()
        .font_family(MONO_FONT)
        .text_size(px(11.5))
        .bg(t.s1)
        .border_1()
        .border_color(t.line)
        .rounded(px(7.))
        .p(px(8.))
        .text_color(t.text)
        .overflow_hidden()
        .child(text.to_string())
}
