//! Approvals inbox: every request no rule covers, from every agent.

use crate::theme::px;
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
}

impl ApprovalsView {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            selected: None,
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let list = self.store.read(cx).approvals.clone();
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
                    .child(ui::tag(format!("Waiting {}", list.len()))),
            );
        if list.is_empty() {
            left = left.child(div().px(px(18.)).text_color(t.dim).text_size(px(12.5)).child("Nothing waiting. When an agent wants to do something no rule covers, it shows up here."));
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
        match list.iter().find(|a| Some(&a.id) == sel.as_ref()) {
            None => {
                right = right.child(div().flex_1().flex().items_center().justify_center().child(
                    ui::empty_state(
                        "Nothing to approve",
                        "Requests from every agent collect here.",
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
                                    .child(div().w(px(110.)).text_color(t.muted).child("Agent"))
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
