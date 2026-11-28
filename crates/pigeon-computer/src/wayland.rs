//! Wayland: screenshots through the desktop portal (every desktop with
//! xdg-desktop-portal), input through a kernel uinput device (any compositor,
//! any distribution). The cursor position can't be read on Wayland.

use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, EventType, InputEvent, KeyCode, RelativeAxisCode,
    UinputAbsSetup,
};

use crate::desktop::{Desktop, Dir, Key, MouseButton};

/// Absolute axis range: positions are a fraction of the whole screen.
const ABS_MAX: i32 = 65535;

pub struct Wayland {
    dev: Mutex<Option<VirtualDevice>>,
    /// Size of the last capture (the whole layout), to scale positions.
    size: Mutex<(u32, u32)>,
    held: Mutex<Vec<KeyCode>>,
}

impl Wayland {
    pub fn new() -> Self {
        Self {
            dev: Mutex::new(None),
            size: Mutex::new((0, 0)),
            held: Mutex::new(Vec::new()),
        }
    }

    /// Can this user create input devices? (No sudo: the udev rule is the user's call.)
    pub fn uinput_writable() -> bool {
        std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/uinput")
            .is_ok()
    }

    pub fn uinput_help() -> &'static str {
        "Pigeon controls the mouse and keyboard on Wayland through /dev/uinput, which this user can't open. \
         To allow it (once, as an administrator): echo 'KERNEL==\"uinput\", TAG+=\"uaccess\"' | sudo tee /etc/udev/rules.d/60-pigeon-uinput.rules && sudo udevadm control --reload && sudo udevadm trigger /dev/uinput"
    }

    fn with_dev<T>(&self, f: impl FnOnce(&mut VirtualDevice) -> std::io::Result<T>) -> Result<T> {
        let mut g = self.dev.lock().unwrap();
        if g.is_none() {
            *g = Some(create_device().map_err(|e| anyhow!("{e}. {}", Self::uinput_help()))?);
            // Give the compositor a moment to add the new device.
            std::thread::sleep(Duration::from_millis(300));
        }
        f(g.as_mut().unwrap()).map_err(|e| anyhow!("input failed: {e}"))
    }

    fn emit_key(&self, code: KeyCode, value: i32) -> Result<()> {
        {
            let mut held = self.held.lock().unwrap();
            if value == 1 {
                held.push(code);
            } else {
                held.retain(|c| *c != code);
            }
        }
        self.with_dev(|d| d.emit(&[InputEvent::new(EventType::KEY.0, code.0, value)]))
    }

    fn tap(&self, code: KeyCode) -> Result<()> {
        self.emit_key(code, 1)?;
        std::thread::sleep(Duration::from_millis(8));
        self.emit_key(code, 0)
    }
}

impl Default for Wayland {
    fn default() -> Self {
        Self::new()
    }
}

fn create_device() -> std::io::Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for code in 1..=248u16 {
        keys.insert(KeyCode(code));
    }
    for b in [KeyCode::BTN_LEFT, KeyCode::BTN_RIGHT, KeyCode::BTN_MIDDLE] {
        keys.insert(b);
    }
    let mut rel = AttributeSet::<RelativeAxisCode>::new();
    rel.insert(RelativeAxisCode::REL_WHEEL);
    rel.insert(RelativeAxisCode::REL_HWHEEL);
    let abs = |code| UinputAbsSetup::new(code, AbsInfo::new(0, 0, ABS_MAX, 0, 0, 0));
    VirtualDevice::builder()?
        .name("Pigeon virtual input")
        .with_keys(&keys)?
        .with_relative_axes(&rel)?
        .with_absolute_axis(&abs(AbsoluteAxisCode::ABS_X))?
        .with_absolute_axis(&abs(AbsoluteAxisCode::ABS_Y))?
        .build()
}

