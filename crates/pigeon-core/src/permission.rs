use serde::{Deserialize, Serialize};

use crate::tool::ToolKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    #[default]
    Default,
    AcceptEdits,
    Plan,
    Bypass,
}

impl Mode {
    pub fn label(&self) -> &'static str {
        match self {
            Mode::Default => "default",
            Mode::AcceptEdits => "accept-edits",
            Mode::Plan => "plan",
            Mode::Bypass => "bypass",
        }
    }
    /// Next mode for Shift+Tab. Bypass is never entered by cycling.
    pub fn next(&self) -> Mode {
        match self {
            Mode::Default => Mode::AcceptEdits,
            Mode::AcceptEdits => Mode::Plan,
            Mode::Plan => Mode::Default,
            Mode::Bypass => Mode::Default,
        }
    }
}

impl std::str::FromStr for Mode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Ok(match s {
            "default" => Mode::Default,
            "accept-edits" | "acceptEdits" | "accept_edits" => Mode::AcceptEdits,
            "plan" => Mode::Plan,
            "bypass" => Mode::Bypass,
            _ => {
                return Err(format!(
                    "unknown mode '{s}' (default, accept-edits, plan, bypass)"
                ));
            }
        })
    }
}

/// `tool` or `tool:pattern`, where pattern is matched against the tool's
/// rule subject. `*` matches any run of characters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub tool: String,
    pub pattern: Option<String>,
}

impl Rule {
    pub fn parse(s: &str) -> Rule {
        match s.split_once(':') {
            Some((t, p)) => Rule {
                tool: t.trim().to_string(),
                pattern: Some(p.trim().to_string()),
            },
            None => Rule {
                tool: s.trim().to_string(),
                pattern: None,
            },
        }
    }

    pub fn matches(&self, tool: &str, subject: &str) -> bool {
        // The tool part may end in `*`, e.g. `mcp__github__*`.
        if self.tool != tool && !wildcard(&self.tool, tool) {
            return false;
        }
        match &self.pattern {
            None => true,
            Some(p) => wildcard(p, subject.trim()),
        }
    }
}

impl std::fmt::Display for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.pattern {
            Some(p) => write!(f, "{}:{}", self.tool, p),
            None => write!(f, "{}", self.tool),
        }
    }
}

/// Simple `*` wildcard match.
pub fn wildcard(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let mut pos = 0;
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if i == 0 {
            if !text.starts_with(part) {
                return false;
            }
            pos = part.len();
        } else if i == parts.len() - 1 {
            return text.len() >= pos + part.len() && text[pos..].ends_with(part);
        } else {
            match text[pos..].find(part) {
                Some(idx) => pos += idx + part.len(),
                None => return false,
            }
        }
    }
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Ask,
    Deny(String),
}

#[derive(Clone, Debug, Default)]
pub struct PermissionState {
    pub mode: Mode,
    pub allow: Vec<Rule>,
    pub deny: Vec<Rule>,
    /// Rules the user granted with "allow for this session".
    pub session_allow: Vec<Rule>,
}

impl PermissionState {
    pub fn new(mode: Mode, allow: &[String], deny: &[String]) -> Self {
        Self {
            mode,
            allow: allow.iter().map(|s| Rule::parse(s)).collect(),
            deny: deny.iter().map(|s| Rule::parse(s)).collect(),
            session_allow: Vec::new(),
        }
    }

    pub fn check(
        &self,
        tool: &str,
        kind: ToolKind,
        subject: &str,
        outside_project: bool,
    ) -> Verdict {
        if self.mode == Mode::Bypass {
            return Verdict::Allow;
        }
        if let Some(r) = self.deny.iter().find(|r| r.matches(tool, subject)) {
            return Verdict::Deny(format!("blocked by rule {r}"));
        }
        if self.mode == Mode::Plan && matches!(kind, ToolKind::Write | ToolKind::Execute) {
            return Verdict::Deny(
                "plan mode is read-only: investigate and propose a plan instead of changing anything"
                    .into(),
            );
        }
        if outside_project {
            return Verdict::Ask;
        }
        if self
            .allow
            .iter()
            .chain(self.session_allow.iter())
            .any(|r| r.matches(tool, subject))
        {
            return Verdict::Allow;
        }
        match kind {
            ToolKind::Read => Verdict::Allow,
            ToolKind::Write if self.mode == Mode::AcceptEdits => Verdict::Allow,
            _ => Verdict::Ask,
        }
    }

    /// The allow rule (configured or granted this session) that matches, if any.
    pub fn matching_allow(&self, tool: &str, subject: &str) -> Option<&Rule> {
        self.allow
            .iter()
            .chain(self.session_allow.iter())
            .find(|r| r.matches(tool, subject))
    }

