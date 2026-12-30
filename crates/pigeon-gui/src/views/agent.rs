//! One session: the chat, the message box (a permission prompt or question
//! takes its place), and a side panel with the changes, output and files.

use crate::theme::px;
use gpui_kit::StyledImage;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FocusHandle, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Window, actions, div,
};
use pigeon_core::Preview;
use pigeon_protocol::{AgentStatus, Answer, ApprovalInfo};

use crate::state::Store;
use crate::state::timeline::{Item, ToolEntry, ToolState};
use crate::theme::{MONO_FONT, tokens};
use crate::ui::{self, Status};
use crate::views::board::{project_name, verb};
use crate::views::composer::{Composer, ComposerEvent, Target};
use pigeon_core::tool_label;

// The permission prompt's keys.
actions!(pigeon, [PromptAllow, PromptAlways, PromptDeny]);

/// Keys answer a prompt only once it has been there this long: one that opens
/// while the user types must not take their next key as the answer.
const PROMPT_GRACE: std::time::Duration = std::time::Duration::from_millis(700);

/// Lines of a diff shown in the chat; the panel has the rest.
const INLINE_DIFF: usize = 24;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Diff,
    Output,
    File,
    Plan,
    Processes,
    Problems,
    Debug,
    /// The sub-agent in `sub_open`.
    SubAgent,
}

impl Tab {
    fn title(self) -> &'static str {
        match self {
            Tab::Diff => "Changes",
            Tab::Output => "Output",
            Tab::File => "File",
            Tab::Plan => "Plan",
            Tab::Processes => "Running",
            Tab::Problems => "Problems",
            Tab::Debug => "Debug",
            Tab::SubAgent => "Sub-agent",
        }
    }
}

pub struct AgentView {
    store: Entity<Store>,
    pub id: String,
    composer: Entity<Composer>,
    scroll: ScrollHandle,
    tab: Tab,
    selected: Option<String>,
    last_len: usize,
    question: Option<Entity<crate::views::question::QuestionCard>>,
    selected_process: Option<String>,
    /// The side panel (closed: the chat takes the width).
    panel_open: bool,
    /// The panel's menu with the tabs that aren't in the row.
    tab_menu: bool,
    /// The header's menu.
    more_menu: bool,
    /// Files folded in the Changes tab.
    folded: std::collections::HashSet<String>,
    /// The sub-agent (its `task` call id) shown in the panel.
    sub_open: Option<String>,
    prompt_focus: FocusHandle,
    /// The approval on screen and since when.
    prompt: Option<(String, std::time::Instant)>,
    /// Keys answer the prompt. Off while an unsent message waits behind it (its
    /// writer may still be typing); a click on the prompt turns them on.
    prompt_keys: bool,
    /// "Say what to do instead" is open.
    instead: Option<Entity<InputState>>,
}

impl AgentView {
    pub fn new(
        store: Entity<Store>,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        store.update(cx, |s, cx| s.ensure_timeline(&id, cx));
        let composer = {
            let (store, id) = (store.clone(), id.clone());
            cx.new(|cx| Composer::new(store, Target::Session(id), window, cx))
        };
        cx.subscribe(&composer, |this, _, ev: &ComposerEvent, cx| {
            let ComposerEvent::Send { text, images } = ev;
            let id = this.id.clone();
            this.store.update(cx, |s, cx| {
                s.send_with_images(&id, text.clone(), images.clone(), cx)
            });
            this.scroll.scroll_to_bottom();
        })
        .detach();
        cx.observe(&store, |this, store, cx| {
            let len = store
                .read(cx)
                .timelines
                .get(&this.id)
                .map(|t| t.items.len())
                .unwrap_or(0);
            if len != this.last_len {
                this.last_len = len;
                this.scroll.scroll_to_bottom();
            }
            cx.notify();
        })
        .detach();
        let scroll = ScrollHandle::new();
        scroll.scroll_to_bottom();
        Self {
            store,
            id,
            composer,
            scroll,
            tab: Tab::Diff,
            selected: None,
            last_len: 0,
            question: None,
            selected_process: None,
            panel_open: false,
            tab_menu: false,
            more_menu: false,
            folded: Default::default(),
            sub_open: None,
            prompt_focus: cx.focus_handle(),
            prompt: None,
            prompt_keys: false,
            instead: None,
        }
    }

    #[cfg(test)]
    pub fn composer(&self) -> Entity<Composer> {
        self.composer.clone()
    }

    #[cfg(test)]
    pub fn open_sub_panel(&mut self, call_id: &str) {
        self.show(Tab::SubAgent);
        self.sub_open = Some(call_id.to_string());
    }

    /// As if the prompt had been on screen for a while.
    #[cfg(test)]
    pub fn age_prompt(&mut self) {
        if let Some((_, since)) = &mut self.prompt {
            *since -= PROMPT_GRACE;
        }
    }

    #[cfg(test)]
    pub fn fresh_prompt(&mut self) {
        if let Some((_, since)) = &mut self.prompt {
            *since = std::time::Instant::now();
        }
    }

    #[cfg(test)]
    pub fn open_changes(&mut self) {
        self.show(Tab::Diff);
    }

    fn show(&mut self, tab: Tab) {
        self.panel_open = true;
        self.tab_menu = false;
        self.tab = tab;
    }

