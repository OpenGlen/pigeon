//! One agent up close: timeline, inline approval, composer, and a viewer for
//! the diff, command output or file behind the selected step.

use crate::theme::px;
use gpui_kit::StyledImage;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, Focusable, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Window, div,
};
use pigeon_core::Preview;
use pigeon_protocol::{AgentStatus, Answer};

use crate::state::Store;
use crate::state::timeline::{Item, ToolEntry, ToolState};
use crate::theme::{MONO_FONT, tokens};
use crate::ui::{self, Status};
use crate::views::board::{mode_label, status_label, status_of, verb};
use pigeon_core::tool_label;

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
            Tab::Diff => "Diff",
            Tab::Output => "Output",
            Tab::File => "File",
            Tab::Plan => "Plan",
            Tab::Processes => "Processes",
            Tab::Problems => "Problems",
            Tab::Debug => "Debug",
            Tab::SubAgent => "Sub Agent",
        }
    }
}

pub struct AgentView {
    store: Entity<Store>,
    pub id: String,
    composer: Entity<TextareaState>,
    scroll: ScrollHandle,
    tab: Tab,
    selected: Option<String>,
    last_len: usize,
    question: Option<Entity<crate::views::question::QuestionCard>>,
    selected_process: Option<String>,
    /// Image files attached to the message being written.
    attachments: Vec<std::path::PathBuf>,
    /// The side panel next to the rail (closed: the chat takes the width).
    panel_open: bool,
    /// The sub-agent (its `task` call id) shown in the panel.
    sub_open: Option<String>,
    /// Sub-agent cards expanded in the chat.
    subs_expanded: std::collections::HashSet<String>,
    /// An approval's preview already opened the panel.
    pending_seen: bool,
    /// The permission-mode menu above the composer is open.
    mode_menu: bool,
}

impl AgentView {
    pub fn new(
        store: Entity<Store>,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        store.update(cx, |s, cx| s.ensure_timeline(&id, cx));
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Send the session a message… (# saves a note, / for commands)")
                .auto_grow(1, 8)
                .submit_on_enter(true)
        });
        cx.subscribe_in(&composer, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = ev {
                this.send(window, cx);
            }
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
            // An approval with a diff or command opens the panel on it once.
            let pending = store
                .read(cx)
                .pending_for(&this.id)
                .is_some_and(|p| p.request.preview.is_some());
            if pending && !this.pending_seen {
                this.pending_seen = true;
                this.panel_open = true;
                this.tab = Tab::Diff;
            } else if !pending {
                this.pending_seen = false;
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
            attachments: Vec::new(),
            panel_open: false,
            sub_open: None,
            subs_expanded: Default::default(),
            pending_seen: false,
            mode_menu: false,
        }
    }

    #[cfg(test)]
    pub fn open_mode_menu(&mut self) {
        self.mode_menu = true;
    }

    #[cfg(test)]
    pub fn open_sub_panel(&mut self, call_id: &str) {
        self.panel_open = true;
        self.tab = Tab::SubAgent;
        self.sub_open = Some(call_id.to_string());
        self.subs_expanded.insert(call_id.to_string());
    }

    #[cfg(test)]
    pub fn set_attachments(&mut self, paths: Vec<std::path::PathBuf>) {
        self.attachments = paths;
    }

    /// Attach image files (dropped, picked, or pasted as paths); others are ignored.
    fn attach_paths(&mut self, paths: &[std::path::PathBuf], cx: &mut Context<Self>) {
        for p in paths {
            if p.is_file() && !self.attachments.contains(p) {
                self.attachments.push(p.clone());
            }
        }
        cx.notify();
    }

    /// Ctrl/Cmd+V with an image on the clipboard: save it and attach it.
    fn paste_image(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let mut attached = false;
        for e in item.entries() {
            match e {
                gpui_kit::ClipboardEntry::Image(img) => {
                    let store = pigeon_config::Dirs::detect()
                        .map(|d| pigeon_core::ImageStore::new(d.data.join("images")))
                        .unwrap_or_default();
                    if let Ok(r) = store.store_bytes(&img.bytes) {
                        self.attachments.push(r.path);
                        attached = true;
                    }
                }
                gpui_kit::ClipboardEntry::ExternalPaths(p) => {
                    let paths: Vec<_> = p.paths().to_vec();
                    let before = self.attachments.len();
                    self.attach_paths(&paths, cx);
                    attached |= self.attachments.len() > before;
                }
                _ => {}
            }
        }
        if attached {
            cx.notify();
        }
        attached
    }

