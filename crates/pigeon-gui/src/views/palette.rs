//! Ctrl K command palette and Ctrl M model picker: one filterable list overlay.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, actions, div,
};

use crate::theme::{MONO_FONT, px, tokens};
use crate::ui;

actions!(palette, [PaletteUp, PaletteDown, PaletteClose]);

pub fn bind_keys(cx: &mut gpui_kit::App) {
    use gpui_kit::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("up", PaletteUp, Some("Palette")),
        KeyBinding::new("down", PaletteDown, Some("Palette")),
        KeyBinding::new("escape", PaletteClose, Some("Palette")),
        // The text field binds these too; ours are registered later and win.
        KeyBinding::new("up", PaletteUp, Some("Palette > Input")),
        KeyBinding::new("down", PaletteDown, Some("Palette > Input")),
        KeyBinding::new("escape", PaletteClose, Some("Palette > Input")),
    ]);
}

/// What picking an item does; the shell carries it out.
#[derive(Clone, Debug)]
pub enum Action {
    Go(crate::views::shell::Route),
    /// A new session in the current project.
    NewAgent,
    /// Pick a folder and start a session there.
    OpenFolder,
    StopAgent,
    OpenAgent(String),
    Replay(String),
    Resume(String),
    /// Change the open agent's model, or the default when `agent` is None.
    SetModel {
        agent: Option<String>,
        model: String,
    },
    Settings(crate::views::settings::Section),
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Theme(String),
    /// Move the command the open session waits for to the background.
    MoveToBackground,
    /// Choose one of the project's skills.
    PickSkill,
    /// Start the message with `/name `.
    Skill(String),
}

#[derive(Clone)]
pub struct Item {
    pub group: String,
    pub icon: IconName,
    pub label: String,
    pub hint: String,
    /// What's in use now.
    pub current: bool,
    pub action: Action,
}

pub enum PaletteEvent {
    Pick(Action),
    Dismiss,
}

pub struct PaletteView {
    input: Entity<InputState>,
    focus: FocusHandle,
    title: String,
    items: Vec<Item>,
    selected: usize,
    /// Choosing a model: rows show the id, and a typed one can be used.
    models: bool,
    scroll: ScrollHandle,
    /// The row last scrolled to.
    scrolled: Option<usize>,
}

impl EventEmitter<PaletteEvent> for PaletteView {}