    /// Start the message with `text` (e.g. `/skill `) and focus it.
    pub fn set_composer(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |c, cx| c.set_text(text, window, cx));
    }

    pub fn focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| c.focus(window, cx));
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let id = self.id.clone();
        self.store.update(cx, |s, cx| s.stop(&id, cx));
    }

    pub fn move_to_background(&mut self, cx: &mut Context<Self>) {
        let id = self.id.clone();
        self.store.update(cx, |s, cx| s.move_to_background(&id, cx));
    }

    /// One step of the session, with its change below it.
    fn tool_row(&self, e: &ToolEntry, waiting: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let waiting = waiting && e.state == ToolState::Running;
        let can_move = e.name == "shell" && e.state == ToolState::Running && !waiting;
        let id = e.id.clone();
        let name = e.name.clone();
        let path = match &e.preview {
            Some(Preview::Diff { path, .. }) => Some(path.clone()),
            _ => None,
        };
        let row = step_line(e, waiting)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(id.clone());
                if name == "task" {
                    this.sub_open = Some(id.clone());
                }
                if let Some(p) = &path {
                    this.folded.remove(p);
                }
                this.show(match name.as_str() {
                    "task" => Tab::SubAgent,
                    "read_file" => Tab::File,
                    _ if path.is_some() => Tab::Diff,
                    _ => Tab::Output,
                });
                cx.notify();
            }))
            .children(can_move.then(|| {
                div()
                    .id(SharedString::from(format!("bg-{}", e.id)))
                    .ml_auto()
                    .flex_none()
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(7.))
                    .text_color(t.muted)
                    .hover(|s| s.bg(t.s4).text_color(t.text))
                    .tooltip(|w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(
                            "Let the session go on without waiting (Ctrl B)",
                        )
                        .build(w, cx)
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.move_to_background(cx);
                    }))
                    .child("Run in background")
            }));
        // With the panel open the changes are there; a waiting one is in the prompt.
        let diff = match &e.preview {
            Some(Preview::Diff { unified, .. }) if !self.panel_open && !waiting => {
                Some(diff_box(unified, INLINE_DIFF, t.s1))
            }
            _ => None,
        };
        v_flex()
            .gap(px(6.))
            .child(row)
            .children(diff.map(|d| d.mb(px(6.))))
            .into_any_element()
    }

    /// The project's own settings wait for the user's trust.
    fn trust_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = tokens();
        let info = self.store.read(cx).agent(&self.id)?;
        if info.untrusted.is_empty() {
            return None;
        }
        let seen = info.fingerprint.clone()?;
        let key = (info.project.clone(), 0);
        if self.store.read(cx).plans_hidden.contains(&key) {
            return None;
        }
        let project = info.project.clone();
        let mut asks = v_flex().gap(px(3.));
        for w in &info.untrusted {
            asks = asks.child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(w.clone()),
            );
        }
        Some(
            v_flex()
                .gap(px(10.))
                .p(px(14.))
                .rounded(px(10.))
                .border_1()
                .border_color(t.yellow.opacity(0.4))
                .bg(t.yellow.opacity(0.05))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child("Trust this project's own settings?"),
                )
                .child(div().text_size(px(12.5)).text_color(t.muted).child(
                    "They came with the folder and can run programs and skip questions. Until you trust them they can only make Pigeon stricter. They ask for:",
                ))
                .child(asks)
                .child(
                    h_flex()
                        .gap(px(6.))
                        .child(Button::new("trust-no").primary().label("Keep ignoring them").on_click(
                            cx.listener(move |this, _, _, cx| {
                                let key = key.clone();
                                this.store.update(cx, |s, cx| {
                                    s.plans_hidden.insert(key);
                                    cx.notify();
                                });
                            }),
                        ))
                        .child(Button::new("trust-yes").label("Trust them").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.store
                                    .update(cx, |s, cx| s.trust_project(&project, &seen, cx));
                            }),
                        )),
                )
                .into_any_element(),
        )
    }

    /// A finished plan: make tickets of it, or go on planning.
    fn plan_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = tokens();
        let store = self.store.read(cx);
        let info = store.agent(&self.id)?;
        let p = info.plan.clone()?;
        let key = (p.id.clone(), p.revision);
        if info.status.is_active() || store.plans_hidden.contains(&key) {
            return None;
        }
        let mut steps = v_flex().gap(px(5.));
        for (i, s) in p.steps.iter().enumerate() {
            steps = steps.child(
                h_flex()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(18.))
                            .flex_none()
                            .text_color(t.dim)
                            .child(format!("{}", i + 1)),
                    )
                    .child(div().flex_1().min_w_0().child(s.title.clone()))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(260.))
                            .text_size(px(12.))
                            .text_color(if s.blockers.is_empty() {
                                t.dim
                            } else {
                                t.yellow
                            })
                            .child(p.step_note(i)),
                    ),
            );
        }
        let subs: usize = p.steps.iter().map(|s| s.substeps.len()).sum();
        let order = if p.from_checklist {
            "One step after another, as the plan doesn't say what depends on what".to_string()
        } else {
            format!("Order: {}", p.order())
        };
        let (agent, plan) = (self.id.clone(), p.clone());
        let mk = |id: &'static str,
                  label: &'static str,
                  start: Option<&'static str>,
                  cx: &mut Context<Self>| {
            let (agent, plan) = (agent.clone(), plan.clone());
            Button::new(id)
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store
                        .update(cx, |s, cx| s.approve_plan(&agent, &plan, start, cx));
                }))
        };
        Some(
            v_flex()
                .gap(px(10.))
                .p(px(14.))
                .rounded(px(10.))
                .border_1()
                .border_color(t.line2)
                .bg(t.s2)
                .child(
                    v_flex()
                        .gap(px(2.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("Plan: {}", p.title)),
                        )
                        .child(div().text_size(px(12.)).text_color(t.dim).child(format!(
                            "1 main ticket, {} step tickets, {subs} sub-steps",
                            p.steps.len()
                        ))),
                )
                .child(steps)
                .child(div().text_size(px(12.)).text_color(t.muted).child(order))
                .child(div().text_size(px(12.)).text_color(t.dim).child(
                    "Up to 3 sessions work in this folder at once, each on its own files. Their commands run one at a time, but a command can still change any file.",
                ))
                .child(
                    h_flex()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(mk("plan-create", "Create tickets", None, cx).primary())
                        .child(
                            mk("plan-ask", "Create and start", Some("default"), cx).tooltip(
                                "Sessions work through the steps and ask before edits and commands",
                            ),
                        )
                        .child(
                            mk(
                                "plan-edits",
                                "Create and start, accept edits",
                                Some("accept-edits"),
                                cx,
                            )
                            .tooltip("They edit files freely and ask before commands"),
                        )
                        .child(Button::new("plan-keep").label("Keep planning").on_click(
                            cx.listener(move |this, _, window, cx| {
                                let key = key.clone();
                                this.store.update(cx, |s, cx| {
                                    s.plans_hidden.insert(key);
                                    cx.notify();
                                });
                                this.focus_composer(window, cx);
                            }),
                        )),
                )
                .into_any_element(),
        )
    }

    fn answer(&mut self, answer: Answer, note: Option<String>, cx: &mut Context<Self>) {
        let Some(id) = self
            .store
            .read(cx)
            .pending_for(&self.id)
            .map(|p| p.id.clone())
        else {
            return;
        };
        self.store
            .update(cx, |s, cx| s.answer(&id, answer, note, cx));
    }

    /// An answer given with the prompt's keys.
    fn answer_key(&mut self, answer: Answer, cx: &mut Context<Self>) {
        if self
            .prompt
            .as_ref()
            .is_some_and(|(_, since)| since.elapsed() >= PROMPT_GRACE)
        {
            self.answer(answer, None, cx);
        }
    }

    /// Follow the approval on screen: a new one takes the keys from an empty
    /// message box, and gives them back when it is answered.
    fn track_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self
            .store
            .read(cx)
            .pending_for(&self.id)
            .map(|p| p.id.clone());
        if self.prompt.as_ref().map(|(i, _)| i) == id.as_ref() {
            return;
        }
        let ours = self.prompt_focus.contains_focused(window, cx);
        self.instead = None;
        match id {
            Some(id) => {
                self.prompt = Some((id, std::time::Instant::now()));
                self.prompt_keys = self.composer.read(cx).text(cx).is_empty();
                if ours || self.composer.read(cx).is_focused(window, cx) {
                    window.focus(&self.prompt_focus, cx);
                }
            }
            None => {
                self.prompt = None;
                if ours {
                    self.focus_composer(window, cx);
                }
            }
        }
    }

    /// Write what the session should do instead of what it asked for.
    fn open_instead(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("What should it do instead?"));
        cx.subscribe(&input, |this, input, ev: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let note = input.read(cx).value().trim().to_string();
                if !note.is_empty() {
                    this.answer(Answer::Deny, Some(note), cx);
                }
            }
        })
        .detach();
        input.update(cx, |i, cx| i.focus(window, cx));
        self.instead = Some(input);
        cx.notify();
    }

    /// The permission prompt, in the message box's place.
    fn prompt_box(&self, p: &ApprovalInfo, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let r = &p.request;
        let command = matches!(r.preview, Some(Preview::Command { .. })) || r.tool == "shell";
        let keys =
            self.prompt_keys && self.prompt_focus.is_focused(window) && self.instead.is_none();
        let title = match &r.preview {
            _ if command => "Run this command?".to_string(),
            Some(Preview::Diff { path, .. }) => format!("Change {path}?"),
            _ => format!("{}?", verb(&r.tool)),
        };
        let what = match &r.preview {
            Some(Preview::Diff { unified, .. }) => diff_box(unified, 400, t.canvas),
            Some(Preview::Command { command, .. }) => code_box(command),
            Some(Preview::Text { text }) if !text.is_empty() => code_box(text),
            _ => code_box(&r.summary),
        };
        let button = |id: &'static str, label: &str, key: &'static str, main: bool| {
            let (bg, fg, hint) = if main {
                (t.text, t.canvas, t.canvas.opacity(0.65))
            } else {
                (t.s4, t.text, t.dim)
            };
            h_flex()
                .id(id)
                .gap(px(10.))
                .h(px(36.))
                .px(px(14.))
                .rounded(px(10.))
                .bg(bg)
                .text_color(fg)
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(move |s| s.bg(if main { bg.opacity(0.85) } else { t.s5 }))
                .child(label.to_string())
                .children(keys.then(|| {
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(hint)
                        .child(key)
                }))
        };
        let (always, about) = if r.kind == pigeon_core::ToolKind::Write {
            (
                "Always allow edits",
                "Don't ask again before edits in this project",
            )
        } else {
            ("Always allow", "Don't ask again for this in this project")
        };
        let actions = match &self.instead {
            Some(input) => h_flex()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(input).aria_label("What to do instead")),
                )
                .child(
                    button("prompt-back", "Back", "", false).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.instead = None;
                            window.focus(&this.prompt_focus, cx);
                            cx.notify();
                        },
                    )),
                ),
            None => h_flex()
                .gap(px(8.))
                .child(
                    button("prompt-allow", "Allow once", "Enter", true).on_click(
                        cx.listener(|this, _, _, cx| this.answer(Answer::AllowOnce, None, cx)),
                    ),
                )
                .child(
                    button("prompt-always", always, "A", false)
                        .tooltip(move |w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(about).build(w, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.answer(Answer::AllowProject, None, cx)
                        })),
                )
                .child(
                    button(
                        "prompt-deny",
                        if command { "Don't run" } else { "Don't allow" },
                        "Esc",
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.answer(Answer::Deny, None, cx))),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .id("prompt-instead")
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .text_color(t.muted)
                        .hover(|s| s.text_color(t.text))
                        .on_click(cx.listener(|this, _, window, cx| this.open_instead(window, cx)))
                        .child("Say what to do instead"),
                ),
        };
        let mut card = v_flex()
            .id("prompt")
            .track_focus(&self.prompt_focus)
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.prompt_keys = true;
                    cx.notify();
                }),
            )
            .on_action(
                cx.listener(|this, _: &PromptAllow, _, cx| this.answer_key(Answer::AllowOnce, cx)),
            )
            .on_action(cx.listener(|this, _: &PromptAlways, _, cx| {
                this.answer_key(Answer::AllowProject, cx)
            }))
            .on_action(cx.listener(|this, _: &PromptDeny, _, cx| this.answer_key(Answer::Deny, cx)))
            .p(px(18.))
            .rounded(px(16.))
            .border_1()
            .border_color(t.line2)
            .bg(t.s2)
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .children(r.reason.as_ref().map(|why| {
                div()
                    .mt(px(2.))
                    .text_color(t.yellow)
                    .child(format!("Auto mode asks: {why}"))
            }))
            .children(r.outside_project.then(|| {
                div()
                    .mt(px(2.))
                    .text_color(t.yellow)
                    .child("This is outside the project folder.")
            }))
            .child(
                div()
                    .id("prompt-what")
                    .my(px(14.))
                    .max_h(px(280.))
                    .rounded(px(10.))
                    .overflow_y_scroll()
                    .child(what),
            )
            .child(actions);
        // Not while the user writes: letters are theirs then.
        if self.prompt_keys && self.instead.is_none() {
            card = card.key_context("PermissionPrompt");
        }
        card.into_any_element()
    }

    fn viewer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let store = self.store.read(cx);
        let timeline = store.timelines.get(&self.id);
        let pending = store.pending_for(&self.id).cloned();
        let pending_preview = pending.as_ref().and_then(|p| p.request.preview.clone());
        let entry: Option<ToolEntry> = timeline.and_then(|tl| match &self.selected {
            Some(id) => tl.tool(id).cloned(),
            None => tl.latest_with_preview().cloned(),
        });
        let todos = store
            .agent(&self.id)
            .map(|a| a.todos.clone())
            .unwrap_or_default();
        // What to show: a pending approval's preview first, then the selected or latest step.
        let (head, body): (String, AnyElement) = match self.tab {
            Tab::SubAgent => match self
                .sub_open
                .as_ref()
                .and_then(|id| timeline.and_then(|tl| tl.tool(id)).cloned())
            {
                None => (
                    "no sub-agent".into(),
                    muted("Pick a sub-agent in the chat."),
                ),
                Some(e) => {
                    let state = match e.state {
                        ToolState::Running => "running",
                        ToolState::Done => "done",
                        ToolState::Error | ToolState::Denied => "failed",
                    };
                    let mut col = v_flex()
                        .gap(px(8.))
                        .p(px(12.))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(e.summary.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.dim)
                                .child(format!("{state} · {} steps", e.children.len())),
                        );
                    for c in &e.children {
                        col = col.child(self.tool_row(c, false, cx));
                    }
                    if e.state != ToolState::Running && !e.output.trim().is_empty() {
                        col = col.child(
                            div()
                                .pt(px(6.))
                                .text_size(px(12.))
                                .text_color(t.dim)
                                .child("Report"),
                        );
                        col = col.child(
                            div()
                                .p(px(10.))
                                .rounded(px(8.))
                                .bg(t.s2)
                                .text_size(px(12.5))
                                .child(e.output.chars().take(6000).collect::<String>()),
                        );
                    }
                    (String::new(), col.into_any_element())
                }
            },
            Tab::Problems => {
                let probs = store
                    .agent(&self.id)
                    .map(|a| a.problems.clone())
                    .unwrap_or_default();
                if probs.is_empty() {
                    (
                        "no problems".into(),
                        muted(
                            "Errors and warnings from language servers show up here after the agent edits a file.",
                        ),
                    )
                } else {
                    let errors = probs.iter().filter(|d| d.severity == "error").count();
                    let rows = probs.iter().take(200).map(|d| {
                        let color = if d.severity == "error" {
                            t.red
                        } else {
                            t.yellow
                        };
                        h_flex()
                            .gap(px(8.))
                            .items_start()
                            .child(
                                div()
                                    .w(px(56.))
                                    .flex_none()
                                    .text_size(px(11.5))
                                    .text_color(color)
                                    .child(d.severity.clone()),
                            )
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(div().text_size(px(12.5)).child(d.message.clone()))
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.))
                                            .text_color(t.dim)
                                            .child(format!(
                                                "{}:{}:{}{}",
                                                d.file,
                                                d.line,
                                                d.column,
                                                d.source
                                                    .as_ref()
                                                    .map(|s| format!(" · {s}"))
                                                    .unwrap_or_default()
                                            )),
                                    ),
                            )
                    });
                    (
                        format!("{errors} errors · {} warnings", probs.len() - errors),
                        v_flex()
                            .gap(px(8.))
                            .p(px(12.))
                            .children(rows)
                            .into_any_element(),
                    )
                }
            }
            Tab::Debug => match store
                .agent(&self.id)
                .and_then(|a| a.debug.clone().map(|d| (d, a.project.clone())))
            {
                None => (
                    "no session".into(),
                    muted(
                        "When the agent debugs a program, where it stopped, the stack and variables show up here.",
                    ),
                ),
                Some((d, project)) => {
                    let mut col = v_flex().gap(px(10.)).p(px(12.));
                    let mut head = h_flex().gap(px(8.)).items_center().child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .child(format!("{} · {}", d.language, d.program)),
                    );
                    if matches!(d.state.as_str(), "starting" | "stopped" | "running") {
                        let aid = self.id.clone();
                        head =
                            head.child(Button::new("debug-stop").ghost().label("Stop").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    let a = aid.clone();
                                    this.store.update(cx, |s, cx| s.stop_debug(&a, cx));
                                }),
                            ));
                    }
                    col = col.child(head);
                    if let (Some(file), Some(line)) = (&d.file, d.line) {
                        col =
                            col.child(div().text_size(px(13.)).text_color(t.blue).child(format!(
                            "Stopped{} at {file}:{line}",
                            d.reason.as_ref().map(|r| format!(" ({r})")).unwrap_or_default()
                        )));
                        let path = {
                            let p = std::path::Path::new(file);
                            if p.is_absolute() {
                                p.to_path_buf()
                            } else {
                                std::path::Path::new(&project).join(p)
                            }
                        };
                        if let Ok(text) = std::fs::read_to_string(&path) {
                            let lines: Vec<&str> = text.lines().collect();
                            let at = line as usize;
                            let from = at.saturating_sub(4).max(1);
                            let to = (at + 3).min(lines.len());
                            let mut code = v_flex().p(px(8.)).rounded(px(6.)).bg(t.s2);
                            for n in from..=to {
                                let current = n == at;
                                let row = div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.))
                                    .whitespace_nowrap()
                                    .text_color(if current { t.yellow } else { t.muted })
                                    .child(format!(
                                        "{} {n:>5} │ {}",
                                        if current { "▶" } else { " " },
                                        lines.get(n - 1).unwrap_or(&"")
                                    ));
                                code = code.child(if current { row.bg(t.s4) } else { row });
                            }
                            col = col.child(code);
                        }
                    }
                    if let Some(c) = d.exit_code {
                        col = col.child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.muted)
                                .child(format!("Exited with code {c}")),
                        );
                    }
                    let section =
                        |title: &str, rows: Vec<String>| {
                            v_flex()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.dim)
                                        .child(title.to_string()),
                                )
                                .children(rows.into_iter().map(|r| {
                                    div().font_family(MONO_FONT).text_size(px(12.)).child(r)
                                }))
                        };
                    if !d.stack.is_empty() {
                        col = col.child(section("Stack", d.stack.clone()));
                    }
                    if !d.variables.is_empty() {
                        col = col.child(section(
                            "Variables",
                            d.variables
                                .iter()
                                .map(|(k, v)| format!("{k} = {v}"))
                                .collect(),
                        ));
                    }
                    (d.state.clone(), col.into_any_element())
                }
            },
            Tab::Processes => {
                let procs = store
                    .agent(&self.id)
                    .map(|a| a.processes.clone())
                    .unwrap_or_default();
                if procs.is_empty() {
                    (
                        "no background commands".into(),
                        muted(
                            "Dev servers, watchers and long builds the agent starts in the background show up here.",
                        ),
                    )
                } else {
                    let running = procs.iter().filter(|p| p.running).count();
                    let sel = self
                        .selected_process
                        .clone()
                        .filter(|s| procs.iter().any(|p| &p.id == s))
                        .unwrap_or_else(|| procs.last().unwrap().id.clone());
                    let tail = store
                        .process_tails
                        .get(&(self.id.clone(), sel.clone()))
                        .cloned();
                    let mut col = v_flex().gap(px(6.)).p(px(12.));
                    for p in &procs {
                        let (id, aid) = (p.id.clone(), self.id.clone());
                        let state = if p.running {
                            Status::Running
                        } else if p.killed || p.exit_code != Some(0) {
                            Status::Stopped
                        } else {
                            Status::Done
                        };
                        let mut row = h_flex()
                            .id(SharedString::from(format!("proc-{}", p.id)))
                            .gap(px(8.))
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(if p.id == sel { t.s4 } else { t.s1 })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected_process = Some(id.clone());
                                let (a, i) = (aid.clone(), id.clone());
                                this.store
                                    .update(cx, |s, cx| s.fetch_process_output(&a, &i, cx));
                            }))
                            .child(ui::dot(state))
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.))
                                    .child(p.id.clone()),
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
                                    .child(p.command.lines().next().unwrap_or("").to_string()),
                            );
                        if p.running {
                            let (pid, aid) = (p.id.clone(), self.id.clone());
                            row = row.child(
                                Button::new(SharedString::from(format!("stop-{}", p.id)))
                                    .ghost()
                                    .label("Stop")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let (a, i) = (aid.clone(), pid.clone());
                                        this.store.update(cx, |s, cx| s.stop_process(&a, &i, cx));
                                    })),
                            );
                        }
                        col = col.child(row);
                    }
                    let (a, i) = (self.id.clone(), sel.clone());
                    col = col.child(
                        h_flex()
                            .gap(px(8.))
                            .pt(px(6.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.dim)
                                    .child(format!("{sel} output")),
                            )
                            .child(
                                Button::new("proc-refresh")
                                    .ghost()
                                    .label("Refresh")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let (a, i) = (a.clone(), i.clone());
                                        this.store
                                            .update(cx, |s, cx| s.fetch_process_output(&a, &i, cx));
                                    })),
                            ),
                    );
                    col = col.child(ui::code_block(
                        &tail
                            .map(|t| {
                                let lines: Vec<&str> = t.lines().collect();
                                lines[lines.len().saturating_sub(60)..].join("\n")
                            })
                            .unwrap_or_else(|| "Press Refresh to load the output.".into()),
                    ));
                    (format!("{running} running"), col.into_any_element())
                }
            }
            Tab::Plan => {
                let (done, total, _) = pigeon_core::todo_progress(&todos);
                if total == 0 {
                    (
                        "no plan yet".into(),
                        muted(
                            "For longer tasks the agent writes its plan here and checks items off as it goes.",
                        ),
                    )
                } else {
                    (format!("{done} of {total} done"), plan_list(&todos))
                }
            }
            Tab::Diff => (String::new(), self.changes(pending_preview.as_ref(), cx)),
            Tab::Output => match (&pending_preview, &entry) {
                (Some(Preview::Command { command, cwd }), _) => (
                    format!("$ {command}"),
                    mono_text(&format!("cwd  {cwd}\n\nnot run yet")),
                ),
                (_, Some(e)) if !e.output.is_empty() => {
                    (format!("{} {}", e.name, e.summary), mono_text(&e.output))
                }
                _ => (
                    "no output yet".into(),
                    muted("Command output and tool results appear here."),
                ),
            },
            Tab::File => match entry.as_ref().and_then(|e| e.preview.clone()) {
                Some(Preview::File {
                    path,
                    start_line,
                    text,
                }) => (path, numbered(&text, start_line)),
                _ => (
                    "no file yet".into(),
                    muted("Files the agent reads appear here."),
                ),
            },
        };
        let head = (!head.is_empty()).then(|| {
            div()
                .px(px(20.))
                .pt(px(4.))
                .pb(px(6.))
                .truncate()
                .text_color(t.dim)
                .child(head)
        });
        v_flex()
            .relative()
            // The window buttons share the tab row where the app draws them.
            .w(px(if cfg!(target_os = "macos") {
                456.
            } else {
                500.
            }))
            .h_full()
            .flex_none()
            .bg(t.s1)
            .child(self.tabs(cx))
            .children(head)
            .child(
                div()
                    .id("viewer-body")
                    .flex_1()
                    .min_h_0()
                    .px(px(8.))
                    .overflow_y_scroll()
                    .child(body),
            )
            .children(
                self.tab_menu
                    .then(|| gpui_kit::deferred(self.tab_list(cx)).with_priority(1)),
            )
    }

    /// Every changed file with its edits, the one waiting for an answer first.
    fn changes(&self, pending: Option<&Preview>, cx: &mut Context<Self>) -> AnyElement {
        struct Change {
            path: String,
            added: usize,
            removed: usize,
            diffs: Vec<String>,
            waiting: bool,
        }
        fn put(files: &mut Vec<Change>, p: &Preview, waiting: bool) {
            let Preview::Diff {
                path,
                unified,
                added,
                removed,
            } = p
            else {
                return;
            };
            let at = files
                .iter()
                .position(|f| &f.path == path && f.waiting == waiting)
                .unwrap_or_else(|| {
                    files.push(Change {
                        path: path.clone(),
                        added: 0,
                        removed: 0,
                        diffs: Vec::new(),
                        waiting,
                    });
                    files.len() - 1
                });
            files[at].added += added;
            files[at].removed += removed;
            files[at].diffs.push(unified.clone());
        }
        let t = tokens();
        let mut files: Vec<Change> = Vec::new();
        if let Some(p) = pending {
            put(&mut files, p, true);
        }
        if let Some(tl) = self.store.read(cx).timelines.get(&self.id) {
            for i in &tl.items {
                let Item::Tool(e) = i else { continue };
                for e in std::iter::once(e).chain(&e.children) {
                    if let (ToolState::Done, Some(p)) = (e.state, &e.preview) {
                        put(&mut files, p, false);
                    }
                }
            }
        }
        if files.is_empty() {
            return muted("Files this session changes appear here.");
        }
        let mut col = v_flex().gap(px(14.)).px(px(12.)).py(px(6.));
        for f in files {
            let folded = self.folded.contains(&f.path);
            let key = f.path.clone();
            let mut file = v_flex().gap(px(8.)).child(
                h_flex()
                    .id(SharedString::from(format!("file-{}-{}", f.waiting, f.path)))
                    .gap(px(10.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.folded.remove(&key) {
                            this.folded.insert(key.clone());
                        }
                        cx.notify();
                    }))
                    .child(
                        Icon::new(if folded {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px(12.))
                        .text_color(t.dim),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(12.5))
                            .child(f.path.clone()),
                    )
                    .children(f.waiting.then(|| {
                        div()
                            .flex_none()
                            .text_color(t.yellow)
                            .child("not applied yet")
                    }))
                    .child(
                        h_flex()
                            .flex_none()
                            .gap(px(8.))
                            .font_family(MONO_FONT)
                            .text_size(px(12.5))
                            .child(div().text_color(t.green).child(format!("+{}", f.added)))
                            .child(div().text_color(t.red).child(format!("−{}", f.removed))),
                    ),
            );
            if !folded {
                for d in &f.diffs {
                    file = file.child(diff_box(d, 400, t.canvas));
                }
            }
            col = col.child(file);
        }
        col.into_any_element()
    }

    /// Each tab's name with its count.
    fn tab_name(&self, tab: Tab, cx: &Context<Self>) -> String {
        let store = self.store.read(cx);
        let info = store.agent(&self.id);
        let with = |n: usize| match n {
            0 => tab.title().to_string(),
            n => format!("{} {n}", tab.title()),
        };
        match tab {
            Tab::Plan => match info.map(|a| pigeon_core::todo_progress(&a.todos)) {
                Some((done, total, _)) if total > 0 => format!("Plan {done}/{total}"),
                _ => "Plan".into(),
            },
            Tab::Processes => with(
                info.map(|a| a.processes.iter().filter(|p| p.running).count())
                    .unwrap_or(0),
            ),
            Tab::Problems => with(info.map(|a| a.problems.len()).unwrap_or(0)),
            _ => tab.title().into(),
        }
    }

    /// The panel's top row: the usual tabs, the rest in a menu, and close.
    fn tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        const ROW: [Tab; 4] = [Tab::Diff, Tab::Output, Tab::Plan, Tab::Processes];
        let mut shown = ROW.to_vec();
        if !ROW.contains(&self.tab) {
            // One from the menu takes the last place.
            shown[3] = self.tab;
        }
        let mut row = h_flex().gap(px(2.)).min_w_0().overflow_hidden();
        for tab in shown {
            let on = tab == self.tab;
            row = row.child(
                div()
                    .id(SharedString::from(format!("tab-{}", tab.title())))
                    .flex_none()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .text_color(if on { t.text } else { t.muted })
                    .bg(if on { t.s4 } else { t.s1 })
                    .hover(|s| s.text_color(t.text))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.show(tab);
                        cx.notify();
                    }))
                    .child(self.tab_name(tab, cx)),
            );
        }
        let content = h_flex()
            .size_full()
            .child(row)
            .child(
                Button::new("tab-more")
                    .ghost()
                    .icon(IconName::Ellipsis)
                    .tooltip("Files, problems, debugger and sub-agents")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tab_menu = !this.tab_menu;
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(
                Button::new("panel-close")
                    .ghost()
                    .icon(IconName::Close)
                    .tooltip("Close the panel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.panel_open = false;
                        this.tab_menu = false;
                        cx.notify();
                    })),
            );
        ui::top_bar(t.s1, 14.).child(content).into_any_element()
    }

    /// The tabs that aren't in the row, and every sub-agent.
    fn tab_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let mut menu = ui::menu("tab-menu")
            .top(px(52.))
            .right(px(14.))
            .w(px(300.))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.tab_menu = false;
                cx.notify();
            }));
        for tab in [Tab::File, Tab::Problems, Tab::Debug] {
            menu = menu.child(
                ui::menu_row(
                    SharedString::from(format!("more-{}", tab.title())),
                    self.tab_name(tab, cx),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.show(tab);
                    cx.notify();
                })),
            );
        }
        let subs: Vec<ToolEntry> = self
            .store
            .read(cx)
            .timelines
            .get(&self.id)
            .map(|tl| {
                tl.items
                    .iter()
                    .filter_map(|i| match i {
                        Item::Tool(e) if e.name == "task" => Some(e.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !subs.is_empty() {
            menu = menu.child(
                div()
                    .px(px(10.))
                    .pt(px(8.))
                    .pb(px(2.))
                    .text_size(px(12.))
                    .text_color(t.dim)
                    .child("Sub-agents"),
            );
        }
        for e in subs {
            let id = e.id.clone();
            let dot = match e.state {
                ToolState::Running => Status::Running,
                ToolState::Done => Status::Done,
                _ => Status::Stopped,
            };
            menu = menu.child(
                h_flex()
                    .id(SharedString::from(format!("more-sub-{}", e.id)))
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.s4))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.sub_open = Some(id.clone());
                        this.show(Tab::SubAgent);
                        cx.notify();
                    }))
                    .child(ui::dot(dot).size(px(7.)))
                    .child(div().min_w_0().truncate().child(sub_kind(&e.summary).1)),
            );
        }
        menu.into_any_element()
    }

    /// Session title, project and what can be done with it.
    fn header(&self, info: &pigeon_protocol::AgentInfo, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let active = info.status.is_active();
        let open = self.panel_open;
        let content = h_flex()
            .size_full()
            .gap(px(8.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(info.title.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(t.dim)
                    .child(project_name(&info.project)),
            )
            .child(div().flex_1())
            .child(if active {
                Button::new("stop-agent")
                    .ghost()
                    .icon(IconName::Square)
                    .label("Stop")
                    .tooltip("Stop this session (Ctrl .)")
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
            } else {
                Button::new("session-more")
                    .ghost()
                    .icon(IconName::Ellipsis)
                    .tooltip("More")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.more_menu = !this.more_menu;
                        cx.notify();
                    }))
            })
            .child(
                Button::new("panel-toggle")
                    .ghost()
                    .icon(if open {
                        IconName::PanelRightClose
                    } else {
                        IconName::PanelRightOpen
                    })
                    .tooltip("Changes, output, plan and background commands")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.panel_open = !this.panel_open;
                        cx.notify();
                    })),
            );
        if open {
            // The window buttons are above the panel then.
            ui::drag_area(div().id("session-bar"))
                .h(px(56.))
                .flex_none()
                .pl(px(24.))
                .pr(px(14.))
                .child(content)
                .into_any_element()
        } else {
            ui::top_bar(t.canvas, 24.).child(content).into_any_element()
        }
    }

    fn header_menu(&self, info: &pigeon_protocol::AgentInfo, cx: &mut Context<Self>) -> AnyElement {
        let mut menu = ui::menu("session-menu")
            .top(px(52.))
            .right(px(14.))
            .w(px(250.))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.more_menu = false;
                cx.notify();
            }));
        if info.context_tokens > 0 {
            menu = menu.child(
                ui::menu_row("compact-agent", "Shorten the conversation").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.more_menu = false;
                        let id = this.id.clone();
                        this.store.update(cx, |s, cx| s.compact(&id, cx));
                    },
                )),
            );
        }
        menu.child(
            ui::menu_row("archive-agent", "Archive session").on_click(cx.listener(
                |this, _, _, cx| {
                    this.more_menu = false;
                    let id = this.id.clone();
                    this.store.update(cx, |s, cx| s.archive(&id, cx));
                },
            )),
        )
        .into_any_element()
    }
}

