//! Skills and sub-agents: what agents can load or start, and where it comes from.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
};

use crate::state::Store;
use crate::theme::{MONO_FONT, px, tokens};
use crate::ui;
use crate::views::board::project_name;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Skills,
    Subagents,
    Memory,
}

pub struct SkillsView {
    store: Entity<Store>,
    tab: Tab,
    project: Option<String>,
    search: Entity<InputState>,
    /// Inside Settings: the section picks the tab, so no tab buttons.
    embedded: bool,
}

fn matches(q: &str, hay: &str) -> bool {
    let hay = hay.to_lowercase();
    q.split_whitespace()
        .all(|w| hay.contains(&w.to_lowercase()))
}

impl SkillsView {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search skills, sub-agents and memories")
        });
        cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        Self {
            store,
            tab: Tab::Skills,
            project: None,
            search,
            embedded: false,
        }
    }

    pub fn embedded(mut self) -> Self {
        self.embedded = true;
        self
    }

    pub fn set_tab(&mut self, s: crate::views::settings::Section, cx: &mut Context<Self>) {
        use crate::views::settings::Section;
        self.tab = match s {
            Section::Subagents => Tab::Subagents,
            Section::Memory => Tab::Memory,
            _ => Tab::Skills,
        };
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        // Default to the most recently active project.
        if self.project.is_none() {
            self.project = self.store.read(cx).projects.first().map(|p| p.path.clone());
        }
        let p = self.project.clone();
        self.store.update(cx, |s, cx| s.refresh_skills(p, cx));
    }

    fn skills_list(&self, q: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let skills: Vec<_> = self
            .store
            .read(cx)
            .skills
            .iter()
            .filter(|s| matches(q, &format!("{} {}", s.name, s.description)))
            .cloned()
            .collect();
        if skills.is_empty() {
            return div()
                .text_color(t.dim)
                .text_size(px(12.5))
                .child("No skills found. Put a folder with a SKILL.md in ~/.config/pigeon/skills, <project>/.pigeon/skills or ~/.claude/skills.")
                .into_any_element();
        }
        let rows = skills.into_iter().map(|s| {
            let (name, on) = (s.name.clone(), s.enabled);
            let file = s.path.display().to_string();
            v_flex()
                .gap(px(6.))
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
                                .text_color(if on { t.text } else { t.dim })
                                .child(format!("/{}", s.name)),
                        )
                        .child(ui::tag(s.source.label()))
                        .child(div().flex_1())
                        .child(
                            Button::new(SharedString::from(format!("open-skill-{}", s.name)))
                                .ghost()
                                .label("Open file")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Err(e) = crate::views::settings::open_path(&file) {
                                        this.store.update(cx, |st, cx| {
                                            st.toast(format!("Could not open it: {e}"), cx)
                                        });
                                    }
                                })),
                        )
                        .child({
                            let b =
                                Button::new(SharedString::from(format!("toggle-skill-{}", s.name)))
                                    .label(if on { "On" } else { "Off" });
                            let b = if on { b.primary() } else { b };
                            b.accessibility_label(format!(
                                "{} skill {}",
                                if on { "Turn off" } else { "Turn on" },
                                s.name
                            ))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let n = name.clone();
                                    this.store
                                        .update(cx, |st, cx| st.set_skill_enabled(&n, !on, cx));
                                },
                            ))
                        }),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.muted)
                        .child(s.description.clone()),
                )
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(11.))
                        .text_color(t.dim)
                        .child(s.dir.display().to_string()),
                )
        });
        v_flex().gap(px(10.)).children(rows).into_any_element()
    }

    #[cfg(test)]
    pub fn show_memory(&mut self) {
        self.tab = Tab::Memory;
    }

    fn memory_list(&self, q: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let mems: Vec<serde_json::Value> = self
            .store
            .read(cx)
            .memories
            .iter()
            .filter(|m| {
                matches(
                    q,
                    &format!("{} {} {}", m["name"], m["description"], m["body"]),
                )
            })
            .cloned()
            .collect();
        if mems.is_empty() {
            return div()
                .text_color(t.dim)
                .child("No memories yet. Agents save them with the memory tool; start a message with # to add one yourself.")
                .into_any_element();
        }
        let rows = mems.into_iter().enumerate().map(|(i, m)| {
            let s = |k: &str| m[k].as_str().unwrap_or("").to_string();
            let (name, global) = (s("name"), s("scope") == "global");
            let project = self.project.clone();
            let body: String = s("body").chars().take(400).collect();
            v_flex()
                .gap(px(6.))
                .p(px(12.))
                .rounded(px(10.))
                .bg(t.s2)
                .border_1()
                .border_color(t.line)
                .child(
                    h_flex()
                        .gap(px(10.))
                        .items_center()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(name.clone()))
                        .child(ui::tag(s("scope")))
                        .children((s("kind") != s("scope")).then(|| ui::tag(s("kind"))))
                        .child(div().flex_1())
                        .child(
                            Button::new(SharedString::from(format!("mem-del-{i}")))
                                .ghost()
                                .label("Delete")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let (p, n) = (project.clone(), name.clone());
                                    this.store
                                        .update(cx, |st, cx| st.delete_memory(p, &n, global, cx));
                                })),
                        ),
                )
                .child(div().text_size(px(13.)).child(s("description")))
                .child(div().text_size(px(12.)).text_color(t.muted).child(body))
        });
        v_flex().gap(px(10.)).children(rows).into_any_element()
    }

    fn subagents_list(&self, q: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let defs: Vec<_> = self
            .store
            .read(cx)
            .subagents
            .iter()
            .filter(|d| matches(q, &format!("{} {}", d.name, d.description)))
            .cloned()
            .collect();
        let rows = defs.into_iter().map(|d| {
            let tools = d
                .tools
                .as_ref()
                .map(|t| t.join(", "))
                .unwrap_or_else(|| "same tools as the agent".into());
            v_flex()
                .gap(px(6.))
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
                                .child(d.name.clone()),
                        )
                        .child(ui::tag(d.source.label()))
                        .child(div().flex_1())
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.5))
                                .text_color(t.muted)
                                .child(
                                    d.model
                                        .as_deref()
                                        .map(crate::views::choices::model_name)
                                        .unwrap_or_else(|| "Same model as the session".into()),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.muted)
                        .child(d.description.clone()),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.dim)
                        .child(format!("Tools: {tools}")),
                )
        });
        v_flex()
            .gap(px(10.))
            .children(rows)
            .child(div().text_size(px(12.)).text_color(t.dim).child(
                "Agents start these with the task tool. Add your own as <name>.md in ~/.config/pigeon/agents or .pigeon/agents (Claude Code's .claude/agents files work too). Set a model per sub-agent in config.toml under [subagents.models].",
            ))
            .into_any_element()
    }
}

