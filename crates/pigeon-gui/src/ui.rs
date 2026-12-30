//! Small building blocks shared by every screen. Screens use these instead of
//! gpui-component directly, so a GPUI upgrade touches this file, not every view.
// Some helpers are used only by the screens added in G2 and later.
#![allow(dead_code)]

use crate::theme::px;
use gpui_kit::component::{TitleBar, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Div, ElementId, FontWeight, Hsla, InteractiveElement, MouseButton, ParentElement,
    SharedString, Stateful, Styled, div,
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
        .child(bird(size * 0.7))
}

fn bird(size: f32) -> gpui_kit::Img {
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
    gpui_kit::img(logo).size(px(size)).flex_none()
}

/// The top row at the window's right edge. The app has no title bar: this row
/// moves the window and holds its buttons.
pub fn top_bar(bg: Hsla, left: f32) -> TitleBar {
    TitleBar::new()
        .h(px(56.))
        .pl(px(left))
        .pr(px(14.))
        .border_b_0()
        .bg(bg)
}

/// Dragging this moves the window, as the top row does.
pub fn drag_area(d: Stateful<Div>) -> Stateful<Div> {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    static PRESSED: AtomicBool = AtomicBool::new(false);
    d.window_control_area(gpui_kit::WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            // A button in it took the press.
            PRESSED.store(!window.default_prevented(), Relaxed);
        })
        .on_mouse_up(MouseButton::Left, |_, _, _| PRESSED.store(false, Relaxed))
        .on_mouse_move(|ev, window, _| {
            if PRESSED.swap(false, Relaxed) && ev.pressed_button == Some(MouseButton::Left) {
                window.start_window_move();
            }
        })
}

/// A floating menu; place it with `top`/`left` and close it on a click outside.
pub fn menu(id: &'static str) -> Stateful<Div> {
    let t = tokens();
    v_flex()
        .id(id)
        .absolute()
        .p(px(6.))
        .gap(px(1.))
        .rounded(px(12.))
        .bg(t.s2)
        .border_1()
        .border_color(t.line2)
        .shadow_lg()
        .occlude()
}

pub fn menu_row(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let t = tokens();
    h_flex()
        .id(id)
        .px(px(10.))
        .py(px(7.))
        .rounded(px(8.))
        .cursor_pointer()
        .hover(|s| s.bg(t.s4))
        .child(label.into())
}

/// The pigeon without its tile (light themes keep the tile: the bird is white).
pub fn logo(size: f32) -> Div {
    if tokens().dark {
        div().flex_none().child(bird(size))
    } else {
        mark(size)
    }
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