fn code(k: &Key) -> Result<(KeyCode, bool)> {
    use KeyCode as K;
    Ok(match k {
        Key::Char(c) => {
            return char_code(*c)
                .ok_or_else(|| anyhow!("can't type '{c}' with the virtual keyboard (US layout)"));
        }
        Key::Enter => (K::KEY_ENTER, false),
        Key::Tab => (K::KEY_TAB, false),
        Key::Escape => (K::KEY_ESC, false),
        Key::Backspace => (K::KEY_BACKSPACE, false),
        Key::Delete => (K::KEY_DELETE, false),
        Key::Insert => (K::KEY_INSERT, false),
        Key::Space => (K::KEY_SPACE, false),
        Key::Up => (K::KEY_UP, false),
        Key::Down => (K::KEY_DOWN, false),
        Key::Left => (K::KEY_LEFT, false),
        Key::Right => (K::KEY_RIGHT, false),
        Key::Home => (K::KEY_HOME, false),
        Key::End => (K::KEY_END, false),
        Key::PageUp => (K::KEY_PAGEUP, false),
        Key::PageDown => (K::KEY_PAGEDOWN, false),
        Key::F(n) => {
            let c = match n {
                1..=10 => K::KEY_F1.0 + (*n as u16 - 1),
                11 => K::KEY_F11.0,
                12 => K::KEY_F12.0,
                13..=24 => K::KEY_F13.0 + (*n as u16 - 13),
                _ => bail!("no key F{n}"),
            };
            (K(c), false)
        }
        Key::Ctrl => (K::KEY_LEFTCTRL, false),
        Key::Alt => (K::KEY_LEFTALT, false),
        Key::Shift => (K::KEY_LEFTSHIFT, false),
        Key::Meta => (K::KEY_LEFTMETA, false),
    })
}

/// US layout: the key for a character and whether it needs Shift.
fn char_code(c: char) -> Option<(KeyCode, bool)> {
    use KeyCode as K;
    let letters = [
        K::KEY_A,
        K::KEY_B,
        K::KEY_C,
        K::KEY_D,
        K::KEY_E,
        K::KEY_F,
        K::KEY_G,
        K::KEY_H,
        K::KEY_I,
        K::KEY_J,
        K::KEY_K,
        K::KEY_L,
        K::KEY_M,
        K::KEY_N,
        K::KEY_O,
        K::KEY_P,
        K::KEY_Q,
        K::KEY_R,
        K::KEY_S,
        K::KEY_T,
        K::KEY_U,
        K::KEY_V,
        K::KEY_W,
        K::KEY_X,
        K::KEY_Y,
        K::KEY_Z,
    ];
    let digits = [
        K::KEY_0,
        K::KEY_1,
        K::KEY_2,
        K::KEY_3,
        K::KEY_4,
        K::KEY_5,
        K::KEY_6,
        K::KEY_7,
        K::KEY_8,
        K::KEY_9,
    ];
    Some(match c {
        'a'..='z' => (letters[(c as u8 - b'a') as usize], false),
        'A'..='Z' => (letters[(c as u8 - b'A') as usize], true),
        '0'..='9' => (digits[(c as u8 - b'0') as usize], false),
        ' ' => (K::KEY_SPACE, false),
        '\n' => (K::KEY_ENTER, false),
        '\t' => (K::KEY_TAB, false),
        '-' => (K::KEY_MINUS, false),
        '_' => (K::KEY_MINUS, true),
        '=' => (K::KEY_EQUAL, false),
        '+' => (K::KEY_EQUAL, true),
        '[' => (K::KEY_LEFTBRACE, false),
        '{' => (K::KEY_LEFTBRACE, true),
        ']' => (K::KEY_RIGHTBRACE, false),
        '}' => (K::KEY_RIGHTBRACE, true),
        '\\' => (K::KEY_BACKSLASH, false),
        '|' => (K::KEY_BACKSLASH, true),
        ';' => (K::KEY_SEMICOLON, false),
        ':' => (K::KEY_SEMICOLON, true),
        '\'' => (K::KEY_APOSTROPHE, false),
        '"' => (K::KEY_APOSTROPHE, true),
        ',' => (K::KEY_COMMA, false),
        '<' => (K::KEY_COMMA, true),
        '.' => (K::KEY_DOT, false),
        '>' => (K::KEY_DOT, true),
        '/' => (K::KEY_SLASH, false),
        '?' => (K::KEY_SLASH, true),
        '`' => (K::KEY_GRAVE, false),
        '~' => (K::KEY_GRAVE, true),
        '!' => (K::KEY_1, true),
        '@' => (K::KEY_2, true),
        '#' => (K::KEY_3, true),
        '$' => (K::KEY_4, true),
        '%' => (K::KEY_5, true),
        '^' => (K::KEY_6, true),
        '&' => (K::KEY_7, true),
        '*' => (K::KEY_8, true),
        '(' => (K::KEY_9, true),
        ')' => (K::KEY_0, true),
        _ => return None,
    })
}

