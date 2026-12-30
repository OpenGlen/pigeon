//! An agent's question (`ask_user`): option buttons, your own answer, or dismiss.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, div,
};
use pigeon_core::QuestionReply;
use pigeon_protocol::QuestionInfo;

use crate::state::Store;
use crate::theme::{px, tokens};

pub struct QuestionCard {
    store: Entity<Store>,
    pub info: QuestionInfo,
    picked: Vec<bool>,
    input: Entity<InputState>,
    /// Show which agent asked (in the inbox).
    pub show_agent: bool,
}

impl QuestionCard {
    pub fn new(
        store: Entity<Store>,
        info: QuestionInfo,
        show_agent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Or type your own answer and press Enter")
        });
        cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let text = input.read(cx).value().trim().to_string();
                if !text.is_empty() {
                    this.send(QuestionReply::Other { text }, cx);
                }
            }
        })
        .detach();
        let n = info.question.options.len();
        Self {
            store,
            info,
            picked: vec![false; n],
            input,
            show_agent,
        }
    }

    fn send(&mut self, reply: QuestionReply, cx: &mut Context<Self>) {
        let id = self.info.id.clone();
        self.store
            .update(cx, |s, cx| s.answer_question(&id, reply, cx));
    }
}

impl Render for QuestionCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let q = self.info.question.clone();
        let mut opts = v_flex().gap(px(6.));
        for (i, o) in q.options.iter().enumerate() {
            let label = o.label.clone();
            let on = self.picked[i];
            let text = if q.multi_select {
                format!("{} {}", if on { "☑" } else { "☐" }, o.label)
            } else {
                o.label.clone()
            };
            let mut b =
                Button::new(SharedString::from(format!("q-{}-{i}", self.info.id))).label(text);
            if q.multi_select && on {
                b = b.primary();
            }
            let multi = q.multi_select;
            let b = b.on_click(cx.listener(move |this, _, _, cx| {
                if multi {
                    this.picked[i] = !this.picked[i];
                    cx.notify();
                } else {
                    this.send(
                        QuestionReply::Chosen {
                            labels: vec![label.clone()],
                        },
                        cx,
                    );
                }
            }));
            let mut row = h_flex().gap(px(10.)).child(b);
            if !o.description.is_empty() {
                row = row.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.muted)
                        .child(o.description.clone()),
                );
            }
            opts = opts.child(row);
        }
        let mut actions = h_flex().gap(px(6.));
        if q.multi_select {
            let labels: Vec<String> = q
                .options
                .iter()
                .zip(&self.picked)
                .filter(|(_, p)| **p)
                .map(|(o, _)| o.label.clone())
                .collect();
            actions = actions.child(
                Button::new(SharedString::from(format!("q-send-{}", self.info.id)))
                    .primary()
                    .label("Send")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !labels.is_empty() {
                            this.send(
                                QuestionReply::Chosen {
                                    labels: labels.clone(),
                                },
                                cx,
                            );
                        }
                    })),
            );
        }
        actions = actions.child(
            Button::new(SharedString::from(format!("q-dismiss-{}", self.info.id)))
                .ghost()
                .label("Dismiss")
                .on_click(cx.listener(|this, _, _, cx| this.send(QuestionReply::Dismissed, cx))),
        );
        let mut card = v_flex()
            .gap(px(10.))
            .p(px(18.))
            .rounded(px(16.))
            .border_1()
            .border_color(t.line2)
            .bg(t.s2);
        if self.show_agent {
            card = card.child(div().text_size(px(12.)).text_color(t.dim).child(format!(
                "{} · {}",
                self.info.agent_title,
                crate::views::board::project_name(&self.info.project)
            )));
        }
        card.child(
            div()
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(q.question.clone()),
        )
        .child(opts)
        .child(Input::new(&self.input).aria_label("Your own answer"))
        .child(actions)
    }
}
