//! Searchable dropdown choices: groups of readable names, each standing for a
//! config value, plus "Use …" for a typed value that isn't listed.

use gpui_kit::component::IndexPath;
use gpui_kit::component::searchable_list::{
    SearchableListDelegate as SelectDelegate, SearchableListItem as SelectItem,
};
use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement, SharedString, Styled, Task, Window, div,
};

use crate::theme::{MONO_FONT, px, tokens};

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub value: SharedString,
    pub title: SharedString,
    /// Shown dimmed next to the title.
    pub detail: SharedString,
    /// The detail is an id or address (monospace), not a sentence.
    pub code: bool,
}

impl Choice {
    pub fn new(value: &str, title: &str, detail: &str) -> Self {
        Self {
            value: value.to_string().into(),
            title: title.to_string().into(),
            detail: detail.to_string().into(),
            code: false,
        }
    }
    pub fn code(mut self) -> Self {
        self.code = true;
        self
    }
}

impl SelectItem for Choice {
    type Value = SharedString;
    fn title(&self) -> SharedString {
        self.title.clone()
    }
    fn value(&self) -> &SharedString {
        &self.value
    }
    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let t = tokens();
        let detail = div()
            .min_w_0()
            .truncate()
            .text_color(t.dim)
            .text_size(px(11.5))
            .child(self.detail.clone());
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(div().flex_none().child(self.title.clone()))
            .child(if self.code {
                detail.font_family(MONO_FONT)
            } else {
                detail
            })
    }
}

/// Turns typed text that isn't in the list into a choice, if it can be one.
pub type Custom = fn(&str) -> Option<Choice>;

#[derive(Clone, PartialEq)]
pub struct Group {
    pub title: SharedString,
    pub items: Vec<Choice>,
}

impl Group {
    pub fn new(title: &str, items: Vec<Choice>) -> Self {
        Self {
            title: title.to_string().into(),
            items,
        }
    }
}

pub struct Choices {
    all: Vec<Group>,
    shown: Vec<Group>,
    custom: Option<Custom>,
}

impl Choices {
    pub fn new(groups: Vec<Group>, custom: Option<Custom>) -> Self {
        let all: Vec<Group> = groups.into_iter().filter(|g| !g.items.is_empty()).collect();
        Self {
            shown: all.clone(),
            all,
            custom,
        }
    }

    /// Keep what contains every word of `query` (in the name, value, detail or group).
    fn filter(&mut self, query: &str) {
        let q = query.trim();
        let words: Vec<String> = q
            .to_lowercase()
            .split_whitespace()
            .map(Into::into)
            .collect();
        if words.is_empty() {
            self.shown = self.all.clone();
            return;
        }
        self.shown = self
            .all
            .iter()
            .filter_map(|g| {
                let items: Vec<Choice> = g
                    .items
                    .iter()
                    .filter(|c| {
                        let hay = format!("{} {} {} {}", g.title, c.title, c.value, c.detail)
                            .to_lowercase();
                        words.iter().all(|w| hay.contains(w))
                    })
                    .cloned()
                    .collect();
                (!items.is_empty()).then(|| Group {
                    title: g.title.clone(),
                    items,
                })
            })
            .collect();
        let listed = self
            .all
            .iter()
            .flat_map(|g| &g.items)
            .any(|c| c.value.as_ref() == q);
        if !listed && let Some(c) = self.custom.and_then(|f| f(q)) {
            self.shown.push(Group::new("Not in the list", vec![c]));
        }
    }
}

impl SelectDelegate for Choices {
    type Item = Choice;
    fn sections_count(&self, _: &App) -> usize {
        self.shown.len()
    }
    fn items_count(&self, section: usize) -> usize {
        self.shown.get(section).map_or(0, |g| g.items.len())
    }
    fn item(&self, ix: IndexPath) -> Option<&Choice> {
        self.shown.get(ix.section)?.items.get(ix.row)
    }
    fn render_section_header(&self, s: usize, _: &mut Window, _: &mut App) -> Option<AnyElement> {
        let t = tokens();
        let g = self.shown.get(s).filter(|g| !g.title.is_empty())?;
        Some(
            div()
                .px(px(8.))
                .py(px(4.))
                .text_size(px(11.5))
                .text_color(t.dim)
                .child(g.title.clone())
                .into_any_element(),
        )
    }
    fn position<V>(&self, value: &V) -> Option<IndexPath>
    where
        Choice: SelectItem<Value = V>,
        V: PartialEq,
    {
        self.shown.iter().enumerate().find_map(|(s, g)| {
            g.items
                .iter()
                .position(|c| SelectItem::value(c) == value)
                .map(|r| IndexPath::new(r).section(s))
        })
    }
    fn perform_search(&mut self, query: &str, _: &mut Window, _: &mut App) -> Task<()> {
        self.filter(query);
        Task::ready(())
    }
}

