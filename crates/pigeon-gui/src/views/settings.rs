//! Settings: providers and keys, defaults, permission rules, keyboard, logs and
//! data, plus Skills, Sub-agents, Memory, MCP servers, Hooks and Usage.

use std::collections::HashMap;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::combobox::{Combobox, ComboboxEvent, ComboboxState};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{IconName, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, EventEmitter, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    div,
};

use crate::state::Store;
use crate::theme::{MONO_FONT, px, tokens, zoom};
use crate::ui::{self, Status};
use crate::views::choices::{
    Choice, Choices, Custom, Group, custom_model, custom_url, model_title,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Providers,
    Defaults,
    Appearance,
    Permissions,
    Keyboard,
    Data,
    Skills,
    Subagents,
    Memory,
    Mcp,
    Hooks,
    Usage,
}

impl Section {
    /// The navigation, in groups.
    const GROUPS: [(&'static str, &'static [Section]); 3] = [
        (
            "Settings",
            &[
                Section::Providers,
                Section::Defaults,
                Section::Appearance,
                Section::Permissions,
                Section::Keyboard,
                Section::Data,
            ],
        ),
        (
            "Extend",
            &[
                Section::Skills,
                Section::Subagents,
                Section::Memory,
                Section::Mcp,
                Section::Hooks,
            ],
        ),
        ("Activity", &[Section::Usage]),
    ];
    pub fn title(self) -> &'static str {
        match self {
            Section::Providers => "Providers & keys",
            Section::Defaults => "Defaults",
            Section::Appearance => "Appearance",
            Section::Permissions => "Permissions",
            Section::Keyboard => "Keyboard",
            Section::Data => "Logs & data",
            Section::Skills => "Skills",
            Section::Subagents => "Sub Agents",
            Section::Memory => "Memory",
            Section::Mcp => "MCP servers",
            Section::Hooks => "Hooks",
            Section::Usage => "Usage",
        }
    }
}

/// Settings asks to go back to the sessions.
pub enum SettingsEvent {
    Back,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

pub const SHORTCUTS: &[(&str, &str)] = &[
    ("Ctrl K", "Command palette"),
    (
        "Ctrl M",
        "Change model (session open) or pick the default model",
    ),
    ("Ctrl N", "New session in the current project"),
    ("Ctrl O", "Open a folder (new session there)"),
    ("Ctrl 2", "Approvals"),
    ("Ctrl ,", "Settings"),
    ("Ctrl .", "Stop the open session"),
    ("Ctrl =  /  Ctrl −", "Zoom in / out"),
    ("Ctrl 0", "Reset zoom"),
    ("J / K", "Move through approvals"),
    ("A / D", "Allow once / deny the selected approval"),
    ("Enter / Shift Enter", "Send / new line in the message box"),
    ("Ctrl Q", "Quit"),
];

/// A setting chosen from a dropdown.
struct Field {
    select: Entity<ComboboxState<Choices>>,
    groups: Vec<Group>,
    custom: Option<Custom>,
}

impl Field {
    fn new(
        key: &'static str,
        custom: Option<Custom>,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) -> Self {
        let select = cx.new(|cx| {
            ComboboxState::new(Choices::new(Vec::new(), custom), Vec::new(), window, cx)
                .searchable(true)
        });
        cx.subscribe_in(
            &select,
            window,
            move |this, select, e: &ComboboxEvent<Choices>, window, cx| match e {
                ComboboxEvent::Change(v) => {
                    if let Some(v) = v.first() {
                        let v = v.to_string();
                        this.store.update(cx, |s, cx| s.set_setting(key, v, cx));
                    }
                }
                // Closed: start the next search from the whole list.
                ComboboxEvent::Confirm(_) => select.update(cx, |s, cx| s.set_query("", window, cx)),
            },
        )
        .detach();
        Self {
            select,
            groups: Vec::new(),
            custom,
        }
    }