    fn pick_images(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach images or files".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |this, cx| this.attach_paths(&paths, cx));
            }
        })
        .detach();
    }

    /// Start the message with `text` (e.g. `/skill `) and focus it.
    pub fn set_composer(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.composer
            .update(cx, |s, cx| s.set_value(text, window, cx));
        self.focus_composer(window, cx);
    }

    pub fn focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        let fh = self.composer.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().to_string();
        if text.trim().is_empty() && self.attachments.is_empty() {
            return;
        }
        let id = self.id.clone();
        if text.trim() == "/skills" {
            self.composer
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.focus_composer(window, cx);
            window.dispatch_action(Box::new(crate::views::shell::PickSkill), cx);
            return;
        }
        // `# note` saves a project memory instead of sending a message.
        if let Some(note) = text.trim_start().strip_prefix('#')
            && !note.starts_with('#')
            && !note.trim().is_empty()
            && self.attachments.is_empty()
        {
            let project = self
                .store
                .read(cx)
                .agent(&id)
                .map(|a| a.project.clone())
                .unwrap_or_default();
            let note = note.trim().to_string();
            self.store
                .update(cx, |s, cx| s.add_memory(&project, &note, cx));
            self.composer
                .update(cx, |s, cx| s.set_value("", window, cx));
            return;
        }
        // Images go as images; other files' text goes in the message (small
        // text files) or their path does (documents, binaries, large files).
        let (images, files): (Vec<_>, Vec<_>) = std::mem::take(&mut self.attachments)
            .into_iter()
            .partition(|p| is_image_file(p));
        let mut text = text;
        for f in files {
            let shown = f.display().to_string();
            match std::fs::metadata(&f).ok().filter(|m| m.len() <= 100_000).and_then(|_| std::fs::read_to_string(&f).ok()) {
                Some(content) => text.push_str(&format!("\n\n<file path=\"{shown}\">\n{content}\n</file>")),
                None => text.push_str(&format!(
                    "\n\n<file path=\"{shown}\">(attached; not included here because it is binary or larger than 100 KB: read it from this path)</file>"
                )),
            }
        }
        self.store
            .update(cx, |s, cx| s.send_with_images(&id, text, images, cx));
        self.composer
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.scroll.scroll_to_bottom();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let id = self.id.clone();
        self.store.update(cx, |s, cx| s.stop(&id, cx));
    }

    pub fn move_to_background(&mut self, cx: &mut Context<Self>) {
        let id = self.id.clone();
        self.store.update(cx, |s, cx| s.move_to_background(&id, cx));
    }

    fn tool_row(&self, tl: &ToolEntry, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let selected = self.selected.as_deref() == Some(tl.id.as_str());
        let (dot, meta_color): (Status, Hsla) = match tl.state {
            ToolState::Running => (Status::Running, t.blue),
            ToolState::Done => (Status::Done, t.dim),
            ToolState::Error | ToolState::Denied => (Status::Stopped, t.red),
        };
        let meta = match (tl.state, &tl.result) {
            (ToolState::Running, _) => "running…".to_string(),
            (_, Some(r)) => match tl.ms {
                Some(ms) if ms >= 1000 => format!("{r} · {:.1} s", ms as f64 / 1000.0),
                Some(ms) => format!("{r} · {ms} ms"),
                None => r.clone(),
            },
            (_, None) => String::new(),
        };
        let id = tl.id.clone();
        let name = tl.name.clone();
        // Not while it waits for approval: nothing runs yet.
        let can_move = tl.name == "shell"
            && tl.state == ToolState::Running
            && self
                .store
                .read(cx)
                .agent(&self.id)
                .is_some_and(|a| a.status == AgentStatus::Running);
        h_flex()
            .id(SharedString::from(format!("tool-{}", tl.id)))
            .gap(px(10.))
            .px(px(10.))
            .py(px(5.))
            .rounded(px(7.))
            .border_1()
            .border_color(if selected { t.line2 } else { t.line })
            .bg(if selected { t.s3 } else { t.s1 })
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(id.clone());
                this.panel_open = true;
                if name == "task" {
                    this.sub_open = Some(id.clone());
                    this.tab = Tab::SubAgent;
                    cx.notify();
                    return;
                }
                this.tab = if name == "shell"
                    || name.starts_with("web_")
                    || name == "glob"
                    || name == "grep"
                {
                    Tab::Output
                } else if name == "read_file" {
                    Tab::File
                } else {
                    Tab::Diff
                };
                cx.notify();
            }))
            .child(ui::dot(dot))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(12.5))
                    .child(tool_label(&tl.name)),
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
                    .child(tl.summary.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(meta_color)
                    .child(meta),
            )
            .children(can_move.then(|| {
                Button::new(SharedString::from(format!("bg-{}", tl.id)))
                    .ghost()
                    .label("Run in background")
                    .tooltip("Let the session go on without waiting (Ctrl B)")
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.move_to_background(cx);
                    }))
            }))
            .into_any_element()
    }

    /// A sub-agent in the chat: one card, collapsed by default. The header
    /// folds it; the icon at the end opens the whole run in the side panel.
    fn sub_card(&self, e: &ToolEntry, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let open = self.subs_expanded.contains(&e.id);
        let (kind, desc) = sub_kind(&e.summary);
        let steps = match e.children.len() {
            1 => "1 step".to_string(),
            n => format!("{n} steps"),
        };
        let (state, state_color) = match e.state {
            ToolState::Running => (format!("running · {steps}"), t.blue),
            ToolState::Done => (format!("{steps} · done"), t.dim),
            ToolState::Error | ToolState::Denied => (format!("{steps} · failed"), t.red),
        };
        let key = e.id.clone();
        let pid = e.id.clone();
        let head = h_flex()
            .id(SharedString::from(format!("sub-head-{}", e.id)))
            .gap(px(10.))
            .px(px(12.))
            .py(px(9.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.subs_expanded.remove(&key) {
                    this.subs_expanded.insert(key.clone());
                }
                cx.notify();
            }))
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(px(14.))
                .text_color(t.dim),
            )
            .child(
                div()
                    .px(px(8.))
                    .py(px(1.))
                    .rounded(px(6.))
                    .bg(t.purple.opacity(0.16))
                    .text_color(t.purple)
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(kind),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(desc),
            )
            .child(div().flex_none().text_color(state_color).child(state))
            .child(
                div()
                    .id(SharedString::from(format!("sub-open-{}", e.id)))
                    .p(px(3.))
                    .rounded(px(5.))
                    .hover(|s| s.bg(t.s4))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.panel_open = true;
                        this.tab = Tab::SubAgent;
                        this.sub_open = Some(pid.clone());
                        cx.notify();
                    }))
                    .child(
                        Icon::new(IconName::PanelRightOpen)
                            .size(px(14.))
                            .text_color(t.dim),
                    ),
            );
        let mut card = v_flex()
            .rounded(px(10.))
            .border_1()
            .border_color(if open { t.line2 } else { t.line })
            .bg(t.s1)
            .overflow_hidden()
            .child(head);
        if open {
            let skip = e.children.len().saturating_sub(8);
            let mut lines = v_flex()
                .gap(px(6.))
                .pl(px(38.))
                .pr(px(14.))
                .pt(px(10.))
                .pb(px(12.))
                .border_t_1()
                .border_color(t.line)
                .font_family(MONO_FONT)
                .text_size(px(12.));
            if skip > 0 {
                lines = lines.child(div().text_color(t.dim).child(format!(
                    "… {skip} earlier steps (open it in the panel for all)"
                )));
            }
            for c in e.children.iter().skip(skip) {
                let color = match c.state {
                    ToolState::Running => t.blue,
                    ToolState::Done => t.green,
                    ToolState::Error | ToolState::Denied => t.red,
                };
                let tail = match (&c.state, &c.result) {
                    (ToolState::Running, _) => " …".to_string(),
                    (_, Some(r)) if !r.is_empty() => format!(" · {r}"),
                    _ => String::new(),
                };
                lines = lines.child(
                    h_flex()
                        .gap(px(8.))
                        .min_w_0()
                        .child(div().flex_none().text_color(color).child("●"))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(t.muted)
                                .child(format!("{} {}{tail}", tool_label(&c.name), c.summary)),
                        ),
                );
            }
            card = card.child(lines);
        }
        card.into_any_element()
    }

    /// The right rail: one icon per panel (with counts), then one per sub-agent.
    fn rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let store = self.store.read(cx);
        let info = store.agent(&self.id);
        let (done, total, _) = info
            .map(|a| pigeon_core::todo_progress(&a.todos))
            .unwrap_or((0, 0, None));
        let running = info
            .map(|a| a.processes.iter().filter(|p| p.running).count())
            .unwrap_or(0);
        let errors = info
            .map(|a| a.problems.iter().filter(|d| d.severity == "error").count())
            .unwrap_or(0);
        let debugging = info
            .and_then(|a| a.debug.as_ref())
            .is_some_and(|d| matches!(d.state.as_str(), "starting" | "stopped" | "running"));
        let subs: Vec<(String, ToolState, String)> = store
            .timelines
            .get(&self.id)
            .map(|tl| {
                tl.items
                    .iter()
                    .filter_map(|i| match i {
                        Item::Tool(e) if e.name == "task" => {
                            Some((e.id.clone(), e.state, e.summary.clone()))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let badge = |text: String, color: Hsla| {
            div()
                .absolute()
                .top(px(1.))
                .right(px(4.))
                .px(px(4.))
                .rounded(px(7.))
                .bg(color)
                .text_color(t.canvas)
                .text_size(px(9.5))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text)
        };
        let panels = [
            (Tab::Diff, IconName::Replace, None),
            (Tab::Output, IconName::SquareTerminal, None),
            (Tab::File, IconName::File, None),
            (
                Tab::Plan,
                IconName::CircleCheck,
                (total > 0).then(|| (format!("{done}/{total}"), t.blue)),
            ),
            (
                Tab::Processes,
                IconName::Cpu,
                (running > 0).then(|| (running.to_string(), t.blue)),
            ),
            (
                Tab::Problems,
                IconName::TriangleAlert,
                (errors > 0).then(|| (errors.to_string(), t.red)),
            ),
            (
                Tab::Debug,
                IconName::Inspector,
                debugging.then(|| ("●".to_string(), t.yellow)),
            ),
        ];
        let mut col = v_flex()
            .w(px(62.))
            .h_full()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .py(px(8.))
            .bg(t.s1)
            .border_l_1()
            .border_color(t.line);
        for (tab, icon, b) in panels {
            let on = self.panel_open && self.tab == tab;
            col = col.child(
                div()
                    .id(SharedString::from(format!("rail-{}", tab.title())))
                    .relative()
                    .w(px(54.))
                    .py(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .items_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .bg(if on { t.s4 } else { t.s1 })
                    .hover(|s| s.bg(t.s3))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.panel_open && this.tab == tab {
                            this.panel_open = false;
                        } else {
                            this.panel_open = true;
                            this.tab = tab;
                        }
                        cx.notify();
                    }))
                    .child(Icon::new(icon).size(px(17.)).text_color(if on {
                        t.text
                    } else {
                        t.muted
                    }))
                    .child(rail_label(tab.title(), on))
                    .children(b.map(|(text, color)| badge(text, color))),
            );
        }
        if !subs.is_empty() {
            col = col
                .child(div().w(px(30.)).h(px(1.)).my(px(4.)).bg(t.line2))
                .child(div().text_size(px(9.)).text_color(t.dim).child("SUB"));
            for (id, state, summary) in subs {
                let on = self.panel_open
                    && self.tab == Tab::SubAgent
                    && self.sub_open.as_deref() == Some(id.as_str());
                let dot = match state {
                    ToolState::Running => t.blue,
                    ToolState::Done => t.green,
                    ToolState::Error | ToolState::Denied => t.red,
                };
                let id2 = id.clone();
                col = col.child(
                    div()
                        .id(SharedString::from(format!("rail-sub-{id}")))
                        .relative()
                        .w(px(54.))
                        .py(px(6.))
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .items_center()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .bg(if on { t.s4 } else { t.s2 })
                        .hover(|s| s.bg(t.s3))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.panel_open
                                && this.tab == Tab::SubAgent
                                && this.sub_open.as_deref() == Some(id2.as_str())
                            {
                                this.panel_open = false;
                            } else {
                                this.panel_open = true;
                                this.tab = Tab::SubAgent;
                                this.sub_open = Some(id2.clone());
                            }
                            cx.notify();
                        }))
                        .child(
                            Icon::new(sub_icon(&summary))
                                .size(px(17.))
                                .text_color(t.purple),
                        )
                        .child(rail_label(&sub_kind(&summary).0, on))
                        .child(
                            div()
                                .absolute()
                                .top(px(18.))
                                .right(px(14.))
                                .size(px(8.))
                                .rounded_full()
                                .bg(dot)
                                .border_2()
                                .border_color(t.s1),
                        ),
                );
            }
        }
        col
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

    fn approval_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = tokens();
        let p = self.store.read(cx).pending_for(&self.id)?.clone();
        let mk = |label: &'static str,
                  answer: Answer,
                  primary: bool,
                  danger: bool,
                  id: String,
                  cx: &mut Context<Self>| {
            let mut b = Button::new(SharedString::from(format!("{label}-{id}"))).label(label);
            if primary {
                b = b.primary();
            }
            if danger {
                b = b.danger();
            }
            b.on_click(cx.listener(move |this, _, _, cx| {
                let id = id.clone();
                this.store
                    .update(cx, |s, cx| s.answer(&id, answer, None, cx));
            }))
        };
        let scope_label = if p.request.kind == pigeon_core::ToolKind::Write {
            "Allow edits in this project"
        } else {
            "Always allow in this project"
        };
        Some(
            v_flex()
                .gap(px(10.))
                .p(px(12.))
                .rounded(px(10.))
                .border_1()
                .border_color(t.yellow.opacity(0.4))
                .bg(t.yellow.opacity(0.05))
                .child(div().font_weight(FontWeight::MEDIUM).child(format!(
                    "{} {}?",
                    verb(&p.request.tool),
                    p.request.summary
                )))
                .children(p.request.reason.as_ref().map(|why| {
                    div()
                        .text_size(px(12.))
                        .text_color(t.yellow)
                        .child(format!("Auto mode asks: {why}"))
                }))
                .child(if p.request.outside_project {
                    div()
                        .text_size(px(12.))
                        .text_color(t.yellow)
                        .child("This is outside the project folder.")
                } else {
                    div()
                })
                .child(
                    h_flex()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(mk(
                            "Allow once",
                            Answer::AllowOnce,
                            true,
                            false,
                            p.id.clone(),
                            cx,
                        ))
                        .child(mk(
                            scope_label,
                            Answer::AllowProject,
                            false,
                            false,
                            p.id.clone(),
                            cx,
                        ))
                        .child(mk("Deny", Answer::Deny, false, true, p.id.clone(), cx)),
                )
                .into_any_element(),
        )
    }

    fn viewer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let store = self.store.read(cx);
        let timeline = store.timelines.get(&self.id);
        let pending_preview = store
            .pending_for(&self.id)
            .and_then(|p| p.request.preview.clone());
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
                    muted("Pick a sub-agent in the rail."),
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
                        col = col.child(self.tool_row(c, cx));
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
                    (
                        format!("{} · {state}", sub_kind(&e.summary).0),
                        col.into_any_element(),
                    )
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
            Tab::Diff => {
                let diff = pending_preview
                    .clone()
                    .or_else(|| entry.as_ref().and_then(|e| e.preview.clone()));
                match diff {
                    Some(Preview::Diff {
                        path,
                        unified,
                        added,
                        removed,
                    }) => {
                        let state = if pending_preview.is_some() {
                            "pending"
                        } else {
                            "applied"
                        };
                        (
                            format!("{path}  +{added} −{removed}  {state}"),
                            diff_view(&unified),
                        )
                    }
                    _ => (
                        "no changes yet".into(),
                        muted("Edits appear here as diffs, before you approve them."),
                    ),
                }
            }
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
        v_flex()
            .w(px(440.))
            .h_full()
            .flex_none()
            .bg(t.s1)
            .border_l_1()
            .border_color(t.line)
            .child(
                h_flex()
                    .h(px(44.))
                    .flex_none()
                    .px(px(12.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(t.line)
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.tab.title()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(t.dim)
                            .child(head),
                    )
                    .child(
                        Button::new("panel-close")
                            .ghost()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.panel_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("viewer-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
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

fn diff_view(unified: &str) -> AnyElement {
    let t = tokens();
    let add_bg: Hsla = t.add_bg;
    let add_fg: Hsla = t.add_fg;
    let del_bg: Hsla = t.del_bg;
    let del_fg: Hsla = t.del_fg;
    let hunk: Hsla = t.purple;
    let (mut old, mut new) = (0usize, 0usize);
    let mut rows = Vec::new();
    for l in unified.lines() {
        if l.starts_with("---") || l.starts_with("+++") {
            continue;
        }
        if let Some(rest) = l.strip_prefix("@@") {
            let nums: Vec<usize> = rest
                .split(|c: char| !c.is_ascii_digit())
                .filter_map(|s| s.parse().ok())
                .collect();
            old = nums.first().copied().unwrap_or(1);
            new = nums.get(2).copied().or(nums.get(1).copied()).unwrap_or(1);
            rows.push(
                div()
                    .px(px(12.))
                    .text_color(hunk)
                    .child(l.to_string())
                    .into_any_element(),
            );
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
            .child(
                div()
                    .w(px(40.))
                    .flex_none()
                    .pr(px(8.))
                    .text_right()
                    .text_color(t.dim)
                    .child(num.to_string()),
            )
            .child(div().w(px(16.)).flex_none().text_color(fg).child(mark))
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
        .font_family(MONO_FONT)
        .text_size(px(12.))
        .children(rows)
        .into_any_element()
}

impl Render for AgentView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let mut tl = v_flex().gap(px(10.)).px(px(22.)).py(px(8.));
        if !loaded {
            tl = tl.child(div().text_color(t.dim).child("Loading the conversation…"));
        }
        for (i, item) in items.iter().enumerate() {
            tl = tl.child(match item {
                Item::User(text) => h_flex()
                    .child(
                        div()
                            .max_w(px(560.))
                            .px(px(14.))
                            .py(px(10.))
                            .rounded(px(12.))
                            .bg(t.s4)
                            .border_1()
                            .border_color(t.line2)
                            .child(text.clone()),
                    )
                    .into_any_element(),
                Item::Images(paths) => h_flex()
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
                    .max_w(px(680.))
                    .child(
                        TextView::markdown(
                            SharedString::from(format!("md-{}-{i}", self.id)),
                            text.clone(),
                        )
                        .selectable(true),
                    )
                    .into_any_element(),
                Item::Tool(e) if e.name == "task" => self.sub_card(e, cx),
                Item::Tool(e) => self.tool_row(e, cx),
                Item::Notice { error, text } => div()
                    .text_size(px(12.5))
                    .text_color(if *error { t.red } else { t.muted })
                    .child(text.clone())
                    .into_any_element(),
            });
        }
        if let Some(card) = self.trust_card(cx) {
            tl = tl.child(card);
        }
        if let Some(card) = self.plan_card(cx) {
            tl = tl.child(card);
        }
        if let Some(card) = self.approval_card(cx) {
            tl = tl.child(card);
        }
        if let Some(q) = &self.question {
            tl = tl.child(q.clone());
        }
        if info.status == AgentStatus::Running {
            tl = tl.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.dim)
                    .child("working…"),
            );
        }
        let active = info.status.is_active();
        let header = h_flex()
            .px(px(18.))
            .pt(px(14.))
            .pb(px(10.))
            .gap(px(10.))
            .child(ui::dot(status_of(info.status)))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(status_of(info.status).color(&t))
                    .child(status_label(info.status)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(info.title.clone()),
            )
            .children((!active && info.context_tokens > 0).then(|| {
                let id = self.id.clone();
                Button::new("compact-agent")
                    .ghost()
                    .label("Compact")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = id.clone();
                        this.store.update(cx, |s, cx| s.compact(&id, cx));
                    }))
            }))
            .child(if active {
                Button::new("stop-agent")
                    .icon(IconName::Square)
                    .label("Stop")
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                    .into_any_element()
            } else {
                let id = self.id.clone();
                Button::new("archive-agent")
                    .label("Archive")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = id.clone();
                        this.store.update(cx, |s, cx| s.archive(&id, cx));
                    }))
                    .into_any_element()
            });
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
        let chips = (!self.attachments.is_empty()).then(|| {
            h_flex()
                .gap(px(6.))
                .px(px(10.))
                .pt(px(8.))
                .flex_wrap()
                .children(self.attachments.iter().enumerate().map(|(n, p)| {
                    let name = p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("image")
                        .to_string();
                    // Clipboard images are stored under a hash name.
                    let hashed = p
                        .parent()
                        .and_then(|d| d.file_name())
                        .is_some_and(|d| d == "images")
                        && p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| {
                            s.len() == 32 && s.chars().all(|c| c.is_ascii_hexdigit())
                        });
                    let name = if hashed {
                        "Pasted image".to_string()
                    } else {
                        name
                    };
                    h_flex()
                        .gap(px(6.))
                        .items_center()
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .bg(t.s4)
                        .child(if is_image_file(p) {
                            gpui_kit::img(p.clone())
                                .w(px(36.))
                                .h(px(36.))
                                .object_fit(gpui_kit::ObjectFit::Cover)
                                .into_any_element()
                        } else {
                            div()
                                .size(px(36.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .bg(t.s3)
                                .child(
                                    Icon::new(IconName::FileText)
                                        .size(px(18.))
                                        .text_color(t.muted),
                                )
                                .into_any_element()
                        })
                        .child(div().text_size(px(12.)).child(name))
                        .child(
                            Button::new(SharedString::from(format!("rm-img-{n}")))
                                .ghost()
                                .label("×")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if n < this.attachments.len() {
                                        this.attachments.remove(n);
                                    }
                                    cx.notify();
                                })),
                        )
                }))
        });
        let current_mode = info.mode.clone();
        let mode_menu = self.mode_menu.then(|| {
            let mut m = v_flex()
                .id("mode-menu")
                .absolute()
                .bottom(px(46.))
                .left(px(40.))
                .w(px(300.))
                .p(px(6.))
                .gap(px(2.))
                .rounded(px(10.))
                .bg(t.s2)
                .border_1()
                .border_color(t.line2)
                .shadow_lg()
                .occlude()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.mode_menu = false;
                    cx.notify();
                }))
                .child(ui::section_inline("Permission mode").px(px(8.)).py(px(4.)));
            for (id, label, about) in
                pigeon_core::Mode::ALL.map(|m| (m.label(), m.title(), m.about()))
            {
                let on = id == current_mode;
                m = m.child(
                    h_flex()
                        .id(SharedString::from(format!("mode-{id}")))
                        .gap(px(10.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .bg(if on { t.s4 } else { t.s2 })
                        .hover(|s| s.bg(t.s3))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.mode_menu = false;
                            let aid = this.id.clone();
                            this.store
                                .update(cx, |s, cx| s.set_agent_mode(&aid, id, cx));
                            cx.notify();
                        }))
                        .child(
                            v_flex()
                                .flex_1()
                                .child(div().font_weight(FontWeight::MEDIUM).child(label))
                                .child(div().text_size(px(11.5)).text_color(t.dim).child(about)),
                        )
                        .children(
                            on.then(|| Icon::new(IconName::Check).size(px(14.)).text_color(t.text)),
                        ),
                );
            }
            m
        });
        let composer = v_flex()
            .id("composer")
            .relative()
            .mx(px(18.))
            .mb(px(14.))
            .mt(px(6.))
            .rounded(px(10.))
            .border_1()
            .border_color(t.line2)
            .bg(t.s2)
            .drag_over::<gpui_kit::ExternalPaths>(move |s, _, _, _| s.border_color(t.blue))
            .on_drop(cx.listener(|this, paths: &gpui_kit::ExternalPaths, _, cx| {
                let p: Vec<_> = paths.paths().to_vec();
                this.attach_paths(&p, cx);
            }))
            // Ctrl/Cmd+V is the text box's Paste action: take images first, leave text to it.
            .capture_action(
                cx.listener(|this, _: &gpui_kit::base::input::Paste, _, cx| {
                    if this.paste_image(cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .children(chips)
            .child(
                div().p(px(6.)).child(
                    Textarea::new(&self.composer)
                        .bordered(false)
                        .aria_label("Message to the session"),
                ),
            )
            .child(
                h_flex()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(7.))
                    .border_t_1()
                    .border_color(t.line)
                    .child(
                        Button::new("attach")
                            .ghost()
                            .icon(IconName::Plus)
                            .tooltip("Attach images or files")
                            .on_click(cx.listener(|this, _, _, cx| this.pick_images(cx))),
                    )
                    .child(
                        chip(
                            "mode-chip",
                            &mode_label(&info.mode),
                            Some(IconName::ChevronUp),
                        )
                        .tooltip(|w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(
                                "Permission mode: what this session may do without asking",
                            )
                            .build(w, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mode_menu = !this.mode_menu;
                            cx.notify();
                        })),
                    )
                    .child(div().flex_1())
                    .child(div().text_size(px(12.)).text_color(t.dim).child(if active {
                        "Sent after the current step"
                    } else {
                        ""
                    }))
                    .child(
                        chip(
                            "model-chip",
                            &pigeon_core::model_name(&info.model),
                            Some(IconName::ChevronUp),
                        )
                        .tooltip({
                            let id = info.model.clone();
                            move |w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(format!(
                                    "Model: {id} (Ctrl M to change)"
                                ))
                                .build(w, cx)
                            }
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            // From the focused composer the action reaches the shell.
                            this.focus_composer(window, cx);
                            window.dispatch_action(Box::new(crate::views::shell::PickModel), cx);
                        })),
                    )
                    .child(
                        Button::new("send")
                            .primary()
                            .label("Send")
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            );
        h_flex()
            .size_full()
            .min_h_0()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(t.canvas)
                    .child(header)
                    .children(computer_banner)
                    .child(
                        div()
                            .id("timeline")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .child(tl),
                    )
                    .child(
                        composer
                            .children(mode_menu.map(|m| gpui_kit::deferred(m).with_priority(1))),
                    ),
            )
            .children(self.panel_open.then(|| self.viewer(cx)))
            .child(self.rail(cx))
            .into_any_element()
    }
}

