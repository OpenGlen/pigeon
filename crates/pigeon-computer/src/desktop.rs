//! What every backend provides: capture the screen, read the cursor, and
//! send mouse and keyboard input. Coordinates are screen pixels as captured.

use anyhow::{Result, bail};
use async_trait::async_trait;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Press,
    Release,
    Click,
}

/// A key, independent of the backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Insert,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
    Ctrl,
    Alt,
    Shift,
    /// Super / Windows / Command.
    Meta,
}

impl Key {
    pub fn is_modifier(&self) -> bool {
        matches!(self, Key::Ctrl | Key::Alt | Key::Shift | Key::Meta)
    }
}

/// Parse `ctrl+shift+t`, `Return`, `cmd+s`, `F5`, `a` into keys (modifiers first).
pub fn parse_combo(spec: &str) -> Result<Vec<Key>> {
    let mut keys = Vec::new();
    let spec = spec.trim();
    if spec.is_empty() {
        bail!("no key given");
    }
    // A lone "+" is the plus key.
    let parts: Vec<&str> = if spec == "+" {
        vec!["+"]
    } else {
        spec.split('+').collect()
    };
    for p in parts {
        let p = p.trim();
        let lower = p.to_lowercase();
        let k = match lower.as_str() {
            "ctrl" | "control" | "ctl" => Key::Ctrl,
            "alt" | "option" | "opt" => Key::Alt,
            "shift" => Key::Shift,
            "super" | "meta" | "cmd" | "command" | "win" | "windows" => Key::Meta,
            "enter" | "return" | "kp_enter" => Key::Enter,
            "tab" => Key::Tab,
            "esc" | "escape" => Key::Escape,
            "backspace" | "back_space" => Key::Backspace,
            "delete" | "del" => Key::Delete,
            "insert" | "ins" => Key::Insert,
            "space" | "spacebar" => Key::Space,
            "up" | "arrowup" | "up_arrow" => Key::Up,
            "down" | "arrowdown" | "down_arrow" => Key::Down,
            "left" | "arrowleft" | "left_arrow" => Key::Left,
            "right" | "arrowright" | "right_arrow" => Key::Right,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" | "page_up" | "pgup" | "prior" => Key::PageUp,
            "pagedown" | "page_down" | "pgdn" | "next" => Key::PageDown,
            f if f.len() >= 2
                && f.starts_with('f')
                && f[1..].chars().all(|c| c.is_ascii_digit()) =>
            {
                let n: u8 = f[1..].parse()?;
                if !(1..=24).contains(&n) {
                    bail!("no key {p}");
                }
                Key::F(n)
            }
            _ => {
                let mut cs = p.chars();
                match (cs.next(), cs.next()) {
                    (Some(c), None) => Key::Char(c),
                    _ => bail!(
                        "unknown key '{p}' (use names like ctrl, shift, alt, super, enter, tab, esc, up, f5, or one character)"
                    ),
                }
            }
        };
        keys.push(k);
    }
    // Modifiers first, then the rest in order.
    let (mut mods, rest): (Vec<Key>, Vec<Key>) = keys.into_iter().partition(|k| k.is_modifier());
    mods.extend(rest);
    Ok(mods)
}

/// A screen the agent can see and control.
#[async_trait]
pub trait Desktop: Send + Sync {
    /// Backend name for messages, e.g. `portal + uinput`.
    fn name(&self) -> String;
    /// The whole screen in screen pixels.
    async fn capture(&self) -> Result<image::RgbaImage>;
    /// Cursor position in screen pixels, when the backend can read it.
    fn cursor(&self) -> Option<(i32, i32)>;
    fn move_to(&self, x: i32, y: i32) -> Result<()>;
    fn button(&self, b: MouseButton, d: Dir) -> Result<()>;
    /// Scroll by notches; positive `dy` scrolls down, positive `dx` right.
    fn scroll(&self, dx: i32, dy: i32) -> Result<()>;
    fn key(&self, k: &Key, d: Dir) -> Result<()>;
    fn type_text(&self, text: &str) -> Result<()>;
    /// Release everything held (after an error, cancel or stop).
    fn release_all(&self);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combos() {
        assert_eq!(
            parse_combo("ctrl+shift+t").unwrap(),
            vec![Key::Ctrl, Key::Shift, Key::Char('t')]
        );
        assert_eq!(
            parse_combo("t+ctrl").unwrap(),
            vec![Key::Ctrl, Key::Char('t')]
        );
        assert_eq!(parse_combo("Return").unwrap(), vec![Key::Enter]);
        assert_eq!(
            parse_combo("cmd+s").unwrap(),
            vec![Key::Meta, Key::Char('s')]
        );
        assert_eq!(parse_combo("F5").unwrap(), vec![Key::F(5)]);
        assert_eq!(parse_combo("+").unwrap(), vec![Key::Char('+')]);
        assert!(parse_combo("hyper").is_err());
        assert!(parse_combo("f99").is_err());
    }
}