    /// Show `groups` with `value` chosen. Does nothing while neither changed,
    /// so an open menu isn't disturbed.
    fn sync(
        &mut self,
        groups: Vec<Group>,
        value: &str,
        reset: bool,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) {
        let changed = groups != self.groups;
        if !changed && !reset {
            return;
        }
        let (custom, value) = (self.custom, SharedString::from(value.to_string()));
        self.groups = groups.clone();
        self.select.update(cx, |s, cx| {
            if changed {
                s.set_items(Choices::new(groups, custom), window, cx);
            }
            s.set_selected_values(&[value], window, cx);
            cx.notify();
        });
    }
}

/// The default-model menu: automatic, then every provider's models. A saved
/// model no provider lists comes first, so it's always shown.
fn model_groups(providers: &[pigeon_protocol::ProviderSummary], current: &str) -> Vec<Group> {
    let mut groups = vec![Group::new(
        "Default",
        vec![Choice::new("", "Automatic", "The first local model")],
    )];
    let mut listed = current.is_empty();
    for p in providers {
        let mut items = Vec::new();
        for m in &p.models {
            let value = format!("{}:{m}", p.name);
            listed |= value == current;
            items.push(Choice::new(&value, &model_title(m), m).code());
        }
        groups.push(Group::new(&p.label, items));
    }
    if !listed {
        let (p, m) = current.split_once(':').unwrap_or(("", current));
        groups.insert(
            0,
            Group::new(
                "Current",
                vec![
                    Choice::new(
                        current,
                        &model_title(m),
                        &if p.is_empty() {
                            m.to_string()
                        } else {
                            format!("{p} · {m}")
                        },
                    )
                    .code(),
                ],
            ),
        );
    }
    groups
}

fn mode_groups() -> Vec<Group> {
    vec![Group::new(
        "",
        crate::views::board::MODES
            .iter()
            .map(|(id, label, about)| Choice::new(id, label, about))
            .collect(),
    )]
}

const LOCAL_SEARXNG: &str = "http://localhost:8888";

fn search_groups(current: &str) -> Vec<Group> {
    let mut items = vec![
        Choice::new("", "Off", "Sessions can't search the web"),
        Choice::new(LOCAL_SEARXNG, "SearXNG on this computer", LOCAL_SEARXNG).code(),
    ];
    if !items.iter().any(|c| c.value.as_ref() == current) {
        let host = current.split("://").nth(1).unwrap_or(current);
        items.push(
            Choice::new(
                current,
                &format!("SearXNG at {}", host.trim_end_matches('/')),
                current,
            )
            .code(),
        );
    }
    // Headings are all sized like the first, so it needs one when a typed
    // address adds a second group.
    vec![Group::new("Search with", items)]
}

pub struct SettingsView {
    store: Entity<Store>,
    section: Section,
    keys: HashMap<String, Entity<InputState>>,
    model: Field,
    mode: Field,
    searxng: Field,
    /// The `settings_rev` the dropdowns show.
    shown_rev: Option<u64>,
    idle: Entity<InputState>,
    new_rule: Entity<InputState>,
    loaded_defaults: bool,
    skills: Entity<crate::views::skills::SkillsView>,
    mcp: Entity<crate::views::mcp::McpView>,
    usage: Entity<crate::views::usage::UsageView>,
}

impl SettingsView {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_in(&store, window, |this, store, window, cx| {
            // Fill the idle field once the settings arrive.
            if !this.loaded_defaults
                && let Some(s) = store.read(cx).settings.clone()
            {
                this.loaded_defaults = true;
                let idle = s.idle_minutes.map(|n| n.to_string()).unwrap_or_default();
                this.idle
                    .update(cx, |st, cx| st.set_value(idle, window, cx));
            }
            this.sync_fields(window, cx);
            cx.notify();
        })
        .detach();
        let input = |ph: &str, window: &mut Window, cx: &mut Context<Self>| {
            let ph = ph.to_string();
            cx.new(|cx| InputState::new(window, cx).placeholder(ph))
        };
        let mut this = Self {
            model: Field::new("model", Some(custom_model), window, cx),
            mode: Field::new("mode", None, window, cx),
            searxng: Field::new("searxng_url", Some(custom_url), window, cx),
            shown_rev: None,
            idle: input("10", window, cx),
            new_rule: input(
                "Rule, e.g. shell:cargo test*  or  web_fetch:docs.rs",
                window,
                cx,
            ),
            skills: {
                let st = store.clone();
                cx.new(|cx| crate::views::skills::SkillsView::new(st, window, cx).embedded())
            },
            mcp: {
                let st = store.clone();
                cx.new(|cx| crate::views::mcp::McpView::new(st, cx))
            },
            usage: {
                let st = store.clone();
                cx.new(|cx| crate::views::usage::UsageView::new(st, cx))
            },
            store,
            section: Section::Providers,
            keys: HashMap::new(),
            loaded_defaults: false,
        };
        this.sync_fields(window, cx);
        this
    }