/// Take a screenshot through the portal. The portal writes a file; read it and remove it.
pub async fn portal_capture() -> Result<image::RgbaImage> {
    use ashpd::desktop::screenshot::Screenshot;
    let req = Screenshot::request()
        .interactive(false)
        .modal(false)
        .send()
        .await
        .context("the screenshot portal isn't available")?;
    let shot = req.response().context("the screenshot was refused")?;
    let uri = shot.uri().to_string();
    let path = uri
        .strip_prefix("file://")
        .unwrap_or(&uri)
        .replace("%20", " ");
    let img = image::open(&path).with_context(|| format!("reading the screenshot {path}"))?;
    // It was taken for Pigeon; don't leave it in the user's folders.
    let _ = std::fs::remove_file(&path);
    Ok(img.to_rgba8())
}

#[async_trait]
impl Desktop for Wayland {
    fn name(&self) -> String {
        "Wayland (portal + uinput)".into()
    }
    async fn capture(&self) -> Result<image::RgbaImage> {
        let img = portal_capture().await?;
        *self.size.lock().unwrap() = (img.width(), img.height());
        Ok(img)
    }
    fn cursor(&self) -> Option<(i32, i32)> {
        None
    }
    fn move_to(&self, x: i32, y: i32) -> Result<()> {
        let (w, h) = *self.size.lock().unwrap();
        if w == 0 || h == 0 {
            bail!("take a screenshot first, so positions can be mapped to the screen");
        }
        let ax = (x.clamp(0, w as i32 - 1) as i64 * ABS_MAX as i64 / (w as i64 - 1).max(1)) as i32;
        let ay = (y.clamp(0, h as i32 - 1) as i64 * ABS_MAX as i64 / (h as i64 - 1).max(1)) as i32;
        self.with_dev(|d| {
            d.emit(&[
                InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_X.0, ax),
                InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_Y.0, ay),
            ])
        })
    }
    fn button(&self, b: MouseButton, d: Dir) -> Result<()> {
        let code = match b {
            MouseButton::Left => KeyCode::BTN_LEFT,
            MouseButton::Right => KeyCode::BTN_RIGHT,
            MouseButton::Middle => KeyCode::BTN_MIDDLE,
        };
        match d {
            Dir::Press => self.emit_key(code, 1),
            Dir::Release => self.emit_key(code, 0),
            Dir::Click => self.tap(code),
        }
    }
    fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
        // REL_WHEEL is positive upwards.
        self.with_dev(|d| {
            let mut ev = Vec::new();
            if dy != 0 {
                ev.push(InputEvent::new(
                    EventType::RELATIVE.0,
                    RelativeAxisCode::REL_WHEEL.0,
                    -dy,
                ));
            }
            if dx != 0 {
                ev.push(InputEvent::new(
                    EventType::RELATIVE.0,
                    RelativeAxisCode::REL_HWHEEL.0,
                    dx,
                ));
            }
            d.emit(&ev)
        })
    }
    fn key(&self, k: &Key, d: Dir) -> Result<()> {
        let (c, shift) = code(k)?;
        if shift && d != Dir::Release {
            self.emit_key(KeyCode::KEY_LEFTSHIFT, 1)?;
        }
        let r = match d {
            Dir::Press => self.emit_key(c, 1),
            Dir::Release => self.emit_key(c, 0),
            Dir::Click => self.tap(c),
        };
        if shift && d != Dir::Press {
            self.emit_key(KeyCode::KEY_LEFTSHIFT, 0)?;
        }
        r
    }
    fn type_text(&self, text: &str) -> Result<()> {
        // Check everything first so nothing is half-typed.
        if let Some(bad) = text.chars().find(|c| char_code(*c).is_none()) {
            bail!(
                "can't type '{bad}' with the virtual keyboard (it types US-layout ASCII); type the rest and paste or skip that character"
            );
        }
        for c in text.chars() {
            self.key(&Key::Char(c), Dir::Click)?;
            std::thread::sleep(Duration::from_millis(4));
        }
        Ok(())
    }
    fn release_all(&self) {
        let held = std::mem::take(&mut *self.held.lock().unwrap());
        if let Ok(mut g) = self.dev.lock()
            && let Some(d) = g.as_mut()
        {
            let ev: Vec<InputEvent> = held
                .iter()
                .map(|c| InputEvent::new(EventType::KEY.0, c.0, 0))
                .collect();
            let _ = d.emit(&ev);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn us_layout() {
        assert_eq!(char_code('a'), Some((KeyCode::KEY_A, false)));
        assert_eq!(char_code('Z'), Some((KeyCode::KEY_Z, true)));
        assert_eq!(char_code('?'), Some((KeyCode::KEY_SLASH, true)));
        assert_eq!(char_code('é'), None);
        assert_eq!(code(&Key::F(12)).unwrap().0, KeyCode::KEY_F12);
        assert_eq!(code(&Key::F(13)).unwrap().0, KeyCode::KEY_F13);
    }
}