/// A model id as people write it: `qwen3.8-omni-flash` → "Qwen3.8 Omni Flash",
/// `claude-opus-5-5` → "Claude Opus 5.5", `gemma4:e2b` → "Gemma4 E2B",
/// `hf.co/x/Spark-X2.6-4B-GGUF:Q4_K_M` → "Spark X2.6 4B (Q4_K_M)".
pub fn model_title(id: &str) -> String {
    let name = id.rsplit('/').next().unwrap_or(id);
    let (base, tag) = match name.split_once(':') {
        Some((b, t)) => (b, Some(t)),
        None => (name, None),
    };
    // "4B", "E2B", "1.5B", "30B"
    let size = |s: &str| {
        s.strip_suffix('B')
            .map(|n| n.strip_prefix('E').unwrap_or(n))
            .is_some_and(|n| {
                n.chars().next().is_some_and(|c| c.is_ascii_digit())
                    && n.chars().all(|c| c.is_ascii_digit() || c == '.')
            })
    };
    let number = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    let parts: Vec<&str> = base
        .split(['-', '_'])
        .filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("gguf"))
        .collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        let p = parts[i];
        let small = |k: usize| parts.get(k).is_some_and(|s| number(s) && s.len() <= 2);
        if number(p) && p.len() == 4 && small(i + 1) && small(i + 2) {
            out.push(format!("({p}-{}-{})", parts[i + 1], parts[i + 2]));
            i += 3;
            continue;
        }
        if number(p) && p.len() == 1 && parts.get(i + 1).is_some_and(|s| number(s) && s.len() == 1)
        {
            out.push(format!("{p}.{}", parts[i + 1]));
            i += 2;
            continue;
        }
        out.push(match p.to_lowercase().as_str() {
            l @ ("gpt" | "vl" | "tts" | "asr" | "ocr" | "mt" | "glm" | "oss") => l.to_uppercase(),
            "deepseek" => "DeepSeek".into(),
            l if size(&l.to_uppercase()) => l.to_uppercase(),
            _ => {
                let mut c = p.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            }
        });
        i += 1;
    }
    if let Some(t) = tag.filter(|t| *t != "latest") {
        let up = t.to_uppercase();
        out.push(if size(&up) { up } else { format!("({up})") });
    }
    out.join(" ")
}

/// The readable name of a `provider:model` setting.
pub fn model_name(full: &str) -> String {
    model_title(full.split_once(':').map_or(full, |(_, m)| m))
}

/// A typed `provider:model`.
pub fn custom_model(q: &str) -> Option<Choice> {
    let (p, m) = q.split_once(':')?;
    (!p.is_empty() && !m.is_empty() && !q.contains(char::is_whitespace) && !m.starts_with("//"))
        .then(|| Choice::new(q, &format!("Use {q}"), ""))
}

/// A typed http(s) address.
pub fn custom_url(q: &str) -> Option<Choice> {
    let rest = q
        .strip_prefix("http://")
        .or_else(|| q.strip_prefix("https://"))?;
    (!rest.is_empty() && !q.contains(char::is_whitespace))
        .then(|| Choice::new(q, &format!("Use {q}"), ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_titles() {
        for (id, want) in [
            ("qwen3.8-omni-flash", "Qwen3.8 Omni Flash"),
            ("claude-opus-5-5", "Claude Opus 5.5"),
            ("claude-sonnet-5", "Claude Sonnet 5"),
            ("gpt-4o-mini", "GPT 4o Mini"),
            ("gemma4:e2b", "Gemma4 E2B"),
            (
                "spark-x2.6-4b-abliterated:q4_k_m",
                "Spark X2.6 4B Abliterated (Q4_K_M)",
            ),
            (
                "hf.co/a/Spark-X2.6-4B-abliterated-GGUF:Q4_K_M",
                "Spark X2.6 4B Abliterated (Q4_K_M)",
            ),
            ("huihui_ai/qwen3.5-abliterated:2b", "Qwen3.5 Abliterated 2B"),
            ("glm-ocr:latest", "GLM OCR"),
            ("llava:latest", "Llava"),
            ("anthropic/claude-sonnet-5", "Claude Sonnet 5"),
            ("qwen3-vl-plus-2025-12-19", "Qwen3 VL Plus (2025-12-19)"),
            ("qwen-plus", "Qwen Plus"),
        ] {
            assert_eq!(model_title(id), want, "{id}");
        }
    }

    #[test]
    fn search_and_custom_values() {
        let mut c = Choices::new(
            vec![
                Group::new("Empty", vec![]),
                Group::new(
                    "DashScope",
                    vec![
                        Choice::new("dashscope:qwen-plus", "Qwen Plus", "qwen-plus"),
                        Choice::new("dashscope:qwen3-vl-plus", "Qwen3 VL Plus", "qwen3-vl-plus"),
                    ],
                ),
            ],
            Some(custom_model),
        );
        let pos = |c: &Choices, v: &str| c.position(&SharedString::from(v.to_string()));
        assert_eq!(c.shown.len(), 1, "empty groups are dropped");
        c.filter("dash VL");
        assert_eq!(c.items_count(0), 1);
        assert!(pos(&c, "dashscope:qwen3-vl-plus").is_some());
        c.filter("ollama:mine");
        assert!(pos(&c, "ollama:mine").is_some(), "typed models can be used");
        c.filter("dashscope:qwen-plus");
        assert_eq!(c.shown.len(), 1, "a listed model isn't offered twice");
        c.filter("nothing like it");
        assert!(c.shown.is_empty());
        c.filter("");
        assert_eq!(c.items_count(0), 2);
        assert!(custom_url("http://box:8888").is_some());
        assert!(custom_url("http://").is_none() && custom_url("box").is_none());
        assert!(custom_model("http://x").is_none());
    }
}