    /// Put the saved settings and the providers' models into the dropdowns.
    fn sync_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let Some(s) = store.settings.clone() else {
            return;
        };
        let reset = self.shown_rev != Some(store.settings_rev);
        self.shown_rev = Some(store.settings_rev);
        let model = s.model.unwrap_or_default();
        // Claude Code's spellings are accepted in the file too.
        let mode = s
            .mode
            .and_then(|m| m.parse::<pigeon_core::Mode>().ok())
            .unwrap_or_default()
            .label();
        let url = s.searxng_url.unwrap_or_default();
        let models = model_groups(&store.providers, &model);
        self.model.sync(models, &model, reset, window, cx);
        self.mode.sync(mode_groups(), mode, reset, window, cx);
        self.searxng
            .sync(search_groups(&url), &url, reset, window, cx);
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.loaded_defaults = false;
        self.store.update(cx, |s, cx| {
            s.refresh_history(cx);
            s.refresh_settings(cx);
        });
    }

    pub fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        match section {
            Section::Skills | Section::Subagents | Section::Memory => {
                self.skills.update(cx, |v, cx| {
                    v.set_tab(section, cx);
                    v.refresh(cx);
                });
            }
            Section::Mcp => self.mcp.update(cx, |v, cx| v.refresh(cx)),
            Section::Usage => self.usage.update(cx, |v, cx| v.refresh(cx)),
            _ => {}
        }
        cx.notify();
    }

    /// Hooks from Pigeon's config (and Claude Code's when imported), read here.
    fn hooks(&self) -> AnyElement {
        let t = tokens();
        let mut col = v_flex().gap(px(12.)).child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("Hooks"),
        );
        col = col.child(div().text_color(t.muted).text_size(px(13.)).child(
            "Your commands that run on session events (Claude Code's format). Add them as [[hooks.<Event>]] in the config file; a project's own hooks run after `pigeon hooks trust` in it.",
        ));
        let Ok(dirs) = pigeon_config::Dirs::detect() else {
            return col.into_any_element();
        };
        let home = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        let import = pigeon_config::load(&dirs, &home)
            .map(|l| l.config.hooks.import_claude.unwrap_or(false))
            .unwrap_or(false);
        let set = pigeon_hooks::HookSet::load(&dirs, &home, import);
        if set.entries.is_empty() {
            col = col.child(
                div()
                    .text_color(t.dim)
                    .child(format!("No hooks in {}.", dirs.config_file().display())),
            );
        }
        for e in &set.entries {
            col = col.child(
                v_flex()
                    .gap(px(4.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(t.s2)
                    .border_1()
                    .border_color(t.line)
                    .child(
                        h_flex()
                            .gap(px(10.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(e.event.clone()),
                            )
                            .child(ui::tag(e.matcher.clone().unwrap_or_else(|| "all".into()))),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .child(e.command.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.dim)
                            .child(e.source.path().display().to_string()),
                    ),
            );
        }
        col = col.child(div().text_color(t.dim).text_size(px(12.)).child(if import {
            "Claude Code's settings.json hooks are included ([hooks] import_claude = true)."
        } else {
            "Claude Code's settings.json hooks are not used; set [hooks] import_claude = true to include them."
        }));
        col.into_any_element()
    }

    fn key_input(
        &mut self,
        provider: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(e) = self.keys.get(provider) {
            return e.clone();
        }
        let e = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Paste an API key")
        });
        self.keys.insert(provider.to_string(), e.clone());
        e
    }

    fn heading(title: &str, sub: &str) -> impl IntoElement {
        let t = tokens();
        v_flex()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.muted)
                    .child(sub.to_string()),
            )
    }

    fn row(label: &str, body: impl IntoElement) -> impl IntoElement {
        let t = tokens();
        h_flex()
            .gap(px(14.))
            .py(px(8.))
            .border_b_1()
            .border_color(t.line)
            .child(
                div()
                    .w(px(150.))
                    .flex_none()
                    .text_color(t.muted)
                    .child(label.to_string()),
            )
            .child(div().flex_1().min_w_0().child(body))
    }

    fn providers(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let store = self.store.read(cx);
        let (providers, loading) = (store.providers.clone(), store.providers_loading);
        let mut col = v_flex().gap(px(12.)).child(
            h_flex()
                .child(Self::heading(
                    "Providers & keys",
                    "Keys are stored in the system keychain. Environment variables such as DASHSCOPE_API_KEY take priority.",
                ))
                .child(div().flex_1())
                .child(
                    Button::new("test-providers")
                        .icon(IconName::RefreshCw)
                        .label(if loading { "Checking…" } else { "Test connections" })
                        .on_click(cx.listener(|this, _, _, cx| this.store.update(cx, |s, cx| s.refresh_providers(cx)))),
                ),
        );
        if providers.is_empty() {
            col = col.child(div().text_color(t.dim).child(if loading {
                "Checking providers…"
            } else {
                "No providers loaded yet."
            }));
        }
        for p in providers {
            let (status, text) = match (&p.error, p.needs_key && p.key.is_none()) {
                (_, true) => (Status::Idle, "No key".to_string()),
                (Some(e), _) => (
                    Status::Stopped,
                    e.lines().next().unwrap_or("").chars().take(80).collect(),
                ),
                (None, _) => (
                    Status::Done,
                    format!("Connected · {} models", p.models.len()),
                ),
            };
            let mut card = v_flex()
                .p(px(14.))
                .gap(px(8.))
                .rounded(px(10.))
                .bg(t.s2)
                .border_1()
                .border_color(t.line)
                .child(
                    h_flex()
                        .gap(px(10.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(p.label.clone()),
                        )
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.5))
                                .text_color(t.dim)
                                .child(p.name.clone()),
                        )
                        .child(div().flex_1())
                        .child(ui::dot(status))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(status.color(&t))
                                .child(text),
                        ),
                )
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(t.dim)
                        .child(p.base_url.clone()),
                );
            if p.needs_key {
                let input = self.key_input(&p.name, window, cx);
                let (save_name, rm_name, inp) = (p.name.clone(), p.name.clone(), input.clone());
                card = card.child(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .w(px(150.))
                                .text_size(px(12.5))
                                .text_color(t.muted)
                                .child(match &p.key {
                                    Some(src) => format!("Key: {src}"),
                                    None => "Key: not set".into(),
                                }),
                        )
                        .child(
                            div().flex_1().child(
                                Input::new(&input)
                                    .mask_toggle()
                                    .aria_label(format!("{} API key", p.label)),
                            ),
                        )
                        .child(
                            Button::new(SharedString::from(format!("save-key-{}", p.name)))
                                .primary()
                                .label("Save")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let key = inp.read(cx).value().trim().to_string();
                                    if key.is_empty() {
                                        return;
                                    }
                                    inp.update(cx, |s, cx| s.set_value("", window, cx));
                                    let name = save_name.clone();
                                    this.store.update(cx, |s, cx| s.set_key(&name, key, cx));
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("rm-key-{}", p.name)))
                                .ghost()
                                .label("Remove")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let name = rm_name.clone();
                                    this.store.update(cx, |s, cx| s.remove_key(&name, cx));
                                })),
                        ),
                );
            }
            if !p.models.is_empty() {
                let sample: Vec<String> = p.models.iter().take(6).cloned().collect();
                let more = p.models.len().saturating_sub(sample.len());
                card = card.child(div().text_size(px(12.)).text_color(t.muted).child(format!(
                    "{}{}",
                    sample.join(", "),
                    if more > 0 {
                        format!(" and {more} more")
                    } else {
                        String::new()
                    }
                )));
            }
            col = col.child(card);
        }
        col.into_any_element()
    }

    /// A setting: its name and what it does on the left, the control on the right.
    fn setting(
        label: &str,
        about: &str,
        caution: bool,
        control: impl IntoElement,
    ) -> gpui_kit::Div {
        let t = tokens();
        h_flex()
            .gap(px(24.))
            .py(px(14.))
            .border_b_1()
            .border_color(t.line)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(label.to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(if caution { t.yellow } else { t.muted })
                            .child(about.to_string()),
                    ),
            )
            .child(div().w(px(440.)).flex_none().child(control))
    }

    /// What the dropdowns show: (model, mode, web search).
    #[cfg(test)]
    pub fn shown(&self, cx: &gpui_kit::App) -> [Option<SharedString>; 3] {
        [&self.model, &self.mode, &self.searxng].map(|f| f.select.read(cx).selected_value())
    }

    fn defaults(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let loading = store.settings.is_none();
        let bypass = store
            .settings
            .as_ref()
            .and_then(|s| s.mode.as_deref())
            .is_some_and(|m| m == "bypass");
        let no_match = if store.providers_loading {
            "Loading models…"
        } else {
            "No model found. Type provider:model to use one that isn't listed."
        };
        let menu = |f: &Field, search: &'static str, none: &'static str| {
            Combobox::new(&f.select)
                .placeholder(if loading { "Loading…" } else { "Choose…" })
                .search_placeholder(search)
                .disabled(loading)
                .empty(move |_, _| {
                    div()
                        .p(px(14.))
                        .text_size(px(12.5))
                        .text_color(tokens().dim)
                        .child(none)
                })
        };
        v_flex()
            .child(Self::heading(
                "Defaults",
                "What new sessions start with. Changes are saved as you make them.",
            ))
            .child(Self::setting(
                "Model",
                "Answers and does the work",
                false,
                menu(
                    &self.model,
                    "Search models, or type provider:model",
                    no_match,
                ),
            ))
            .child(Self::setting(
                "Permission mode",
                if bypass {
                    "New sessions edit files and run any command without asking"
                } else {
                    "What sessions may do without asking you"
                },
                bypass,
                menu(&self.mode, "Search modes", "No mode found."),
            ))
            .child(Self::setting(
                "Web search",
                "Where sessions search, using a SearXNG server",
                false,
                menu(
                    &self.searxng,
                    "Search, or type an address (http://…)",
                    "Type a full address, such as http://localhost:8888.",
                ),
            ))
            .into_any_element()
    }

    fn appearance(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let current = crate::theme::theme_id();
        let mut themes = h_flex().gap(px(8.)).flex_wrap();
        for (id, name) in crate::theme::THEMES {
            let on = *id == current;
            let id = id.to_string();
            let b = Button::new(SharedString::from(format!("theme-{id}")))
                .label(*name)
                .on_click(cx.listener(move |this, _, window, cx| {
                    apply_theme(&this.store, &id, window, cx);
                }));
            themes = themes.child(if on { b.primary() } else { b });
        }
        let notify = crate::prefs::notifications();
        v_flex()
            .gap(px(12.))
            .child(Self::heading(
                "Appearance",
                "The theme is shared with the terminal app (`theme` in config.toml).",
            ))
            .child(Self::row("Theme", themes))
            .child(Self::row(
                "Zoom",
                h_flex()
                    .gap(px(8.))
                    .child(div().w(px(56.)).child(format!("{:.0}%", zoom() * 100.)))
                    .child(Button::new("zoom-out").label("−").on_click(cx.listener(
                        |_, _, window, cx| crate::theme::set_zoom(zoom() - 0.1, window, cx),
                    )))
                    .child(Button::new("zoom-in").label("+").on_click(cx.listener(
                        |_, _, window, cx| crate::theme::set_zoom(zoom() + 0.1, window, cx),
                    )))
                    .child(Button::new("zoom-reset").ghost().label("Reset").on_click(
                        cx.listener(|_, _, window, cx| crate::theme::set_zoom(1.0, window, cx)),
                    ))
                    .child(
                        div()
                            .text_color(t.dim)
                            .text_size(px(12.))
                            .child("Ctrl = / Ctrl − / Ctrl 0"),
                    ),
            ))
            .child(Self::row(
                "Notifications",
                h_flex()
                    .gap(px(10.))
                    .child(
                        Button::new("toggle-notify")
                            .label(if notify { "On" } else { "Off" })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                crate::prefs::set_notifications(!notify);
                                cx.notify();
                            })),
                    )
                    .child(div().text_color(t.dim).text_size(px(12.)).child(
                        "Tell me when a session needs approval and this window isn't focused.",
                    )),
            ))
            .into_any_element()
    }

    fn permissions(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let store = self.store.read(cx);
        let rules = store.rules.clone();
        let asked = store.summary.asked_often.clone();
        let rule_input = self.new_rule.clone();
        let rule_input2 = self.new_rule.clone();
        let mut col = v_flex()
            .gap(px(12.))
            .child(Self::heading(
                "Permissions",
                "Rules decide what sessions may do without asking. Deny rules win over allow rules.",
            ))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.new_rule).aria_label("New permission rule")),
                    )
                    .child(Button::new("add-allow").label("Allow everywhere").on_click(
                        cx.listener(move |this, _, window, cx| {
                            let r = rule_input.read(cx).value().trim().to_string();
                            if !r.is_empty() {
                                rule_input.update(cx, |s, cx| s.set_value("", window, cx));
                                this.store
                                    .update(cx, |s, cx| s.add_rule("allow", r, None, cx));
                            }
                        }),
                    ))
                    .child(
                        Button::new("add-deny")
                            .danger()
                            .label("Deny everywhere")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let r = rule_input2.read(cx).value().trim().to_string();
                                if !r.is_empty() {
                                    rule_input2.update(cx, |s, cx| s.set_value("", window, cx));
                                    this.store
                                        .update(cx, |s, cx| s.add_rule("deny", r, None, cx));
                                }
                            })),
                    ),
            );
        if !asked.is_empty() {
            col = col.child(ui::section("Asked often (last 7 days)"));
            for a in asked.into_iter().take(8) {
                let rule = format!("{}:{}", a.tool, a.subject);
                let r2 = rule.clone();
                col = col.child(
                    h_flex()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(t.s2)
                        .border_1()
                        .border_color(t.line)
                        .child(ui::dot(Status::Waiting))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .child(rule.clone()),
                        )
                        .child(div().text_size(px(12.)).text_color(t.dim).child(format!(
                            "approved {}× in {} project(s)",
                            a.count, a.projects
                        )))
                        .child(
                            Button::new(SharedString::from(format!("promote-{rule}")))
                                .label("Always allow")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let r = r2.clone();
                                    this.store
                                        .update(cx, |s, cx| s.add_rule("allow", r, None, cx));
                                })),
                        ),
                );
            }
        }
        col = col.child(ui::section("Rules"));
        if rules.is_empty() {
            col = col.child(
                div()
                    .text_color(t.dim)
                    .text_size(px(12.5))
                    .child("No rules yet. Answering \"always allow\" on an approval adds one."),
            );
        }
        let mut table = v_flex().rounded(px(10.)).border_1().border_color(t.line);
        for r in rules {
            let r2 = r.clone();
            let color = if r.effect == "deny" { t.red } else { t.green };
            table = table.child(
                h_flex()
                    .gap(px(12.))
                    .px(px(12.))
                    .py(px(7.))
                    .border_b_1()
                    .border_color(t.line)
                    .text_size(px(12.5))
                    .child(div().w(px(46.)).text_color(color).child(r.effect.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .child(r.rule.clone()),
                    )
                    .child(
                        div()
                            .w(px(160.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(t.dim)
                            .child(if r.scope == "global" {
                                "everywhere".to_string()
                            } else {
                                let proj = std::path::Path::new(&r.file)
                                    .parent()
                                    .and_then(|p| p.parent())
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_default();
                                crate::views::board::project_name(&proj)
                            }),
                    )
                    .child(
                        div()
                            .w(px(80.))
                            .text_color(t.dim)
                            .child(format!("{} uses", r.hits)),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "rm-{}-{}-{}",
                            r.effect, r.rule, r.file
                        )))
                        .ghost()
                        .icon(IconName::Close)
                        .tooltip("Remove this rule")
                        .accessibility_label(format!("Remove rule {}", r.rule))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let r = r2.clone();
                            this.store.update(cx, |s, cx| s.remove_rule(&r, cx));
                        })),
                    ),
            );
        }
        col.child(table).into_any_element()
    }

    fn keyboard(&self) -> AnyElement {
        let mut col = v_flex()
            .gap(px(4.))
            .child(Self::heading("Keyboard", "Shortcuts in Pigeon Desktop."));
        for (k, what) in SHORTCUTS {
            col = col.child(Self::row(what, ui::kbd(*k)));
        }
        col.into_any_element()
    }

    fn data(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.store.read(cx).settings.clone().unwrap_or_default();
        let idle = self.idle.clone();
        let logs = s.logs_dir.clone();
        let mono = |v: String| div().font_family(MONO_FONT).text_size(px(12.)).child(v);
        v_flex()
            .gap(px(12.))
            .child(Self::heading(
                "Logs & data",
                "Where Pigeon keeps things on this computer.",
            ))
            .child(Self::row("Config file", mono(s.config_file)))
            .child(Self::row("Sessions and ledger", mono(s.data_dir)))
            .child(Self::row(
                "Logs",
                h_flex().gap(px(8.)).child(mono(s.logs_dir)).child(
                    Button::new("open-logs")
                        .ghost()
                        .icon(IconName::FolderOpen)
                        .label("Open")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Err(e) = open_path(&logs) {
                                this.store.update(cx, |s, cx| {
                                    s.toast(format!("Could not open the folder: {e}"), cx)
                                });
                            }
                        })),
                ),
            ))
            .child(Self::row(
                "Service idle stop (min)",
                h_flex()
                    .gap(px(8.))
                    .child(
                        div().w(px(120.)).child(
                            Input::new(&self.idle).aria_label("Service idle stop in minutes"),
                        ),
                    )
                    .child(Button::new("save-idle").label("Save").on_click(cx.listener(
                        move |this, _, _, cx| {
                            let v = idle.read(cx).value().trim().to_string();
                            this.store
                                .update(cx, |s, cx| s.set_setting("idle_minutes", v, cx));
                        },
                    ))),
            ))
            .into_any_element()
    }
}