/// Is this file an image (by its first bytes)?
fn is_image_file(p: &std::path::Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 32];
    std::fs::File::open(p)
        .and_then(|mut f| f.read(&mut head))
        .is_ok_and(|n| pigeon_core::image::is_image(&head[..n]))
}

/// `explore · Find the layout` → ("explore", "Find the layout").
fn sub_kind(summary: &str) -> (String, String) {
    match summary.split_once(" · ") {
        Some((k, d)) if !k.contains(' ') => (k.to_string(), d.to_string()),
        _ => ("sub-agent".to_string(), summary.to_string()),
    }
}

/// Rail icon for a sub-agent: a magnifier for explore, a map for plan.
fn sub_icon(summary: &str) -> IconName {
    match sub_kind(summary).0.as_str() {
        "explore" => IconName::Search,
        "plan" => IconName::Map,
        _ => IconName::Bot,
    }
}

/// The small caption under a rail icon.
fn rail_label(text: &str, on: bool) -> gpui_kit::Div {
    let t = tokens();
    div()
        .text_size(px(9.5))
        .line_height(px(11.))
        .text_color(if on { t.text } else { t.dim })
        .whitespace_nowrap()
        .child(text.to_string())
}

/// A small clickable pill in the composer footer.
fn chip(id: &str, label: &str, icon: Option<IconName>) -> gpui_kit::Stateful<gpui_kit::Div> {
    let t = tokens();
    h_flex()
        .id(SharedString::from(id.to_string()))
        .gap(px(5.))
        .px(px(9.))
        .py(px(3.))
        .rounded_full()
        .border_1()
        .border_color(t.line2)
        .text_size(px(12.))
        .text_color(t.muted)
        .cursor_pointer()
        .hover(|s| s.bg(t.s3).text_color(t.text))
        .child(label.to_string())
        .children(icon.map(|i| Icon::new(i).size(px(11.)).text_color(t.dim)))
}
