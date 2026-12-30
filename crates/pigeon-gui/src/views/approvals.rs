//! Approvals inbox: every request no rule covers, from every agent.

use crate::theme::px;
use gpui_kit::AppContext;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div,
};
use pigeon_core::Preview;
use pigeon_protocol::Answer;

use crate::state::Store;
use crate::theme::{MONO_FONT, tokens};
use crate::ui::{self, Status};
use crate::views::board::{project_name, verb};

pub struct ApprovalsView {
    store: Entity<Store>,
    selected: Option<String>,
    cards: std::collections::HashMap<String, Entity<crate::views::question::QuestionCard>>,
}

impl ApprovalsView {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            selected: None,
            cards: Default::default(),
        }
    }

    pub fn answer_selected(&mut self, answer: Answer, cx: &mut Context<Self>) {
        let list = self.store.read(cx).approvals.clone();
        let id = self
            .selected
            .clone()
            .filter(|s| list.iter().any(|a| &a.id == s))
            .or_else(|| list.first().map(|a| a.id.clone()));
        if let Some(id) = id {
            self.store
                .update(cx, |s, cx| s.answer(&id, answer, None, cx));
            self.selected = None;
        }
    }

    pub fn move_selection(&mut self, delta: i32, cx: &mut Context<Self>) {
        let list = self.store.read(cx).approvals.clone();
        if list.is_empty() {
            return;
        }
        let cur = self
            .selected
            .as_ref()
            .and_then(|s| list.iter().position(|a| &a.id == s))
            .unwrap_or(0) as i32;
        let next = (cur + delta).clamp(0, list.len() as i32 - 1) as usize;
        self.selected = Some(list[next].id.clone());
        cx.notify();
    }
}