/// A step as one line: a dot, what it does, to what, and how it went.
pub fn step_line(e: &ToolEntry, waiting: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    let t = tokens();
    let failed = matches!(e.state, ToolState::Error | ToolState::Denied);
    let waiting = waiting && e.state == ToolState::Running;
    let dot = match e.state {
        _ if waiting => Status::Waiting,
        ToolState::Running => Status::Running,
        ToolState::Done => Status::Done,
        _ => Status::Stopped,
    };
    let sub = e.name == "task";
    let (label, summary) = if sub {
        let (kind, desc) = sub_kind(&e.summary);
        let mut c = kind.chars();
        let kind = c
            .next()
            .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
            .unwrap_or_default();
        (kind, desc)
    } else {
        (tool_label(&e.name), e.summary.clone())
    };
    let meta = if waiting {
        "asks you".to_string()
    } else if sub {
        let steps = match e.children.len() {
            1 => "1 step".to_string(),
            n => format!("{n} steps"),
        };
        match e.state {
            ToolState::Running => format!("running, {steps}"),
            ToolState::Done => steps,
            _ => format!("failed, {steps}"),
        }
    } else {
        match (e.state, &e.result) {
            (ToolState::Running, _) => "running…".to_string(),
            (_, Some(r)) => match e.ms {
                // Short steps don't need their time.
                Some(ms) if ms >= 1000 => format!("{r} · {:.1} s", ms as f64 / 1000.0),
                _ => r.clone(),
            },
            (_, None) => String::new(),
        }
    };
    let mut summary_el = div()
        .min_w_0()
        .truncate()
        .text_color(t.muted)
        .child(summary);
    if !sub {
        summary_el = summary_el.font_family(MONO_FONT).text_size(px(12.5));
    }
    h_flex()
        .id(SharedString::from(format!("tool-{}", e.id)))
        .group("step")
        .gap(px(10.))
        .h(px(28.))
        .child(ui::dot(dot).size(px(7.)))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .group_hover("step", |s| s.text_color(t.white))
                .child(label),
        )
        .child(summary_el)
        .child(
            div()
                .flex_none()
                .max_w(px(260.))
                .truncate()
                .text_color(if failed {
                    t.red
                } else if waiting {
                    t.yellow
                } else {
                    t.dim
                })
                .child(meta),
        )
}

