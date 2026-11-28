//! MCP servers: what agents can connect to, where it's configured, and whether it works.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
};
use pigeon_protocol::{McpEntry, McpServerInfo};

use crate::state::Store;
use crate::theme::{MONO_FONT, px, tokens};
use crate::ui::{self, Status};
use crate::views::board::project_name;

pub struct McpView {
    store: Entity<Store>,
    project: Option<String>,
    form: Option<Form>,
    headless: bool,
    open_logs: std::collections::HashSet<String>,
}

/// Add or edit one of Pigeon's servers.
struct Form {
    editing: Option<String>,
    remote: bool,
    oauth: bool,
    in_project: bool,
    name: Entity<InputState>,
    command: Entity<InputState>,
    env: Entity<InputState>,
    url: Entity<InputState>,
    headers: Entity<InputState>,
}

fn summary(s: &McpServerInfo) -> String {
    match s.kind.as_str() {
        "stdio" => format!(
            "{} {}",
            s.entry.command.clone().unwrap_or_default(),
            s.entry.args.join(" ")
        ),
        "sse" => format!(
            "{} (SSE, not supported)",
            s.entry.url.clone().unwrap_or_default()
        ),
        _ => format!(
            "{}{}",
            s.entry.url.clone().unwrap_or_default(),
            if s.entry.oauth { " · OAuth" } else { "" }
        ),
    }
}

