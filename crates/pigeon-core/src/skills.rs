//! Skills: folders with a SKILL.md the model can load when a task matches.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Where a skill (or sub-agent definition) was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// `<project>/.pigeon/…`
    PigeonProject,
    /// `~/.config/pigeon/…`
    PigeonGlobal,
    /// `<project>/.claude/…`
    ClaudeProject,
    /// `~/.claude/…`
    ClaudeGlobal,
    /// Shipped with Pigeon.
    BuiltIn,
}

impl Source {
    pub fn label(&self) -> &'static str {
        match self {
            Source::PigeonProject => "project",
            Source::PigeonGlobal => "global",
            Source::ClaudeProject => "project (.claude)",
            Source::ClaudeGlobal => "global (~/.claude)",
            Source::BuiltIn => "built-in",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillEntry {
    pub name: String,
    pub description: String,
    /// The SKILL.md file.
    pub path: PathBuf,
    /// Its folder (scripts and references live here).
    pub dir: PathBuf,
    pub source: Source,
    pub enabled: bool,
}

impl SkillEntry {
    /// The SKILL.md body without its frontmatter.
    pub fn body(&self) -> std::io::Result<String> {
        let text = std::fs::read_to_string(&self.path)?;
        Ok(strip_frontmatter(&text).trim().to_string())
    }
}

/// A sub-agent the `task` tool can start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubAgentDef {
    pub name: String,
    pub description: String,
    /// Tools it may use (Pigeon names); `None` means the parent's tools.
    pub tools: Option<Vec<String>>,
    /// `provider:model`; `None` means the parent's model.
    pub model: Option<String>,
    /// Extra instructions for its system prompt.
    pub prompt: String,
    pub source: Source,
    pub path: Option<PathBuf>,
}

/// Text after a leading `---` … `---` block.
pub fn strip_frontmatter(text: &str) -> &str {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = t.strip_prefix("---") else {
        return t;
    };
    let rest = rest.trim_start_matches([' ', '\t']);
    let Some(rest) = rest
        .strip_prefix('\n')
        .or_else(|| rest.strip_prefix("\r\n"))
    else {
        return t;
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return &rest[offset + line.len()..];
        }
        offset += line.len();
    }
    t
}

/// Turn `/name extra text` into the message sent to the model, if `name` is an enabled skill.
pub fn expand_command(skills: &[SkillEntry], text: &str) -> Option<String> {
    let rest = text.trim_start().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let skill = skills.iter().find(|s| s.enabled && s.name == name)?;
    let body = skill.body().ok()?;
    let mut msg = format!(
        "The user started the skill \"{}\". Follow its instructions. Its folder is {} (scripts and references it mentions are there).\n\n<skill name=\"{}\">\n{}\n</skill>",
        skill.name,
        skill.dir.display(),
        skill.name,
        body
    );
    let args = args.trim();
    if !args.is_empty() {
        msg.push_str(&format!("\n\nThe user's request: {args}"));
    }
    Some(msg)
}

/// The short form of an expanded `/skill` message (`/name request`), for display.
pub fn collapse_command(text: &str) -> Option<String> {
    let rest = text.strip_prefix("The user started the skill \"")?;
    let name = rest.split('"').next()?;
    let request = text
        .rsplit_once("\n\nThe user's request: ")
        .map(|(_, r)| r)
        .filter(|r| !r.contains("</skill>"));
    Some(match request {
        Some(r) => format!("/{name} {r}"),
        None => format!("/{name}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_frontmatter() {
        assert_eq!(strip_frontmatter("---\nname: a\n---\nbody\n"), "body\n");
        assert_eq!(strip_frontmatter("no front\n"), "no front\n");
        assert_eq!(
            strip_frontmatter("---\nunterminated\n"),
            "---\nunterminated\n"
        );
        let msg = "The user started the skill \"deploy\". Follow…\n\n<skill name=\"deploy\">\nx\n</skill>\n\nThe user's request: to staging";
        assert_eq!(collapse_command(msg).as_deref(), Some("/deploy to staging"));
        assert_eq!(collapse_command("hello"), None);
    }
}