pub fn user_bubble(text: &str) -> AnyElement {
    let t = tokens();
    h_flex()
        .justify_end()
        .child(
            div()
                .max_w(px(540.))
                .px(px(16.))
                .py(px(10.))
                .rounded(px(16.))
                .bg(t.s4)
                .text_size(px(15.))
                .child(text.to_string()),
        )
        .into_any_element()
}

fn muted(text: &'static str) -> AnyElement {
    let t = tokens();
    div()
        .p(px(12.))
        .text_size(px(12.5))
        .text_color(t.dim)
        .child(text)
        .into_any_element()
}

fn mono_text(text: &str) -> AnyElement {
    let t = tokens();
    let shown: String = text.chars().take(60_000).collect();
    v_flex()
        .p(px(12.))
        .font_family(MONO_FONT)
        .text_size(px(12.))
        .text_color(t.text)
        .children(
            shown
                .lines()
                .map(|l| div().whitespace_nowrap().child(l.replace('\t', "    ")))
                .collect::<Vec<_>>(),
        )
        .into_any_element()
}

fn numbered(text: &str, start: usize) -> AnyElement {
    let t = tokens();
    v_flex()
        .py(px(6.))
        .font_family(MONO_FONT)
        .text_size(px(12.))
        .children(text.lines().enumerate().take(3000).map(|(i, l)| {
            h_flex()
                .child(
                    div()
                        .w(px(46.))
                        .flex_none()
                        .pr(px(10.))
                        .text_color(t.dim)
                        .text_right()
                        .child((start + i).to_string()),
                )
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(t.text)
                        .child(l.replace('\t', "    ")),
                )
        }))
        .into_any_element()
}