    /// Rule to remember when the user picks "allow for this session".
    /// Write tools switch to accept-edits instead (handled by the caller).
    pub fn session_rule_for(tool: &str, kind: ToolKind, subject: &str) -> Option<Rule> {
        // MCP tools are allowed by name.
        if tool.starts_with("mcp__") {
            return Some(Rule {
                tool: tool.into(),
                pattern: None,
            });
        }
        match kind {
            ToolKind::Execute => {
                let words: Vec<&str> = subject.split_whitespace().collect();
                let prefix = match words.as_slice() {
                    [] => return None,
                    [one] => one.to_string(),
                    [a, b, ..] if !b.starts_with('-') => format!("{a} {b}"),
                    [a, ..] => a.to_string(),
                };
                Some(Rule {
                    tool: tool.into(),
                    pattern: Some(format!("{prefix}*")),
                })
            }
            ToolKind::Network if tool == "web_fetch" => Some(Rule {
                tool: tool.into(),
                pattern: Some(subject.to_string()),
            }),
            _ => Some(Rule {
                tool: tool.into(),
                pattern: None,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_wildcards_for_mcp() {
        let r = Rule::parse("mcp__github__*");
        assert!(r.matches("mcp__github__get_issue", "mcp__github__get_issue"));
        assert!(!r.matches("mcp__gitlab__get_issue", "x"));
        assert!(Rule::parse("mcp__a__b").matches("mcp__a__b", "mcp__a__b"));
        assert_eq!(
            PermissionState::session_rule_for("mcp__a__b", ToolKind::Execute, "mcp__a__b")
                .unwrap()
                .to_string(),
            "mcp__a__b"
        );
    }

    #[test]
    fn wildcard_matching() {
        assert!(wildcard("cargo test*", "cargo test --all"));
        assert!(wildcard("cargo test*", "cargo test"));
        assert!(!wildcard("cargo test*", "cargo build"));
        assert!(wildcard("*.rs", "main.rs"));
        assert!(wildcard("a*b*c", "aXXbYYc"));
        assert!(!wildcard("a*b*c", "aXXbYY"));
        assert!(wildcard("exact", "exact"));
        assert!(!wildcard("exact", "exactly"));
    }

    #[test]
    fn mode_matrix() {
        let p = |m| PermissionState::new(m, &[], &[]);
        use ToolKind::*;
        assert_eq!(
            p(Mode::Default).check("read_file", Read, "a", false),
            Verdict::Allow
        );
        assert_eq!(
            p(Mode::Default).check("edit_file", Write, "a", false),
            Verdict::Ask
        );
        assert_eq!(
            p(Mode::Default).check("shell", Execute, "ls", false),
            Verdict::Ask
        );
        assert_eq!(
            p(Mode::Default).check("web_fetch", Network, "x.com", false),
            Verdict::Ask
        );
        assert_eq!(
            p(Mode::AcceptEdits).check("edit_file", Write, "a", false),
            Verdict::Allow
        );
        assert_eq!(
            p(Mode::AcceptEdits).check("shell", Execute, "ls", false),
            Verdict::Ask
        );
        assert!(matches!(
            p(Mode::Plan).check("edit_file", Write, "a", false),
            Verdict::Deny(_)
        ));
        assert!(matches!(
            p(Mode::Plan).check("shell", Execute, "ls", false),
            Verdict::Deny(_)
        ));
        assert_eq!(
            p(Mode::Plan).check("read_file", Read, "a", false),
            Verdict::Allow
        );
        assert_eq!(
            p(Mode::Bypass).check("shell", Execute, "rm -rf /", true),
            Verdict::Allow
        );
    }

    #[test]
    fn rules_and_outside_paths() {
        let s = PermissionState::new(
            Mode::Default,
            &["shell:cargo test*".into()],
            &["shell:rm -rf*".into()],
        );
        assert_eq!(
            s.check("shell", ToolKind::Execute, "cargo test -q", false),
            Verdict::Allow
        );
        assert!(matches!(
            s.check("shell", ToolKind::Execute, "rm -rf target", false),
            Verdict::Deny(_)
        ));
        assert_eq!(
            s.check("read_file", ToolKind::Read, "/etc/passwd", true),
            Verdict::Ask
        );
        let ae = PermissionState::new(Mode::AcceptEdits, &[], &[]);
        assert_eq!(
            ae.check("write_file", ToolKind::Write, "/tmp/x", true),
            Verdict::Ask
        );
    }

    #[test]
    fn session_rule_prefix() {
        let r = PermissionState::session_rule_for(
            "shell",
            ToolKind::Execute,
            "cargo add clap --features derive",
        )
        .unwrap();
        assert_eq!(r.to_string(), "shell:cargo add*");
        let r = PermissionState::session_rule_for("shell", ToolKind::Execute, "ls -la").unwrap();
        assert_eq!(r.to_string(), "shell:ls*");
    }
}