impl Render for SkillsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let q = self.search.read(cx).value().to_string();
        let projects: Vec<String> = self
            .store
            .read(cx)
            .projects
            .iter()
            .take(6)
            .map(|p| p.path.clone())
            .collect();
        let tab = |id: &'static str,
                   label: &'static str,
                   which: Tab,
                   this: &Self,
                   cx: &mut Context<Self>| {
            let b = Button::new(id)
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = which;
                    cx.notify();
                }));
            if this.tab == which {
                b.primary()
            } else {
                b.ghost()
            }
        };
        let mut chips = h_flex()
            .gap(px(6.))
            .flex_wrap()
            .child(div().text_size(px(12.)).text_color(t.dim).child("Project:"));
        for p in projects {
            let on = self.project.as_deref() == Some(p.as_str());
            let path = p.clone();
            let b = Button::new(SharedString::from(format!("skproj-{p}")))
                .label(project_name(&p))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.project = Some(path.clone());
                    this.refresh(cx);
                }));
            chips = chips.child(if on { b.primary() } else { b.ghost() });
        }
        let body = match self.tab {
            Tab::Skills => self.skills_list(&q, cx),
            Tab::Subagents => self.subagents_list(&q, cx),
            Tab::Memory => self.memory_list(&q, cx),
        };
        div()
            .id("skills-scroll")
            .size_full()
            .bg(t.canvas)
            .overflow_y_scroll()
            .child(
                v_flex()
                    .max_w(px(900.))
                    .gap(px(14.))
                    .px(px(26.))
                    .py(px(20.))
                    .child(if self.embedded {
                        h_flex().child(
                            div()
                                .text_size(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(match self.tab {
                                    Tab::Skills => "Skills",
                                    Tab::Subagents => "Sub Agents",
                                    Tab::Memory => "Memory",
                                }),
                        )
                    } else {
                        h_flex()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_size(px(18.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Skills"),
                            )
                            .child(div().flex_1())
                            .child(tab("tab-skills", "Skills", Tab::Skills, self, cx))
                            .child(tab("tab-subagents", "Sub Agents", Tab::Subagents, self, cx))
                            .child(tab("tab-memory", "Memory", Tab::Memory, self, cx))
                    })
                    .child(chips)
                    .child(
                        Input::new(&self.search)
                            .aria_label("Search skills, sub-agents and memories"),
                    )
                    .child(body),
            )
    }
}
