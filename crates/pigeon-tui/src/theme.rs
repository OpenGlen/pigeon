//! Built-in and custom themes.

use std::path::Path;

use ratatui::style::{Color, Modifier, Style};
use serde::Deserialize;

#[derive(Clone, Debug)]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub bg: Color,
    pub panel: Color,
    pub border: Color,
    pub fg: Color,
    pub dim: Color,
    pub accent: Color,
    pub accent2: Color,
    pub ok: Color,
    pub warn: Color,
    pub error: Color,
    pub add_bg: Color,
    pub add_fg: Color,
    pub del_bg: Color,
    pub del_fg: Color,
    pub selection: Color,
    pub status_bg: Color,
    /// syntect theme used for code
    pub syntax: String,
    pub dark: bool,
}

fn rgb(hex: &str) -> Color {
    let h = hex.trim_start_matches('#');
    let p = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("00"), 16).unwrap_or(0);
    Color::Rgb(p(0), p(2), p(4))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ThemeFile {
    name: Option<String>,
    dark: Option<bool>,
    syntax: Option<String>,
    bg: Option<String>,
    panel: Option<String>,
    border: Option<String>,
    fg: Option<String>,
    dim: Option<String>,
    accent: Option<String>,
    accent2: Option<String>,
    ok: Option<String>,
    warn: Option<String>,
    error: Option<String>,
    diff_add_bg: Option<String>,
    diff_add_fg: Option<String>,
    diff_del_bg: Option<String>,
    diff_del_fg: Option<String>,
    selection: Option<String>,
    status_bg: Option<String>,
}

fn make(id: &str, name: &str, dark: bool, syntax: &str, c: [&str; 16]) -> Theme {
    Theme {
        id: id.into(),
        name: name.into(),
        bg: rgb(c[0]),
        panel: rgb(c[1]),
        border: rgb(c[2]),
        fg: rgb(c[3]),
        dim: rgb(c[4]),
        accent: rgb(c[5]),
        accent2: rgb(c[6]),
        ok: rgb(c[7]),
        warn: rgb(c[8]),
        error: rgb(c[9]),
        add_bg: rgb(c[10]),
        add_fg: rgb(c[11]),
        del_bg: rgb(c[12]),
        del_fg: rgb(c[13]),
        selection: rgb(c[14]),
        status_bg: rgb(c[15]),
        syntax: syntax.into(),
        dark,
    }
}

pub fn builtins() -> Vec<Theme> {
    vec![
        make(
            "pigeon-dark",
            "Pigeon Dark",
            true,
            "base16-ocean.dark",
            [
                "#0f1418", "#141b20", "#263139", "#d5dde3", "#6e7d88", "#5cc2b8", "#b892e2",
                "#7ccf8a", "#e6c270", "#ef7d7d", "#15361f", "#c4ecce", "#3b1b1f", "#f3c3c3",
                "#1e2c33", "#19232a",
            ],
        ),
        make(
            "pigeon-light",
            "Pigeon Light",
            false,
            "InspiredGitHub",
            [
                "#f5f6f3", "#ffffff", "#d3d9dc", "#1d252b", "#78858f", "#1f7a71", "#7448a8",
                "#2f8a46", "#946600", "#c23a3a", "#dcf2e1", "#174f28", "#fae1e1", "#7a1c1c",
                "#e0eeeb", "#e9ecee",
            ],
        ),
        make(
            "high-contrast",
            "High Contrast",
            true,
            "base16-eighties.dark",
            [
                "#000000", "#000000", "#e6e6e6", "#ffffff", "#c4c4c4", "#00e1ff", "#ff9dff",
                "#4dff6a", "#ffd400", "#ff6060", "#00380f", "#a4ffb5", "#470000", "#ffb8b8",
                "#123c44", "#111111",
            ],
        ),
        make(
            "dusk",
            "Dusk",
            true,
            "base16-mocha.dark",
            [
                "#1d1a2c", "#232035", "#3a3452", "#e7e2f5", "#8d86a6", "#8fd3c8", "#c6a5ff",
                "#9edb98", "#f1cd8a", "#f19aa9", "#223829", "#cbf0c6", "#42253a", "#f6c8d4",
                "#2f2a47", "#28243c",
            ],
        ),
    ]
}

/// Built-in themes plus `<dir>/*.toml` custom themes (missing colors come from Pigeon Dark).
pub fn all(custom_dir: &Path) -> Vec<Theme> {
    let mut v = builtins();
    let base = v[0].clone();
    if let Ok(rd) = std::fs::read_dir(custom_dir) {
        let mut files: Vec<_> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        files.sort();
        for p in files {
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            let f: ThemeFile = match toml::from_str(&text) {
                Ok(f) => f,
                Err(e) => {
                    tracing::warn!("theme {}: {e}", p.display());
                    continue;
                }
            };
            let id = p.file_stem().unwrap().to_string_lossy().into_owned();
            let pick = |o: &Option<String>, d: Color| o.as_deref().map(rgb).unwrap_or(d);
            v.push(Theme {
                name: f.name.clone().unwrap_or_else(|| format!("{id} (custom)")),
                id,
                bg: pick(&f.bg, base.bg),
                panel: pick(&f.panel, base.panel),
                border: pick(&f.border, base.border),
                fg: pick(&f.fg, base.fg),
                dim: pick(&f.dim, base.dim),
                accent: pick(&f.accent, base.accent),
                accent2: pick(&f.accent2, base.accent2),
                ok: pick(&f.ok, base.ok),
                warn: pick(&f.warn, base.warn),
                error: pick(&f.error, base.error),
                add_bg: pick(&f.diff_add_bg, base.add_bg),
                add_fg: pick(&f.diff_add_fg, base.add_fg),
                del_bg: pick(&f.diff_del_bg, base.del_bg),
                del_fg: pick(&f.diff_del_fg, base.del_fg),
                selection: pick(&f.selection, base.selection),
                status_bg: pick(&f.status_bg, base.status_bg),
                syntax: f.syntax.unwrap_or_else(|| base.syntax.clone()),
                dark: f.dark.unwrap_or(true),
            });
        }
    }
    v
}