impl Focusable for PaletteView {
    fn focus_handle(&self, _: &gpui_kit::App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Every word of the query must appear in the label or hint (case-insensitive).
pub fn matches(item: &Item, query: &str) -> bool {
    let id = match &item.action {
        Action::SetModel { model, .. } => model.as_str(),
        _ => "",
    };
    let hay = format!("{} {} {} {id}", item.label, item.hint, item.group).to_lowercase();
    query
        .split_whitespace()
        .all(|w| hay.contains(&w.to_lowercase()))
}

impl PaletteView {
    pub fn new(
        title: &str,
        placeholder: &str,
        items: Vec<Item>,
        models: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let ph = placeholder.to_string();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } => this.pick(cx),
            InputEvent::Change => {
                this.selected = 0;
                this.scrolled = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        input.update(cx, |s, cx| s.focus(window, cx));
        let current = items.iter().position(|i| i.current);
        Self {
            input,
            focus: cx.focus_handle(),
            title: title.to_string(),
            items,
            selected: current.unwrap_or(0),
            models,
            scroll: ScrollHandle::new(),
            scrolled: None,
        }
    }

    fn visible(&self, cx: &gpui_kit::App) -> Vec<Item> {
        let q = self.input.read(cx).value().to_string();
        self.items
            .iter()
            .filter(|i| matches(i, &q))
            .take(if self.models { usize::MAX } else { 60 })
            .cloned()
            .collect()
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        let v = self.visible(cx);
        if let Some(i) = v.get(self.selected.min(v.len().saturating_sub(1))) {
            cx.emit(PaletteEvent::Pick(i.action.clone()));
        } else if self.models {
            // Model picker: accept a typed `provider:model` that isn't listed.
            let typed = self.input.read(cx).value().trim().to_string();
            if typed.contains(':')
                && let Some(Item {
                    action: Action::SetModel { agent, .. },
                    ..
                }) = self.items.first()
            {
                cx.emit(PaletteEvent::Pick(Action::SetModel {
                    agent: agent.clone(),
                    model: typed,
                }));
            }
        }
    }

    fn step(&mut self, d: i32, cx: &mut Context<Self>) {
        let n = self.visible(cx).len() as i32;
        if n > 0 {
            self.selected = (self.selected as i32 + d).rem_euclid(n) as usize;
            cx.notify();
        }
    }
}

impl Render for PaletteView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let items = self.visible(cx);
        let sel = self.selected.min(items.len().saturating_sub(1));
        let mut list = v_flex()
            .id("palette-list")
            .flex_1()
            .min_h_0()
            .py(px(6.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        let mut last_group = String::new();
        // Where the selected row is in the scrolled list (headings count too).
        let (mut children, mut sel_child) = (0, 0);
        for (i, it) in items.iter().enumerate() {
            if it.group != last_group {
                last_group = it.group.clone();
                children += 1;
                list = list.child(
                    div()
                        .px(px(14.))
                        .pt(px(8.))
                        .pb(px(4.))
                        .child(ui::section_inline(it.group.clone())),
                );
            }
            let on = i == sel;
            if on {
                sel_child = children;
            }
            children += 1;
            let current = self.models && it.current;
            let action = it.action.clone();
            let mut row = h_flex()
                .id(SharedString::from(format!("pal-{i}")))
                .mx(px(6.))
                .px(px(10.))
                .py(px(7.))
                .gap(px(10.))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(t.s4))
                .on_click(
                    cx.listener(move |_, _, _, cx| cx.emit(PaletteEvent::Pick(action.clone()))),
                )
                .child(Icon::new(it.icon.clone()).size(px(14.)).text_color(t.dim))
                .child(
                    div()
                        .min_w_0()
                        .when(!self.models, |d| d.flex_1())
                        .when(self.models, |d| d.flex_none().max_w(px(330.)))
                        .truncate()
                        .child(it.label.clone()),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(t.dim)
                        .truncate()
                        .when(self.models, |d| d.flex_1().font_family(MONO_FONT))
                        .child(it.hint.clone()),
                )
                .children(current.then(|| {
                    h_flex()
                        .flex_none()
                        .gap(px(5.))
                        .text_size(px(11.5))
                        .text_color(t.muted)
                        .child(Icon::new(IconName::Check).size(px(13.)))
                        .child("In use")
                }));
            if on {
                row = row.bg(t.s4);
            }
            list = list.child(row);
        }
        if self.scrolled != Some(sel) {
            self.scrolled = Some(sel);
            self.scroll.scroll_to_item(sel_child);
        }
        if items.is_empty() {
            list = list.child(div().px(px(16.)).py(px(12.)).text_color(t.dim).child(
                if self.models {
                    "No match. To use a model that isn't listed, type provider:model and press Enter."
                } else {
                    "No match."
                },
            ));
        }
        // Full-window scrim; clicking outside the panel closes it.
        div()
            .id("palette-scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(t.canvas.opacity(0.55))
            .flex()
            .justify_center()
            .pt(px(90.))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(PaletteEvent::Dismiss)))
            .child(
                v_flex()
                    .id("palette")
                    .key_context("Palette")
                    .track_focus(&self.focus)
                    .on_action(cx.listener(|this, _: &PaletteUp, _, cx| this.step(-1, cx)))
                    .on_action(cx.listener(|this, _: &PaletteDown, _, cx| this.step(1, cx)))
                    .on_action(
                        cx.listener(|_, _: &PaletteClose, _, cx| cx.emit(PaletteEvent::Dismiss)),
                    )
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .w(px(600.))
                    .max_h(px(480.))
                    .rounded(px(12.))
                    .bg(t.s2)
                    .border_1()
                    .border_color(t.line2)
                    .shadow_lg()
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .px(px(12.))
                            .py(px(10.))
                            .gap(px(8.))
                            .border_b_1()
                            .border_color(t.line)
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.muted)
                                    .child(self.title.clone()),
                            )
                            .child(
                                div().flex_1().child(
                                    Input::new(&self.input)
                                        .appearance(false)
                                        .aria_label(self.title.clone()),
                                ),
                            ),
                    )
                    .child(list)
                    .child(
                        h_flex()
                            .px(px(14.))
                            .py(px(7.))
                            .gap(px(14.))
                            .border_t_1()
                            .border_color(t.line)
                            .text_size(px(11.5))
                            .text_color(t.dim)
                            .child("↑ ↓ move")
                            .child("Enter choose")
                            .child("Esc close"),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_must_match() {
        let it = Item {
            group: "Agents".into(),
            icon: IconName::Bot,
            label: "Fix the login bug".into(),
            hint: "pigeon".into(),
            current: false,
            action: Action::NewAgent,
        };
        assert!(matches(&it, ""));
        assert!(matches(&it, "login PIG"));
        assert!(matches(&it, "agents fix"));
        assert!(!matches(&it, "login logout"));
    }
}