/// The agent's task list as a checklist.
pub fn plan_list(todos: &[pigeon_core::Todo]) -> AnyElement {
    use pigeon_core::TodoStatus;
    let t = tokens();
    v_flex()
        .gap(px(6.))
        .p(px(12.))
        .children(
            pigeon_core::todo_rows(todos)
                .into_iter()
                .map(|(depth, td)| {
                    let (mark, color, mark_color) = match td.status {
                        TodoStatus::Done => ("✓", t.dim, t.green),
                        TodoStatus::InProgress => ("▸", t.text, t.blue),
                        TodoStatus::Pending => ("○", t.muted, t.dim),
                    };
                    let mut text = div()
                        .flex_1()
                        .min_w_0()
                        .text_color(color)
                        .child(td.content.clone());
                    if td.status == TodoStatus::Done {
                        text = text.line_through();
                    }
                    if td.status == TodoStatus::InProgress {
                        text = text.font_weight(FontWeight::MEDIUM);
                    }
                    if depth > 0 {
                        text = text.text_size(px(12.5));
                    }
                    h_flex()
                        .gap(px(10.))
                        .items_start()
                        .pl(px(depth as f32 * 22.))
                        .child(div().w(px(14.)).text_color(mark_color).child(mark))
                        .child(text)
                }),
        )
        .into_any_element()
}

