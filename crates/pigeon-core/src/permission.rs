use serde::{Deserialize, Serialize};

use crate::tool::ToolKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    #[default]
    Default,
    AcceptEdits,
    /// Edits run; what else would ask goes to a model check first (`auto.rs`).
    Auto,
    Plan,
    Bypass,
}

impl Mode {
    pub fn label(&self) -> &'static str {
        match self {
            Mode::Default => "default",
            Mode::AcceptEdits => "accept-edits",
            Mode::Auto => "auto",
            Mode::Plan => "plan",
            Mode::Bypass => "bypass",
        }
    }
    pub const ALL: [Mode; 5] = [
        Mode::Default,
        Mode::AcceptEdits,
        Mode::Auto,
        Mode::Plan,
        Mode::Bypass,
    ];

    /// The mode's name as people read it.
    pub const fn title(&self) -> &'static str {
        match self {
            Mode::Default => "Ask first",
            Mode::AcceptEdits => "Accept edits",
            Mode::Auto => "Auto",
            Mode::Plan => "Plan only",
            Mode::Bypass => "Don't ask",
        }
    }
    /// What the mode means, in a few words.
    pub const fn about(&self) -> &'static str {
        match self {
            Mode::Default => "Asks before edits, commands and web requests",
            Mode::AcceptEdits => "Edits files freely; asks before commands and web requests",
            Mode::Auto => {
                "Edits files freely; a model check runs safe steps and asks about the rest"
            }
            Mode::Plan => "Reads and plans; changes nothing",
            Mode::Bypass => "Does everything without asking",
        }
    }
    /// Next mode for Shift+Tab. Bypass is never entered by cycling.
    pub fn next(&self) -> Mode {
        match self {
            Mode::Default => Mode::AcceptEdits,
            Mode::AcceptEdits => Mode::Auto,
            Mode::Auto => Mode::Plan,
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
            "auto" => Mode::Auto,
            "plan" => Mode::Plan,
            "bypass" => Mode::Bypass,
            _ => {
                return Err(format!(
                    "unknown mode '{s}' (default, accept-edits, auto, plan, bypass)"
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
    /// What each mode does for screenshots and mouse/keyboard control.
    pub desktop: DesktopPolicy,
    /// Observe/Control approved for the rest of the session.
    pub desktop_granted: Vec<ToolKind>,
}

/// One cell of the desktop permission table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopRule {
    Allow,
    /// Ask every time ("allow for this session" makes it once).
    Ask,
    /// Ask the first time, then allow for the session.
    Once,
    Deny,
}

impl std::str::FromStr for DesktopRule {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_lowercase().as_str() {
            "allow" | "yes" => Ok(Self::Allow),
            "ask" => Ok(Self::Ask),
            "once" => Ok(Self::Once),
            "deny" | "no" => Ok(Self::Deny),
            o => Err(format!(
                "unknown desktop permission '{o}' (allow, ask, once, deny)"
            )),
        }
    }
}

/// (screenshot, input) per mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopPolicy {
    pub default: (DesktopRule, DesktopRule),
    pub accept_edits: (DesktopRule, DesktopRule),
    pub auto: (DesktopRule, DesktopRule),
    pub plan: (DesktopRule, DesktopRule),
    pub bypass: (DesktopRule, DesktopRule),
}

impl Default for DesktopPolicy {
    fn default() -> Self {
        use DesktopRule::*;
        Self {
            default: (Ask, Ask),
            accept_edits: (Allow, Once),
            auto: (Allow, Once),
            plan: (Allow, Deny),
            bypass: (Allow, Allow),
        }
    }
}

impl DesktopPolicy {
    pub fn for_mode(&self, mode: Mode) -> (DesktopRule, DesktopRule) {
        match mode {
            Mode::Default => self.default,
            Mode::AcceptEdits => self.accept_edits,
            Mode::Auto => self.auto,
            Mode::Plan => self.plan,
            Mode::Bypass => self.bypass,
        }
    }
    /// Change one mode's cells (`mode` as in config: default, accept_edits, auto, plan, bypass).
    pub fn set(
        &mut self,
        mode: &str,
        screenshot: Option<DesktopRule>,
        input: Option<DesktopRule>,
    ) -> Result<(), String> {
        let cell = match mode.replace('-', "_").as_str() {
            "default" => &mut self.default,
            "accept_edits" => &mut self.accept_edits,
            "auto" => &mut self.auto,
            "plan" => &mut self.plan,
            "bypass" => &mut self.bypass,
            o => return Err(format!("unknown mode '{o}' in [desktop.permissions]")),
        };
        if let Some(s) = screenshot {
            cell.0 = s;
        }
        if let Some(i) = input {
            cell.1 = i;
        }
        Ok(())
    }
}

impl PermissionState {
    pub fn new(mode: Mode, allow: &[String], deny: &[String]) -> Self {
        Self {
            mode,
            allow: allow.iter().map(|s| Rule::parse(s)).collect(),
            deny: deny.iter().map(|s| Rule::parse(s)).collect(),
            session_allow: Vec::new(),
            desktop: DesktopPolicy::default(),
            desktop_granted: Vec::new(),
        }
    }

    /// The user approved an Observe/Control call; remember it when the mode's
    /// rule is "once", or when they chose "allow for this session".
    pub fn grant_desktop(&mut self, kind: ToolKind, for_session: bool) {
        let (shot, input) = self.desktop.for_mode(self.mode);
        let rule = if kind == ToolKind::Observe {
            shot
        } else {
            input
        };
        if (for_session || rule == DesktopRule::Once) && !self.desktop_granted.contains(&kind) {
            self.desktop_granted.push(kind);
        }
    }

    /// Forget "once" grants for input (e.g. after the user took over the mouse).
    pub fn revoke_desktop(&mut self, kind: ToolKind) {
        self.desktop_granted.retain(|k| *k != kind);
    }

    pub fn check(
        &self,
        tool: &str,
        kind: ToolKind,
        subject: &str,
        outside_project: bool,
    ) -> Verdict {
        if matches!(kind, ToolKind::Observe | ToolKind::Control) {
            return self.check_desktop(tool, kind, subject);
        }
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
            ToolKind::Write if matches!(self.mode, Mode::AcceptEdits | Mode::Auto) => {
                Verdict::Allow
            }
            _ => Verdict::Ask,
        }
    }

    /// Screenshots and input follow the per-mode table ([desktop.permissions]).
    fn check_desktop(&self, tool: &str, kind: ToolKind, subject: &str) -> Verdict {
        if let Some(r) = self.deny.iter().find(|r| r.matches(tool, subject)) {
            return Verdict::Deny(format!("blocked by rule {r}"));
        }
        let (shot, input) = self.desktop.for_mode(self.mode);
        let rule = if kind == ToolKind::Observe {
            shot
        } else {
            input
        };
        let what = if kind == ToolKind::Observe {
            "screenshots"
        } else {
            "mouse and keyboard control"
        };
        match rule {
            DesktopRule::Allow => Verdict::Allow,
            DesktopRule::Deny => Verdict::Deny(format!(
                "{what} is turned off in {} mode",
                self.mode.label()
            )),
            DesktopRule::Ask | DesktopRule::Once => {
                let allowed = self.desktop_granted.contains(&kind)
                    || self
                        .allow
                        .iter()
                        .chain(self.session_allow.iter())
                        .any(|r| r.matches(tool, subject));
                if allowed {
                    Verdict::Allow
                } else {
                    Verdict::Ask
                }
            }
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
        // Auto edits; commands go to the check, which starts from "ask".
        let auto = p(Mode::Auto);
        assert_eq!(auto.check("edit_file", Write, "a", false), Verdict::Allow);
        assert_eq!(auto.check("edit_file", Write, "/x", true), Verdict::Ask);
        assert_eq!(auto.check("shell", Execute, "ls", false), Verdict::Ask);
        for m in Mode::ALL {
            assert_eq!(m.label().parse::<Mode>(), Ok(m));
            assert_ne!(m.next(), Mode::Bypass);
        }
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

    #[test]
    fn desktop_table() {
        use DesktopRule::*;
        let st = |mode| PermissionState::new(mode, &[], &[]);
        let obs = |p: &PermissionState| p.check("computer", ToolKind::Observe, "screenshot", false);
        let ctl = |p: &PermissionState| p.check("computer", ToolKind::Control, "left_click", false);
        // default: both ask; "allow for this session" turns them into once.
        let mut d = st(Mode::Default);
        assert_eq!((obs(&d), ctl(&d)), (Verdict::Ask, Verdict::Ask));
        d.grant_desktop(ToolKind::Observe, false);
        assert_eq!(obs(&d), Verdict::Ask, "ask means every time");
        d.grant_desktop(ToolKind::Observe, true);
        assert_eq!(obs(&d), Verdict::Allow);
        assert_eq!(ctl(&d), Verdict::Ask);
        // accept-edits: screenshots free, input once.
        let mut a = st(Mode::AcceptEdits);
        assert_eq!((obs(&a), ctl(&a)), (Verdict::Allow, Verdict::Ask));
        a.grant_desktop(ToolKind::Control, false);
        assert_eq!(ctl(&a), Verdict::Allow);
        a.revoke_desktop(ToolKind::Control);
        assert_eq!(ctl(&a), Verdict::Ask);
        // plan: no input.
        let p = st(Mode::Plan);
        assert_eq!(obs(&p), Verdict::Allow);
        assert!(matches!(ctl(&p), Verdict::Deny(m) if m.contains("plan mode")));
        // bypass: everything, but configurable.
        let mut b = st(Mode::Bypass);
        assert_eq!((obs(&b), ctl(&b)), (Verdict::Allow, Verdict::Allow));
        b.desktop.set("bypass", None, Some(Once)).unwrap();
        assert_eq!(ctl(&b), Verdict::Ask);
        assert!(b.desktop.set("nope", None, None).is_err());
        // Deny rules still win.
        let r = PermissionState::new(Mode::Bypass, &[], &["computer".into()]);
        assert!(matches!(obs(&r), Verdict::Deny(_)));
        assert_eq!("once".parse::<DesktopRule>(), Ok(Once));
    }
}
