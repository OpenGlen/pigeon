//! The message box: text, attachments, permission mode, model, and the list of
//! skills that opens above it. Sessions and the start screen share it.

use std::path::PathBuf;

use gpui_kit::StyledImage;
use gpui_kit::base::input::{Escape, MoveDown, MoveUp, Paste};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, EventEmitter, Focusable, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div,
};
use pigeon_core::skills::SkillEntry;

use crate::state::Store;
use crate::theme::{px, tokens};
use crate::ui;
use crate::views::board::mode_label;

/// Where the message goes.
pub enum Target {
    Session(String),
    /// A session that doesn't exist yet.
    Start,
}

pub enum ComposerEvent {
    Send { text: String, images: Vec<PathBuf> },
}

pub struct Composer {
    store: Entity<Store>,
    target: Target,
    input: Entity<TextareaState>,
    /// Files attached to the message being written.
    attachments: Vec<PathBuf>,
    mode_menu: bool,
    /// For a new session: its project, and what was chosen for it.
    project: String,
    pub mode: Option<String>,
    pub model: Option<String>,
    /// The highlighted skill.
    selected: usize,
    /// The text whose skills list was closed with Escape.
    dismissed: String,
    /// The project whose skills were read for this message.
    skills_of: Option<String>,
}

impl EventEmitter<ComposerEvent> for Composer {}

/// What to look for among the skills while `text` is typed: all of them for `/`
/// and `/skills`, names with that part for `/name`. None: no list.
fn skill_query(text: &str) -> Option<&str> {
    let q = text.strip_prefix('/')?;
    if q.contains(char::is_whitespace) || q.contains('/') {
        return None;
    }
    Some(if q == "skills" { "" } else { q })
}

/// The skills listed for `text`, best first.
fn skill_matches<'a>(skills: &'a [SkillEntry], text: &str) -> Vec<&'a SkillEntry> {
    let Some(q) = skill_query(text).map(str::to_lowercase) else {
        return Vec::new();
    };
    let mut v: Vec<_> = skills
        .iter()
        .filter(|k| k.enabled && k.name.to_lowercase().contains(&q))
        .collect();
    v.sort_by_key(|k| !k.name.to_lowercase().starts_with(&q));
    v
}