/// How many colors the terminal can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorDepth {
    None,
    Ansi256,
    TrueColor,
}

pub fn detect_depth() -> ColorDepth {
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return ColorDepth::None;
    }
    match std::env::var("COLORTERM").unwrap_or_default().as_str() {
        "truecolor" | "24bit" => ColorDepth::TrueColor,
        _ if std::env::var("TERM_PROGRAM")
            .is_ok_and(|t| ["iTerm.app", "WezTerm", "vscode", "ghostty"].contains(&t.as_str())) =>
        {
            ColorDepth::TrueColor
        }
        _ if std::env::var("WT_SESSION").is_ok() => ColorDepth::TrueColor,
        _ => ColorDepth::Ansi256,
    }
}

/// Approximate an RGB color for the terminal's color depth.
pub fn adapt(c: Color, depth: ColorDepth) -> Color {
    match (c, depth) {
        (_, ColorDepth::None) => Color::Reset,
        (Color::Rgb(r, g, b), ColorDepth::Ansi256) => {
            let q = |v: u8| -> u8 {
                if v < 48 {
                    0
                } else if v < 115 {
                    1
                } else {
                    (v - 35) / 40
                }
            };
            let (qr, qg, qb) = (q(r), q(g), q(b));
            // Use the grey ramp for near-greys.
            if r.abs_diff(g) < 10 && g.abs_diff(b) < 10 {
                let avg = (r as u16 + g as u16 + b as u16) / 3;
                if avg < 8 {
                    return Color::Indexed(16);
                }
                if avg > 238 {
                    return Color::Indexed(231);
                }
                return Color::Indexed(232 + ((avg - 8) / 10).min(23) as u8);
            }
            Color::Indexed(16 + 36 * qr + 6 * qg + qb)
        }
        (other, _) => other,
    }
}

impl Theme {
    /// Copy with every color adapted to the terminal.
    pub fn for_depth(&self, depth: ColorDepth) -> Theme {
        if depth == ColorDepth::TrueColor {
            return self.clone();
        }
        let a = |c| adapt(c, depth);
        Theme {
            bg: a(self.bg),
            panel: a(self.panel),
            border: a(self.border),
            fg: a(self.fg),
            dim: a(self.dim),
            accent: a(self.accent),
            accent2: a(self.accent2),
            ok: a(self.ok),
            warn: a(self.warn),
            error: a(self.error),
            add_bg: a(self.add_bg),
            add_fg: a(self.add_fg),
            del_bg: a(self.del_bg),
            del_fg: a(self.del_fg),
            selection: a(self.selection),
            status_bg: a(self.status_bg),
            ..self.clone()
        }
    }

    pub fn base(&self) -> Style {
        Style::default().fg(self.fg).bg(self.bg)
    }
    pub fn dim(&self) -> Style {
        Style::default().fg(self.dim)
    }
    pub fn accent(&self) -> Style {
        Style::default().fg(self.accent)
    }
    pub fn bold(&self) -> Style {
        Style::default().fg(self.fg).add_modifier(Modifier::BOLD)
    }
    pub fn sel(&self) -> Style {
        Style::default().bg(self.selection)
    }
}

/// Set `theme = "<id>"` in config.toml without disturbing the rest of the file.
pub fn save_choice(config_file: &Path, id: &str) -> std::io::Result<()> {
    let text = std::fs::read_to_string(config_file).unwrap_or_default();
    let line = format!("theme = \"{id}\"");
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let first_table = lines
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .unwrap_or(lines.len());
    if let Some(i) = lines[..first_table].iter().position(|l| {
        let t = l.trim_start();
        t.starts_with("theme") && t[5..].trim_start().starts_with('=')
    }) {
        lines[i] = line;
    } else {
        lines.insert(0, line);
    }
    if let Some(parent) = config_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = lines.join("\n");
    out.push('\n');
    std::fs::write(config_file, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_choice_keeps_tables() {
        let d = std::env::temp_dir().join(format!("pigeon-theme-{}", std::process::id()));
        let f = d.join("config.toml");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(&f, "# mine\nmodel = \"x\"\n[permissions]\nallow = []\n").unwrap();
        save_choice(&f, "dusk").unwrap();
        let t = std::fs::read_to_string(&f).unwrap();
        assert!(t.starts_with("theme = \"dusk\"\n# mine"));
        save_choice(&f, "pigeon-light").unwrap();
        let t = std::fs::read_to_string(&f).unwrap();
        assert_eq!(t.matches("theme =").count(), 1);
        assert!(t.contains("[permissions]"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn ansi256_mapping() {
        assert_eq!(
            adapt(Color::Rgb(0, 0, 0), ColorDepth::Ansi256),
            Color::Indexed(16)
        );
        assert!(matches!(
            adapt(Color::Rgb(92, 194, 184), ColorDepth::Ansi256),
            Color::Indexed(_)
        ));
    }
}