/// `KEY=value, KEY2=value` / `Name: value; Name2: value`
fn pairs(text: &str, item_sep: char, kv_sep: char) -> std::collections::BTreeMap<String, String> {
    text.split(item_sep)
        .filter_map(|p| p.split_once(kv_sep))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

impl McpView {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            project: None,
            form: None,
            headless: false,
            open_logs: Default::default(),
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.project.is_none() {
            self.project = self.store.read(cx).projects.first().map(|p| p.path.clone());
        }
        let p = self.project.clone();
        self.store.update(cx, |s, cx| s.refresh_mcp(p, cx));
    }

    fn open_form(
        &mut self,
        existing: Option<&McpServerInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = |ph: &str, v: String, window: &mut Window, cx: &mut Context<Self>| {
            let ph = ph.to_string();
            cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder(ph);
                s.set_value(v, window, cx);
                s
            })
        };
        let e = existing.map(|s| s.entry.clone()).unwrap_or_default();
        let cmd = match &e.command {
            Some(c) => format!("{c} {}", e.args.join(" ")).trim().to_string(),
            None => String::new(),
        };
        let env = e
            .env
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        let headers = e
            .headers
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join("; ");
        self.form = Some(Form {
            editing: existing.map(|s| s.name.clone()),
            remote: existing.is_some_and(|s| s.kind != "stdio"),
            oauth: e.oauth,
            in_project: existing.is_some_and(|s| s.source == "project"),
            name: input(
                "Name, e.g. github",
                existing.map(|s| s.name.clone()).unwrap_or_default(),
                window,
                cx,
            ),
            command: input(
                "Command, e.g. npx -y @modelcontextprotocol/server-filesystem /home",
                cmd,
                window,
                cx,
            ),
            env: input(
                "Environment, e.g. API_KEY=${keychain:myapi}, DEBUG=1",
                env,
                window,
                cx,
            ),
            url: input(
                "URL, e.g. https://example.com/mcp",
                e.url.clone().unwrap_or_default(),
                window,
                cx,
            ),
            headers: input(
                "Headers, e.g. Authorization: Bearer ${GITHUB_TOKEN}",
                headers,
                window,
                cx,
            ),
        });
        cx.notify();
    }

    fn save_form(&mut self, cx: &mut Context<Self>) {
        let Some(f) = &self.form else { return };
        let name = f.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.store
                .update(cx, |s, cx| s.toast("Give the server a name.", cx));
            return;
        }
        let entry = if f.remote {
            McpEntry {
                url: Some(f.url.read(cx).value().trim().to_string()),
                headers: pairs(&f.headers.read(cx).value(), ';', ':'),
                oauth: f.oauth,
                ..Default::default()
            }
        } else {
            let line = f.command.read(cx).value().to_string();
            let mut words = line.split_whitespace().map(String::from);
            McpEntry {
                command: words.next(),
                args: words.collect(),
                env: pairs(&f.env.read(cx).value(), ',', '='),
                ..Default::default()
            }
        };
        let project = if f.in_project {
            self.project.clone()
        } else {
            None
        };
        let renamed_from = f.editing.clone().filter(|old| *old != name);
        self.store.update(cx, |s, cx| {
            if let Some(old) = renamed_from {
                s.remove_mcp(project.clone(), &old, cx);
            }
            s.set_mcp(project, &name, entry, cx);
        });
        self.form = None;
        cx.notify();
    }

    fn form_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let f = self.form.as_ref()?;
        let t = tokens();
        let toggle = |id: &'static str,
                      label: &'static str,
                      on: bool,
                      cx: &mut Context<Self>,
                      f: fn(&mut Form)| {
            let b = Button::new(id)
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(form) = this.form.as_mut() {
                        f(form);
                    }
                    cx.notify();
                }));
            if on { b.primary() } else { b.ghost() }
        };
        let mut col = v_flex()
            .gap(px(10.))
            .p(px(14.))
            .rounded(px(10.))
            .bg(t.s2)
            .border_1()
            .border_color(t.line2)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if f.editing.is_some() {
                        "Edit server"
                    } else {
                        "Add a server"
                    }),
            )
            .child(Input::new(&f.name).aria_label("Server name"))
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(toggle("mcp-local", "Local command", !f.remote, cx, |f| {
                        f.remote = false
                    }))
                    .child(toggle("mcp-remote", "Remote URL", f.remote, cx, |f| {
                        f.remote = true
                    }))
                    .child(div().flex_1())
                    .child(toggle(
                        "mcp-global",
                        "All projects",
                        !f.in_project,
                        cx,
                        |f| f.in_project = false,
                    ))
                    .child(toggle(
                        "mcp-project",
                        "This project",
                        f.in_project,
                        cx,
                        |f| f.in_project = true,
                    )),
            );
        if f.remote {
            col = col
                .child(Input::new(&f.url).aria_label("Server URL"))
                .child(Input::new(&f.headers).aria_label("HTTP headers"))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(toggle("mcp-oauth", "Sign in with OAuth", f.oauth, cx, |f| f.oauth = !f.oauth))
                        .child(div().text_size(px(12.)).text_color(t.dim).child("Secrets: ${ENV_VAR} or ${keychain:name}; never saved as plain text by Pigeon.")),
                );
        } else {
            col = col
                .child(Input::new(&f.command).aria_label("Command"))
                .child(Input::new(&f.env).aria_label("Environment variables"));
        }
        Some(
            col.child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        Button::new("mcp-save")
                            .primary()
                            .label("Save")
                            .on_click(cx.listener(|this, _, _, cx| this.save_form(cx))),
                    )
                    .child(Button::new("mcp-cancel").ghost().label("Cancel").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.form = None;
                            cx.notify();
                        }),
                    )),
            )
            .into_any_element(),
        )
    }

    fn server_card(&self, s: &McpServerInfo, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let store = self.store.read(cx);
        let report = store.mcp_reports.get(&s.name).cloned();
        let testing = store.mcp_testing.contains(&s.name);
        let log = store.mcp_logs.get(&s.name).cloned();
        let project = self.project.clone();
        let name = s.name.clone();
        let (dot, state_text) = match (&report, testing) {
            (_, true) => (Status::Running, "testing…".to_string()),
            (Some(r), _) => match r.state.as_str() {
                "ready" => (
                    Status::Done,
                    format!(
                        "works · {} tools, {} prompts, {} resources",
                        r.tools.len(),
                        r.prompts.len(),
                        r.resources.len()
                    ),
                ),
                "needs_auth" => (Status::Waiting, "needs sign-in".to_string()),
                _ => (
                    Status::Stopped,
                    format!(
                        "failed: {}",
                        r.detail
                            .clone()
                            .unwrap_or_default()
                            .lines()
                            .next()
                            .unwrap_or("")
                    ),
                ),
            },
            (None, _) => (
                Status::Idle,
                if s.enabled {
                    "not tested".into()
                } else {
                    "off".into()
                },
            ),
        };
        let btn =
            |id: String, label: &'static str| Button::new(SharedString::from(id)).label(label);
        let mut actions = h_flex().gap(px(6.)).flex_wrap();
        {
            let (p, n) = (project.clone(), name.clone());
            actions = actions.child(btn(format!("test-{name}"), "Test").on_click(cx.listener(
                move |this, _, _, cx| {
                    let (p, n) = (p.clone(), n.clone());
                    this.store.update(cx, |s, cx| s.test_mcp(p, &n, cx));
                },
            )));
        }
        {
            let (p, n, on) = (project.clone(), name.clone(), s.enabled);
            let b = btn(format!("onoff-{name}"), if on { "On" } else { "Off" });
            let b = if on { b.primary() } else { b };
            actions = actions.child(
                b.accessibility_label(format!(
                    "{} {name}",
                    if on { "Turn off" } else { "Turn on" }
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let (p, n) = (p.clone(), n.clone());
                    this.store
                        .update(cx, |s, cx| s.set_mcp_enabled(p, &n, !on, cx));
                })),
            );
        }
        if s.kind == "http" {
            let (p, n) = (project.clone(), name.clone());
            if s.signed_in {
                actions = actions.child(btn(format!("logout-{name}"), "Sign out").on_click(
                    cx.listener(move |this, _, _, cx| {
                        let (p, n) = (p.clone(), n.clone());
                        this.store.update(cx, |s, cx| s.logout_mcp(p, &n, cx));
                    }),
                ));
            } else {
                actions = actions.child(btn(format!("login-{name}"), "Sign in").on_click(
                    cx.listener(move |this, _, _, cx| {
                        let (p, n) = (p.clone(), n.clone());
                        this.store.update(cx, |s, cx| s.login_mcp(p, &n, cx));
                    }),
                ));
            }
        }
        if s.editable {
            let info = s.clone();
            actions = actions.child(btn(format!("edit-{name}"), "Edit").on_click(
                cx.listener(move |this, _, window, cx| this.open_form(Some(&info), window, cx)),
            ));
            let (p, n, proj_scoped) = (project.clone(), name.clone(), s.source == "project");
            actions = actions.child(
                Button::new(SharedString::from(format!("rm-{name}")))
                    .danger()
                    .label("Remove")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let n = n.clone();
                        let p = if proj_scoped { p.clone() } else { None };
                        this.store.update(cx, |s, cx| s.remove_mcp(p, &n, cx));
                    })),
            );
        } else {
            let (n, e) = (name.clone(), s.entry.clone());
            actions = actions.child(
                btn(format!("copy-{name}"), "Copy to Pigeon config").on_click(cx.listener(
                    move |this, _, _, cx| {
                        let (n, e) = (n.clone(), e.clone());
                        this.store.update(cx, |s, cx| s.set_mcp(None, &n, e, cx));
                    },
                )),
            );
        }
        {
            let n = name.clone();
            let shown = self.open_logs.contains(&name);
            actions = actions.child(
                btn(
                    format!("log-{name}"),
                    if shown { "Hide log" } else { "Log" },
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.open_logs.remove(&n) {
                        this.open_logs.insert(n.clone());
                        let n = n.clone();
                        this.store.update(cx, |s, cx| s.mcp_log(&n, cx));
                    }
                    cx.notify();
                })),
            );
        }
        let mut card = v_flex()
            .gap(px(8.))
            .p(px(14.))
            .rounded(px(10.))
            .bg(t.s2)
            .border_1()
            .border_color(t.line)
            .child(
                h_flex()
                    .gap(px(10.))
                    .child(ui::dot(dot))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if s.enabled { t.text } else { t.dim })
                            .child(s.name.clone()),
                    )
                    .child(ui::tag(s.kind.clone()))
                    .child(ui::tag(s.source.clone()))
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(dot.color(&t))
                            .child(state_text),
                    ),
            )
            .child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(11.5))
                    .text_color(t.muted)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(summary(s)),
            );
        if let Some(r) = report.filter(|r| r.state == "ready") {
            let names: Vec<String> = r
                .tools
                .iter()
                .take(12)
                .map(|(n, _, ro)| {
                    format!(
                        "{}{}",
                        n.rsplit("__").next().unwrap_or(n),
                        if *ro { "" } else { "*" }
                    )
                })
                .collect();
            let more = r.tools.len().saturating_sub(12);
            card = card.child(div().text_size(px(12.)).text_color(t.dim).child(format!(
                "Tools: {}{}  (* asks before running)",
                names.join(", "),
                if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }
            )));
        }
        if self.open_logs.contains(&name) {
            card = card.child(ui::code_block(&log.unwrap_or_else(|| "loading…".into())));
        }
        card.child(actions).into_any_element()
    }
}