/// Text in a dark box, wrapped.
fn code_box(text: &str) -> gpui_kit::Div {
    let t = tokens();
    let shown: String = text.chars().take(8000).collect();
    v_flex()
        .px(px(14.))
        .py(px(11.))
        .rounded(px(10.))
        .bg(t.canvas)
        .font_family(MONO_FONT)
        .text_size(px(12.5))
        .children(
            shown
                .lines()
                .map(|l| div().min_h(px(18.)).child(l.to_string())),
        )
}

/// A diff's first `max` lines with line numbers.
fn diff_box(unified: &str, max: usize, bg: Hsla) -> gpui_kit::Div {
    let t = tokens();
    let add_bg: Hsla = t.add_bg;
    let add_fg: Hsla = t.add_fg;
    let del_bg: Hsla = t.del_bg;
    let del_fg: Hsla = t.del_fg;
    let (mut old, mut new) = (0usize, 0usize);
    let mut rows = Vec::new();
    let mut lines = unified
        .lines()
        .skip_while(|l| l.starts_with("---") || l.starts_with("+++"));
    let mut first = true;
    for l in lines.by_ref() {
        if rows.len() >= max {
            rows.push(
                div()
                    .px(px(20.))
                    .pt(px(4.))
                    .text_color(t.dim)
                    .child(format!("{} more lines", lines.count() + 1))
                    .into_any_element(),
            );
            break;
        }
        if let Some(rest) = l.strip_prefix("@@") {
            let nums: Vec<usize> = rest
                .split(|c: char| !c.is_ascii_digit())
                .filter_map(|s| s.parse().ok())
                .collect();
            old = nums.first().copied().unwrap_or(1);
            new = nums.get(2).copied().or(nums.get(1).copied()).unwrap_or(1);
            // Line numbers say where it is; only mark the gap between two parts.
            if !first {
                rows.push(
                    div()
                        .px(px(24.))
                        .text_color(t.dim)
                        .child("⋯")
                        .into_any_element(),
                );
            }
            first = false;
            continue;
        }
        let (sign, body) = l.split_at(l.chars().next().map(|c| c.len_utf8()).unwrap_or(0));
        let (num, bg, fg, mark) = match sign {
            "+" => {
                new += 1;
                (new - 1, Some(add_bg), add_fg, "+")
            }
            "-" => {
                old += 1;
                (old - 1, Some(del_bg), del_fg, "−")
            }
            _ => {
                old += 1;
                new += 1;
                (new - 1, None, t.text, " ")
            }
        };
        let mut row = h_flex()
            .h(px(22.))
            .child(
                div()
                    .w(px(38.))
                    .flex_none()
                    .pr(px(8.))
                    .text_right()
                    .text_color(t.dim)
                    .child(num.to_string()),
            )
            .child(
                div()
                    .w(px(24.))
                    .pl(px(4.))
                    .flex_none()
                    .text_color(fg)
                    .child(mark),
            )
            .child(
                div()
                    .whitespace_nowrap()
                    .text_color(fg)
                    .child(body.replace('\t', "    ")),
            );
        if let Some(bg) = bg {
            row = row.bg(bg);
        }
        rows.push(row.into_any_element());
    }
    v_flex()
        .py(px(6.))
        .rounded(px(10.))
        .bg(bg)
        .overflow_hidden()
        .font_family(MONO_FONT)
        .text_size(px(12.5))
        .children(rows)
}