/// Switch theme now and save it to config.toml (the TUI reads the same key).
pub fn apply_theme(store: &Entity<Store>, id: &str, window: &mut Window, cx: &mut gpui_kit::App) {
    crate::theme::set_theme(id, cx);
    let id = id.to_string();
    store.update(cx, |s, cx| s.set_setting("theme", id, cx));
    window.refresh();
}

/// Open a folder in the system file manager.
pub fn open_path(path: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(target_os = "windows")]
    let cmd = "explorer";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let cmd = "xdg-open";
    std::process::Command::new(cmd)
        .arg(path)
        .spawn()
        .map(|_| ())
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let mut nav = v_flex()
            .w(px(240.))
            .flex_none()
            .h_full()
            .p(px(10.))
            .gap(px(2.))
            .bg(t.s1)
            .border_r_1()
            .border_color(t.line)
            .child(
                h_flex()
                    .id("settings-back")
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(7.))
                    .mb(px(8.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_color(t.muted)
                    .hover(|st| st.bg(t.s3))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Back)))
                    .child(gpui_kit::component::Icon::new(IconName::ChevronLeft).size(px(14.)))
                    .child("Back to sessions"),
            );
        for (group, sections) in Section::GROUPS {
            nav = nav.child(ui::section(group));
            for &s in sections {
                let on = s == self.section;
                nav = nav.child(
                    div()
                        .id(SharedString::from(format!("set-{}", s.title())))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .text_color(if on { t.text } else { t.muted })
                        .when_some_bg(on.then_some(t.s4))
                        .hover(|st| st.bg(t.s3))
                        .on_click(cx.listener(move |this, _, _, cx| this.show(s, cx)))
                        .child(s.title()),
                );
            }
        }
        // Sections that are whole views of their own scroll themselves.
        let page: AnyElement = match self.section {
            Section::Skills | Section::Subagents | Section::Memory => {
                self.skills.clone().into_any_element()
            }
            Section::Mcp => self.mcp.clone().into_any_element(),
            Section::Usage => self.usage.clone().into_any_element(),
            other => {
                let body = match other {
                    Section::Providers => self.providers(window, cx),
                    Section::Defaults => self.defaults(cx),
                    Section::Appearance => self.appearance(cx),
                    Section::Permissions => self.permissions(cx),
                    Section::Keyboard => self.keyboard(),
                    Section::Hooks => self.hooks(),
                    _ => self.data(cx),
                };
                div()
                    .id("settings-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .child(div().max_w(px(860.)).p(px(24.)).child(body))
                    .into_any_element()
            }
        };
        h_flex()
            .size_full()
            .min_h_0()
            .bg(t.canvas)
            .child(nav)
            .child(div().flex_1().min_w_0().h_full().child(page))
    }
}

trait WhenBg: Styled + Sized {
    fn when_some_bg(self, c: Option<gpui_kit::Hsla>) -> Self {
        match c {
            Some(c) => self.bg(c),
            None => self,
        }
    }
}
impl<T: Styled> WhenBg for T {}