impl Composer {
    pub fn new(
        store: Entity<Store>,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = match target {
            Target::Session(_) => "Reply, or add something for the next step",
            Target::Start => "Describe a task, or type / for skills",
        };
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(placeholder)
                .auto_grow(1, 8)
                .submit_on_enter(true)
        });
        cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { shift: false, .. } => this.enter(window, cx),
                InputEvent::Change => this.typed(cx),
                _ => {}
            },
        )
        .detach();
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            target,
            input,
            attachments: Vec::new(),
            mode_menu: false,
            project: String::new(),
            mode: None,
            model: None,
            selected: 0,
            dismissed: String::new(),
            skills_of: None,
        }
    }

    #[cfg(test)]
    pub fn open_mode_menu(&mut self) {
        self.mode_menu = true;
    }

    #[cfg(test)]
    pub fn set_attachments(&mut self, paths: Vec<PathBuf>) {
        self.attachments = paths;
    }

    /// The project a new session starts in.
    pub fn set_project(&mut self, project: String) {
        self.project = project;
    }

    fn project(&self, cx: &Context<Self>) -> String {
        match &self.target {
            Target::Session(id) => self
                .store
                .read(cx)
                .agent(id)
                .map(|a| a.project.clone())
                .unwrap_or_default(),
            Target::Start => self.project.clone(),
        }
    }

    pub fn text(&self, cx: &gpui_kit::App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Start the message with `text` (e.g. `/skill `) and focus it.
    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = text.to_string();
        self.input
            .update(cx, |s, cx| s.set_value(value, window, cx));
        self.typed(cx);
        self.focus(window, cx);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let fh = self.input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    }

    pub fn is_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        self.selected = 0;
        if text != self.dismissed {
            self.dismissed.clear();
        }
        if skill_query(&text).is_none() {
            self.skills_of = None;
        } else {
            let p = self.project(cx);
            if self.skills_of.as_ref() != Some(&p) {
                self.skills_of = Some(p.clone());
                self.store.update(cx, |s, cx| s.refresh_skills(Some(p), cx));
            }
        }
        cx.notify();
    }

    /// The names in the skills list (empty: it is closed).
    fn listed(&self, cx: &Context<Self>) -> Vec<String> {
        let text = self.text(cx);
        if !self.dismissed.is_empty() && self.dismissed == text {
            return Vec::new();
        }
        skill_matches(&self.store.read(cx).skills, &text)
            .iter()
            .map(|k| k.name.clone())
            .collect()
    }

    fn step(&mut self, d: isize, cx: &mut Context<Self>) {
        let n = self.listed(cx).len() as isize;
        if n > 0 {
            self.selected = (self.selected as isize + d).rem_euclid(n) as usize;
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let names = self.listed(cx);
        // A name typed in full is sent, not completed.
        let exact = names.iter().any(|n| text.strip_prefix('/') == Some(n));
        match names.get(self.selected) {
            Some(n) if !exact => self.set_text(&format!("/{n} "), window, cx),
            _ => self.send(window, cx),
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut text = self.text(cx);
        if text.trim().is_empty() && self.attachments.is_empty() {
            return;
        }
        if text.trim() == "/skills" {
            self.store.update(cx, |s, cx| {
                s.toast("This project has no skills switched on.", cx)
            });
            return;
        }
        // Don't lose the message when there is nobody to send it to.
        if self.store.read(cx).conn != crate::state::Conn::Connected {
            self.store.update(cx, |s, cx| {
                s.toast("Not connected to the session service yet.", cx)
            });
            return;
        }
        // `# note` saves a project memory instead of sending a message.
        if let Some(note) = text.trim_start().strip_prefix('#')
            && !note.starts_with('#')
            && !note.trim().is_empty()
            && self.attachments.is_empty()
        {
            let (project, note) = (self.project(cx), note.trim().to_string());
            self.store
                .update(cx, |s, cx| s.add_memory(&project, &note, cx));
            self.clear(window, cx);
            return;
        }
        // Images go as images; other files' text goes in the message (small
        // text files) or their path does (documents, binaries, large files).
        let (images, files): (Vec<_>, Vec<_>) = self
            .attachments
            .iter()
            .cloned()
            .partition(|p| is_image_file(p));
        for f in files {
            let shown = f.display().to_string();
            match std::fs::metadata(&f).ok().filter(|m| m.len() <= 100_000).and_then(|_| std::fs::read_to_string(&f).ok()) {
                Some(content) => text.push_str(&format!("\n\n<file path=\"{shown}\">\n{content}\n</file>")),
                None => text.push_str(&format!(
                    "\n\n<file path=\"{shown}\">(attached; not included here because it is binary or larger than 100 KB: read it from this path)</file>"
                )),
            }
        }
        // The start screen keeps the text until its session exists.
        if let Target::Session(_) = self.target {
            self.clear(window, cx);
        }
        text.truncate(text.trim_end().len());
        cx.emit(ComposerEvent::Send { text, images });
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.attachments.clear();
        self.input.update(cx, |s, cx| s.set_value("", window, cx));
        self.typed(cx);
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

    fn chips(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = tokens();
        (!self.attachments.is_empty())
            .then(|| {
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
            })
            .map(|c| c.into_any_element())
    }

    fn mode_list(&self, current_mode: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let mut m = v_flex()
            .id("mode-menu")
            .absolute()
            .bottom(px(44.))
            .left(px(36.))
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
        for (id, label, about) in pigeon_core::Mode::ALL.map(|m| (m.label(), m.title(), m.about()))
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
                        match &this.target {
                            Target::Session(a) => {
                                let a = a.clone();
                                this.store.update(cx, |s, cx| s.set_agent_mode(&a, id, cx));
                            }
                            Target::Start => this.mode = Some(id.to_string()),
                        }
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
        m.into_any_element()
    }

    fn skills_list(&self, names: &[String], cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let store = self.store.read(cx);
        let sel = self.selected.min(names.len().saturating_sub(1));
        // Eight rows, moving with the highlighted one.
        let from = sel.saturating_sub(7);
        let mut rows = v_flex().gap(px(1.));
        for (i, n) in names.iter().enumerate().skip(from).take(8) {
            let about = store
                .skills
                .iter()
                .find(|k| &k.name == n)
                .map(|k| k.description.clone())
                .unwrap_or_default();
            let name = n.clone();
            let on = i == sel;
            rows = rows.child(
                h_flex()
                    .id(SharedString::from(format!("skill-{n}")))
                    .gap(px(16.))
                    .h(px(36.))
                    .px(px(12.))
                    .rounded(px(9.))
                    .cursor_pointer()
                    .bg(if on { t.s4 } else { t.s2 })
                    .hover(|s| s.bg(t.s4))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_text(&format!("/{name} "), window, cx)
                    }))
                    .child(
                        div()
                            .w(px(150.))
                            .flex_none()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(n.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.muted)
                            .child(about.lines().next().unwrap_or("").to_string()),
                    )
                    .children(on.then(|| {
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .child("Enter")
                    })),
            );
        }
        let where_ = crate::views::board::project_name(&self.project(cx));
        let count = if names.len() > 8 {
            format!(" · {}", names.len())
        } else {
            String::new()
        };
        v_flex()
            .p(px(7.))
            .rounded(px(16.))
            .border_1()
            .border_color(t.line2)
            .bg(t.s2)
            .child(
                h_flex()
                    .px(px(12.))
                    .pt(px(6.))
                    .pb(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Skills in {where_}{count}")),
                    )
                    .child(
                        div()
                            .id("skills-settings")
                            .cursor_pointer()
                            .text_color(t.muted)
                            .hover(|s| s.text_color(t.text))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.focus(window, cx);
                                window.dispatch_action(Box::new(crate::views::shell::GoSkills), cx);
                            }))
                            .child("Switch on or off…"),
                    ),
            )
            .child(rows)
            .into_any_element()
    }
}