impl Render for McpView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let store = self.store.read(cx);
        let servers = store.mcp_servers.clone();
        let presets = store.mcp_presets.clone();
        let projects: Vec<String> = store
            .projects
            .iter()
            .take(6)
            .map(|p| p.path.clone())
            .collect();
        let mut chips = h_flex()
            .gap(px(6.))
            .flex_wrap()
            .child(div().text_size(px(12.)).text_color(t.dim).child("Project:"));
        for p in projects {
            let on = self.project.as_deref() == Some(p.as_str());
            let path = p.clone();
            let b = Button::new(SharedString::from(format!("mcpproj-{p}")))
                .label(project_name(&p))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.project = Some(path.clone());
                    this.refresh(cx);
                }));
            chips = chips.child(if on { b.primary() } else { b.ghost() });
        }
        let headless = self.headless;
        let mut preset_row = h_flex().gap(px(8.)).flex_wrap().child(
            div()
                .text_size(px(12.))
                .text_color(t.dim)
                .child("Browser control:"),
        );
        for p in presets {
            let have = servers.iter().any(|s| s.name == p.id);
            let mut entry = p.entry.clone();
            if headless {
                entry.args.push("--headless".into());
            }
            let id = p.id.clone();
            let b = Button::new(SharedString::from(format!("preset-{}", p.id)))
                .label(if have {
                    format!("{} added", p.name)
                } else {
                    format!("Add {}", p.name)
                })
                .tooltip(p.description.clone());
            preset_row = preset_row.child(if have {
                b.ghost()
            } else {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    let (id, e) = (id.clone(), entry.clone());
                    this.store.update(cx, |s, cx| s.set_mcp(None, &id, e, cx));
                }))
            });
        }
        let hb = Button::new("preset-headless")
            .label(if headless {
                "Headless: on"
            } else {
                "Headless: off"
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.headless = !this.headless;
                cx.notify();
            }));
        preset_row = preset_row.child(if headless { hb.primary() } else { hb.ghost() });

        let mut list = v_flex().gap(px(10.));
        if servers.is_empty() {
            list = list.child(div().text_color(t.dim).text_size(px(12.5)).child(
                "No MCP servers yet. Add one, or a browser preset above. Servers in Claude Code's ~/.claude.json and .mcp.json show up here too.",
            ));
        }
        for s in &servers {
            list = list.child(self.server_card(s, cx));
        }
        let form = self.form_view(cx);
        let mut body = v_flex()
            .max_w(px(920.))
            .gap(px(14.))
            .px(px(26.))
            .py(px(20.))
            .child(
                h_flex()
                    .gap(px(10.))
                    .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child("MCP servers"))
                    .child(div().flex_1())
                    .child(Button::new("mcp-refresh").ghost().label("Refresh").on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
                    .child(Button::new("mcp-add").primary().label("Add server").on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx)))),
            )
            .child(div().text_size(px(12.5)).text_color(t.muted).child(
                "Tools from other programs and services. Each session starts its own servers. Tools marked read-only by the server run without asking; others ask first.",
            ))
            .child(chips)
            .child(preset_row);
        if let Some(f) = form {
            body = body.child(f);
        }
        div()
            .id("mcp-scroll")
            .size_full()
            .bg(t.canvas)
            .overflow_y_scroll()
            .child(body.child(list))
    }
}