impl Render for AgentView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.track_prompt(window, cx);
        // The agent's open question, if any (one card per question).
        let pending_q = self.store.read(cx).question_for(&self.id).cloned();
        match pending_q {
            Some(q)
                if self
                    .question
                    .as_ref()
                    .is_none_or(|c| c.read(cx).info.id != q.id) =>
            {
                let store = self.store.clone();
                self.question = Some(cx.new(|cx| {
                    crate::views::question::QuestionCard::new(store, q, false, window, cx)
                }));
            }
            None => self.question = None,
            _ => {}
        }
        let t = tokens();
        let store = self.store.read(cx);
        let Some(info) = store.agent(&self.id).cloned() else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(ui::empty_state(
                    "This session has ended",
                    "It was archived or the session service restarted. Its history is still saved; continue it from Earlier sessions in the sidebar.",
                    None,
                ))
                .into_any_element();
        };
        let items: Vec<Item> = store
            .timelines
            .get(&self.id)
            .map(|t| t.items.clone())
            .unwrap_or_default();
        let loaded = store.timelines.get(&self.id).is_some_and(|t| t.loaded);
        let waiting = info.status == AgentStatus::Waiting;
        // The chat is a column in the middle; steps that follow each other
        // stay close together.
        let mut tl = v_flex()
            .w_full()
            .max_w(px(720.))
            .gap(px(20.))
            .pt(px(12.))
            .pb(px(24.));
        let mut steps: Vec<AnyElement> = Vec::new();
        let group = |steps: &mut Vec<AnyElement>| {
            (!steps.is_empty()).then(|| v_flex().gap(px(2.)).children(std::mem::take(steps)))
        };
        if !loaded {
            tl = tl.child(div().text_color(t.dim).child("Loading the conversation…"));
        }
        for (i, item) in items.iter().enumerate() {
            if let Item::Tool(e) = item {
                steps.push(self.tool_row(e, waiting, cx));
                continue;
            }
            tl = tl.children(group(&mut steps)).child(match item {
                Item::User(text) => user_bubble(text),
                Item::Images(paths) => h_flex()
                    .justify_end()
                    .gap(px(8.))
                    .flex_wrap()
                    .children(paths.iter().enumerate().map(|(n, p)| {
                        let path = p.clone();
                        div()
                            .id(SharedString::from(format!("timg-{i}-{n}")))
                            .rounded(px(8.))
                            .overflow_hidden()
                            .border_1()
                            .border_color(t.line)
                            .cursor_pointer()
                            .on_click(move |_, _, cx| cx.open_with_system(&path))
                            .child({
                                // Size the frame to the image (fit in 240×180).
                                let (w, h) = image::image_dimensions(p).unwrap_or((240, 180));
                                let k = (240.0 / w.max(1) as f32)
                                    .min(180.0 / h.max(1) as f32)
                                    .min(1.0);
                                gpui_kit::img(p.clone())
                                    .w(px(w as f32 * k))
                                    .h(px(h as f32 * k))
                                    .object_fit(gpui_kit::ObjectFit::Contain)
                            })
                    }))
                    .into_any_element(),
                Item::Assistant(text) => div()
                    .text_size(px(15.))
                    .line_height(gpui_kit::relative(1.6))
                    .child(
                        TextView::markdown(
                            SharedString::from(format!("md-{}-{i}", self.id)),
                            text.clone(),
                        )
                        .selectable(true),
                    )
                    .into_any_element(),
                Item::Tool(_) => unreachable!("handled above"),
                Item::Notice { error, text } => div()
                    .text_size(px(12.5))
                    .text_color(if *error { t.red } else { t.muted })
                    .child(text.clone())
                    .into_any_element(),
            });
        }
        tl = tl.children(group(&mut steps));
        if let Some(card) = self.trust_card(cx) {
            tl = tl.child(card);
        }
        if let Some(card) = self.plan_card(cx) {
            tl = tl.child(card);
        }
        // Say so while the model thinks and no step shows that it works.
        let step_runs =
            matches!(items.last(), Some(Item::Tool(e)) if e.state == ToolState::Running);
        if info.status == AgentStatus::Running && !step_runs {
            tl = tl.child(div().text_color(t.dim).child("Working…"));
        }
        // Computer use: always visible while the agent looks at or controls the screen.
        let computer_banner = info
            .computer
            .as_ref()
            .filter(|c| matches!(c.state.as_str(), "controlling" | "observing" | "stopped"))
            .map(|c| {
                let aid = self.id.clone();
                let text = match c.state.as_str() {
                    "controlling" => format!("Pigeon is controlling your computer · {}", c.action),
                    "observing" => format!("Pigeon is looking at your screen · {}", c.action),
                    _ => "Computer use paused: you took over the mouse".to_string(),
                };
                let mut row = h_flex()
                    .gap(px(10.))
                    .items_center()
                    .px(px(16.))
                    .py(px(7.))
                    .bg(t.yellow)
                    .text_color(t.canvas)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(text),
                    );
                if c.state != "stopped" {
                    row = row.child(Button::new("computer-stop").label("Stop").on_click(
                        cx.listener(move |this, _, _, cx| {
                            let a = aid.clone();
                            this.store.update(cx, |s, cx| s.stop_computer(&a, cx));
                        }),
                    ));
                }
                row
            });
        let pending = self.store.read(cx).pending_for(&self.id).cloned();
        let bottom = match (&pending, &self.question) {
            (Some(p), _) => self.prompt_box(p, window, cx),
            (None, Some(q)) => q.clone().into_any_element(),
            _ => self.composer.clone().into_any_element(),
        };
        let menu = (self.more_menu && !info.status.is_active())
            .then(|| gpui_kit::deferred(self.header_menu(&info, cx)).with_priority(1));
        h_flex()
            .size_full()
            .min_h_0()
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(t.canvas)
                    .child(self.header(&info, cx))
                    .children(computer_banner)
                    .child(
                        div()
                            .id("timeline")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .child(h_flex().w_full().px(px(24.)).justify_center().child(tl)),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .px(px(24.))
                            .pt(px(8.))
                            .pb(px(20.))
                            .justify_center()
                            .child(div().w_full().max_w(px(720.)).child(bottom)),
                    )
                    .children(menu),
            )
            .children(self.panel_open.then(|| self.viewer(cx)))
            .into_any_element()
    }
}

/// `explore · Find the layout` → ("explore", "Find the layout").
fn sub_kind(summary: &str) -> (String, String) {
    match summary.split_once(" · ") {
        Some((k, d)) if !k.contains(' ') => (k.to_string(), d.to_string()),
        _ => ("sub-agent".to_string(), summary.to_string()),
    }
}