/// A quiet button in the box's footer: a label and a small arrow.
fn choice(
    id: &'static str,
    label: String,
    color: gpui_kit::Hsla,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let t = tokens();
    h_flex()
        .id(id)
        .gap(px(5.))
        .h(px(30.))
        .px(px(8.))
        .rounded(px(8.))
        .cursor_pointer()
        .text_color(color)
        .hover(|s| s.bg(t.s4))
        .child(label)
        .child(Icon::new(IconName::ChevronDown).size(px(12.)))
}

impl Render for Composer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let store = self.store.read(cx);
        let settings = store.settings.as_ref();
        let (mode, model) = match &self.target {
            Target::Session(id) => store
                .agent(id)
                .map(|a| (a.mode.clone(), a.model.clone()))
                .unwrap_or_default(),
            Target::Start => (
                self.mode
                    .clone()
                    .or_else(|| settings.and_then(|s| s.mode.clone()))
                    .unwrap_or_else(|| "default".into()),
                self.model
                    .clone()
                    .or_else(|| settings.and_then(|s| s.model.clone()))
                    .unwrap_or_default(),
            ),
        };
        let model_name = if model.is_empty() {
            "Automatic model".to_string()
        } else {
            pigeon_core::model_name(&model)
        };
        // Modes that act without asking stand out.
        let mode_color = match mode.as_str() {
            "auto" => t.blue,
            "bypass" => t.red,
            _ => t.muted,
        };
        let names = self.listed(cx);
        let list = (!names.is_empty()).then(|| self.skills_list(&names, cx));
        let menu = self.mode_menu.then(|| self.mode_list(&mode, cx));
        let chips = self.chips(cx);
        let send_bg = t.text;
        v_flex().w_full().gap(px(8.)).children(list).child(
            v_flex()
                .id("composer")
                .relative()
                .rounded(px(16.))
                .border_1()
                .border_color(t.line2)
                .bg(t.s2)
                .drag_over::<gpui_kit::ExternalPaths>(move |s, _, _, _| s.border_color(t.blue))
                .on_drop(cx.listener(|this, paths: &gpui_kit::ExternalPaths, _, cx| {
                    let p: Vec<_> = paths.paths().to_vec();
                    this.attach_paths(&p, cx);
                }))
                // Ctrl/Cmd+V is the text box's Paste action: take images first, leave text to it.
                .capture_action(cx.listener(|this, _: &Paste, _, cx| {
                    if this.paste_image(cx) {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(-1, cx)))
                .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(1, cx)))
                .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                    if !this.listed(cx).is_empty() {
                        this.dismissed = this.text(cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .children(chips)
                .child(
                    div().px(px(6.)).pt(px(8.)).text_size(px(14.5)).child(
                        Textarea::new(&self.input)
                            .appearance(false)
                            .text_size(px(15.))
                            .aria_label("Message to the session"),
                    ),
                )
                .child(
                    h_flex()
                        .gap(px(2.))
                        .px(px(8.))
                        .pb(px(8.))
                        .child(
                            Button::new("attach")
                                .ghost()
                                .icon(IconName::Plus)
                                .tooltip("Attach images or files")
                                .on_click(cx.listener(|this, _, _, cx| this.pick_images(cx))),
                        )
                        .child(
                            choice("mode-chip", mode_label(&mode), mode_color)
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
                        .child(
                            choice("model-chip", model_name, t.muted)
                                .tooltip(move |w, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(format!(
                                        "Model: {model} (Ctrl M to change)"
                                    ))
                                    .build(w, cx)
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    // From the focused text box the action reaches the shell.
                                    this.focus(window, cx);
                                    window.dispatch_action(
                                        Box::new(crate::views::shell::PickModel),
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            div()
                                .id("send")
                                .ml(px(6.))
                                .size(px(32.))
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(send_bg)
                                .cursor_pointer()
                                .hover(move |s| s.bg(send_bg.opacity(0.85)))
                                .tooltip(|w, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new("Send (Enter)")
                                        .build(w, cx)
                                })
                                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
                                .child(
                                    Icon::new(IconName::ArrowUp)
                                        .size(px(16.))
                                        .text_color(t.canvas),
                                ),
                        ),
                )
                .children(menu.map(|m| gpui_kit::deferred(m).with_priority(1))),
        )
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

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(name: &str, enabled: bool) -> SkillEntry {
        SkillEntry {
            name: name.into(),
            description: String::new(),
            path: PathBuf::new(),
            dir: PathBuf::new(),
            source: pigeon_core::skills::Source::PigeonGlobal,
            enabled,
        }
    }

    #[test]
    fn slash_lists_skills() {
        let all = [
            skill("pre-review", true),
            skill("review", true),
            skill("old", false),
        ];
        let names = |t: &str| {
            skill_matches(&all, t)
                .iter()
                .map(|k| k.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names("/"), ["pre-review", "review"]);
        assert_eq!(names("/skills"), ["pre-review", "review"]);
        assert_eq!(names("/Rev"), ["review", "pre-review"], "best first");
        assert!(names("/old").is_empty(), "switched off");
        assert!(names("/review the diff").is_empty(), "already chosen");
        assert!(names("/usr/bin").is_empty() && names("hi").is_empty());
    }
}