impl Render for ApprovalsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let list = self.store.read(cx).approvals.clone();
        let questions = self.store.read(cx).questions.clone();
        self.cards
            .retain(|id, _| questions.iter().any(|q| &q.id == id));
        for q in &questions {
            if !self.cards.contains_key(&q.id) {
                let store = self.store.clone();
                let info = q.clone();
                let card = cx.new(|cx| {
                    crate::views::question::QuestionCard::new(store, info, true, window, cx)
                });
                self.cards.insert(q.id.clone(), card);
            }
        }
        let question_sel = self
            .selected
            .clone()
            .filter(|s| questions.iter().any(|q| &q.id == s))
            .or_else(|| {
                if list.is_empty() {
                    questions.first().map(|q| q.id.clone())
                } else {
                    None
                }
            });
        let sel = self
            .selected
            .clone()
            .filter(|s| list.iter().any(|a| &a.id == s))
            .or_else(|| list.first().map(|a| a.id.clone()));
        let mut left = v_flex()
            .w(px(400.))
            .h_full()
            .flex_none()
            .bg(t.s1)
            .border_r_1()
            .border_color(t.line)
            .child(
                h_flex()
                    .px(px(18.))
                    .pt(px(14.))
                    .pb(px(10.))
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Approvals"),
                    )
                    .child(ui::tag(format!("Waiting {}", list.len() + questions.len()))),
            );
        for q in &questions {
            let on = question_sel.as_deref() == Some(q.id.as_str());
            let id = q.id.clone();
            left = left.child(
                h_flex()
                    .id(SharedString::from(format!("q-row-{}", q.id)))
                    .gap(px(12.))
                    .px(px(18.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(t.line)
                    .bg(if on { t.s3 } else { t.s1 })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(id.clone());
                        cx.notify();
                    }))
                    .child(div().size(px(8.)).rounded_full().bg(t.blue))
                    .child(
                        v_flex()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(q.question.question.clone()),
                            )
                            .child(div().text_size(px(12.)).text_color(t.dim).child(format!(
                                "Question · {} · {}",
                                q.agent_title,
                                project_name(&q.project)
                            ))),
                    ),
            );
        }
        if list.is_empty() && questions.is_empty() {
            left = left.child(div().px(px(18.)).text_color(t.dim).text_size(px(12.5)).child("Nothing waiting. When a session wants to do something no rule covers, it shows up here."));
        }
        for a in &list {
            let on = sel.as_deref() == Some(a.id.as_str());
            let id = a.id.clone();
            left = left.child(
                h_flex()
                    .id(SharedString::from(format!("appr-{}", a.id)))
                    .gap(px(12.))
                    .px(px(18.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(t.line)
                    .bg(if on { t.s3 } else { t.s1 })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(id.clone());
                        cx.notify();
                    }))
                    .child(ui::dot(Status::Waiting))
                    .child(
                        v_flex()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(format!(
                                        "{} {}",
                                        verb(&a.request.tool),
                                        a.request.summary
                                    )),
                            )
                            .child(div().text_size(px(12.)).text_color(t.dim).child(format!(
                                "{} · {}",
                                a.agent_title,
                                project_name(&a.project)
                            ))),
                    ),
            );
        }
        let mut right = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(t.canvas)
            .p(px(22.))
            .gap(px(14.));
        if let Some(card) = question_sel.as_ref().and_then(|id| self.cards.get(id)) {
            right = right.child(card.clone());
            return h_flex().size_full().min_h_0().child(left).child(right);
        }
        match list.iter().find(|a| Some(&a.id) == sel.as_ref()) {
            None => {
                right = right.child(div().flex_1().flex().items_center().justify_center().child(
                    ui::empty_state(
                        "Nothing to approve",
                        "Requests from every session collect here.",
                        None,
                    ),
                ))
            }
            Some(a) => {
                let r = &a.request;
                let preview = match &r.preview {
                    Some(Preview::Diff { unified, .. }) => {
                        ui::code_block(&unified.lines().take(40).collect::<Vec<_>>().join("\n"))
                    }
                    Some(Preview::Command { command, cwd }) => {
                        ui::code_block(&format!("$ {command}\n  in {cwd}"))
                    }
                    Some(Preview::Text { text }) => ui::code_block(text),
                    _ => ui::code_block(&r.summary),
                };
                let id1 = a.id.clone();
                let id2 = a.id.clone();
                let id3 = a.id.clone();
                let id4 = a.id.clone();
                right = right
                    .child(
                        h_flex().gap(px(10.)).child(ui::dot(Status::Waiting)).child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(verb(&r.tool).to_string()),
                        ),
                    )
                    .child(preview)
                    .child(
                        v_flex()
                            .gap(px(6.))
                            .text_size(px(12.5))
                            .child(
                                h_flex()
                                    .gap(px(14.))
                                    .child(div().w(px(110.)).text_color(t.muted).child("Session"))
                                    .child(a.agent_title.clone()),
                            )
                            .child(
                                h_flex()
                                    .gap(px(14.))
                                    .child(div().w(px(110.)).text_color(t.muted).child("Project"))
                                    .child(div().font_family(MONO_FONT).child(a.project.clone())),
                            )
                            .child(
                                h_flex()
                                    .gap(px(14.))
                                    .child(
                                        div().w(px(110.)).text_color(t.muted).child("Rule checked"),
                                    )
                                    .child(format!("{}:{}", r.tool, r.subject)),
                            )
                            .children(r.reason.as_ref().map(|why| {
                                h_flex()
                                    .gap(px(14.))
                                    .child(div().w(px(110.)).text_color(t.muted).child("Auto mode"))
                                    .child(div().flex_1().text_color(t.yellow).child(why.clone()))
                            }))
                            .child(if r.outside_project {
                                h_flex()
                                    .gap(px(14.))
                                    .child(div().w(px(110.)).text_color(t.muted).child("Note"))
                                    .child(
                                        div()
                                            .text_color(t.yellow)
                                            .child("Outside the project folder"),
                                    )
                            } else {
                                h_flex()
                            }),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .flex_wrap()
                            .child(
                                Button::new("a-once")
                                    .primary()
                                    .label("Allow once")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let id = id1.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.answer(&id, Answer::AllowOnce, None, cx)
                                        });
                                    })),
                            )
                            .child(
                                Button::new("a-proj")
                                    .label("Always allow in this project")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let id = id2.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.answer(&id, Answer::AllowProject, None, cx)
                                        });
                                    })),
                            )
                            .child(
                                Button::new("a-glob")
                                    .label("Always allow everywhere")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let id = id3.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.answer(&id, Answer::AllowGlobal, None, cx)
                                        });
                                    })),
                            )
                            .child(Button::new("a-deny").danger().label("Deny").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    let id = id4.clone();
                                    this.store
                                        .update(cx, |s, cx| s.answer(&id, Answer::Deny, None, cx));
                                }),
                            )),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.dim)
                            .child("J / K move · A allow · D deny"),
                    );
            }
        }
        h_flex().size_full().min_h_0().child(left).child(right)
    }
}
