//! Input through enigo (Windows SendInput, macOS CGEvent, X11) and capture
//! through the X server on Linux or xcap on macOS and Windows.

use std::sync::Mutex;

use anyhow::{Context, Result, anyhow};
use async_trait::async_trait;
use enigo::{Axis, Coordinate, Direction, Enigo, Keyboard, Mouse, Settings};

use crate::desktop::{Desktop, Dir, Key, MouseButton};

pub struct Native {
    enigo: Mutex<Enigo>,
    /// Screen pixels per input unit (macOS points are 2 pixels on Retina).
    scale: f64,
    /// Where the captured screen starts, in input units.
    origin: (i32, i32),
    held: Mutex<Vec<Key>>,
}

// enigo's handles are used from one task at a time behind the Mutex.
unsafe impl Send for Native {}
unsafe impl Sync for Native {}

fn dir(d: Dir) -> Direction {
    match d {
        Dir::Press => Direction::Press,
        Dir::Release => Direction::Release,
        Dir::Click => Direction::Click,
    }
}

fn key(k: &Key) -> enigo::Key {
    use enigo::Key as E;
    match k {
        Key::Char(c) => E::Unicode(*c),
        Key::Enter => E::Return,
        Key::Tab => E::Tab,
        Key::Escape => E::Escape,
        Key::Backspace => E::Backspace,
        Key::Delete => E::Delete,
        #[cfg(not(target_os = "macos"))]
        Key::Insert => E::Insert,
        #[cfg(target_os = "macos")]
        Key::Insert => E::Help,
        Key::Space => E::Space,
        Key::Up => E::UpArrow,
        Key::Down => E::DownArrow,
        Key::Left => E::LeftArrow,
        Key::Right => E::RightArrow,
        Key::Home => E::Home,
        Key::End => E::End,
        Key::PageUp => E::PageUp,
        Key::PageDown => E::PageDown,
        Key::F(n) => match n {
            1 => E::F1,
            2 => E::F2,
            3 => E::F3,
            4 => E::F4,
            5 => E::F5,
            6 => E::F6,
            7 => E::F7,
            8 => E::F8,
            9 => E::F9,
            10 => E::F10,
            11 => E::F11,
            12 => E::F12,
            13 => E::F13,
            14 => E::F14,
            15 => E::F15,
            16 => E::F16,
            17 => E::F17,
            18 => E::F18,
            19 => E::F19,
            _ => E::F20,
        },
        Key::Ctrl => E::Control,
        Key::Alt => E::Alt,
        Key::Shift => E::Shift,
        Key::Meta => E::Meta,
    }
}

impl Native {
    pub fn open() -> Result<Self> {
        let enigo =
            Enigo::new(&Settings::default()).map_err(|e| anyhow!("can't control input: {e}"))?;
        let (scale, origin) = screen_geometry();
        Ok(Self {
            enigo: Mutex::new(enigo),
            scale,
            origin,
            held: Mutex::new(Vec::new()),
        })
    }
    fn to_input(&self, x: i32, y: i32) -> (i32, i32) {
        (
            self.origin.0 + (x as f64 / self.scale).round() as i32,
            self.origin.1 + (y as f64 / self.scale).round() as i32,
        )
    }
}

#[cfg(target_os = "linux")]
fn screen_geometry() -> (f64, (i32, i32)) {
    (1.0, (0, 0))
}

#[cfg(not(target_os = "linux"))]
fn screen_geometry() -> (f64, (i32, i32)) {
    // The primary monitor is the one captured.
    let m = xcap::Monitor::all().ok().and_then(|all| {
        let p = all
            .iter()
            .position(|m| m.is_primary().unwrap_or(false))
            .unwrap_or(0);
        all.into_iter().nth(p)
    });
    match m {
        Some(m) => (
            m.scale_factor().unwrap_or(1.0) as f64,
            (m.x().unwrap_or(0), m.y().unwrap_or(0)),
        ),
        None => (1.0, (0, 0)),
    }
}

#[async_trait]
impl Desktop for Native {
    fn name(&self) -> String {
        if cfg!(target_os = "linux") {
            "X11".into()
        } else {
            "native".into()
        }
    }
    async fn capture(&self) -> Result<image::RgbaImage> {
        tokio::task::spawn_blocking(capture_blocking).await?
    }
    fn cursor(&self) -> Option<(i32, i32)> {
        let (x, y) = self.enigo.lock().ok()?.location().ok()?;
        Some((
            ((x - self.origin.0) as f64 * self.scale).round() as i32,
            ((y - self.origin.1) as f64 * self.scale).round() as i32,
        ))
    }
    fn move_to(&self, x: i32, y: i32) -> Result<()> {
        let (ix, iy) = self.to_input(x, y);
        self.enigo
            .lock()
            .unwrap()
            .move_mouse(ix, iy, Coordinate::Abs)
            .map_err(|e| anyhow!("{e}"))
    }
    fn button(&self, b: MouseButton, d: Dir) -> Result<()> {
        let b = match b {
            MouseButton::Left => enigo::Button::Left,
            MouseButton::Right => enigo::Button::Right,
            MouseButton::Middle => enigo::Button::Middle,
        };
        self.enigo
            .lock()
            .unwrap()
            .button(b, dir(d))
            .map_err(|e| anyhow!("{e}"))
    }
    fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
        let mut e = self.enigo.lock().unwrap();
        if dy != 0 {
            e.scroll(dy, Axis::Vertical).map_err(|e| anyhow!("{e}"))?;
        }
        if dx != 0 {
            e.scroll(dx, Axis::Horizontal).map_err(|e| anyhow!("{e}"))?;
        }
        Ok(())
    }
    fn key(&self, k: &Key, d: Dir) -> Result<()> {
        {
            let mut held = self.held.lock().unwrap();
            match d {
                Dir::Press => held.push(k.clone()),
                Dir::Release => held.retain(|h| h != k),
                Dir::Click => {}
            }
        }
        self.enigo
            .lock()
            .unwrap()
            .key(key(k), dir(d))
            .map_err(|e| anyhow!("{e}"))
    }
    fn type_text(&self, text: &str) -> Result<()> {
        self.enigo
            .lock()
            .unwrap()
            .text(text)
            .map_err(|e| anyhow!("{e}"))
    }
    fn release_all(&self) {
        let held = std::mem::take(&mut *self.held.lock().unwrap());
        if let Ok(mut e) = self.enigo.lock() {
            for k in held.iter().rev() {
                let _ = e.key(key(k), Direction::Release);
            }
            for b in [
                enigo::Button::Left,
                enigo::Button::Right,
                enigo::Button::Middle,
            ] {
                let _ = e.button(b, Direction::Release);
            }
        }
    }
}

/// X11: the root window through the X server.
#[cfg(target_os = "linux")]
pub fn capture_blocking() -> Result<image::RgbaImage> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};
    let (conn, n) = x11rb::connect(None).context("can't connect to the X server")?;
    let screen = &conn.setup().roots[n];
    let (w, h) = (screen.width_in_pixels, screen.height_in_pixels);
    let reply = conn
        .get_image(ImageFormat::Z_PIXMAP, screen.root, 0, 0, w, h, !0)?
        .reply()
        .context("the X server refused the screenshot")?;
    let data = reply.data;
    let bpp = data.len() / (w as usize * h as usize).max(1);
    if bpp < 3 {
        anyhow::bail!("unsupported X11 pixel format ({bpp} bytes per pixel)");
    }
    let mut img = image::RgbaImage::new(w as u32, h as u32);
    for (i, px) in img.pixels_mut().enumerate() {
        let o = i * bpp;
        // Little-endian 24/32-bit: B, G, R, (X).
        *px = image::Rgba([data[o + 2], data[o + 1], data[o], 255]);
    }
    Ok(img)
}

/// macOS and Windows: the primary monitor through xcap.
#[cfg(not(target_os = "linux"))]
pub fn capture_blocking() -> Result<image::RgbaImage> {
    let all = xcap::Monitor::all().map_err(|e| anyhow!("can't list monitors: {e}"))?;
    let p = all
        .iter()
        .position(|m| m.is_primary().unwrap_or(false))
        .unwrap_or(0);
    let m = all.into_iter().nth(p).context("no monitor")?;
    let img = m.capture_image().map_err(|e| {
        anyhow!("can't capture the screen: {e}{}", if cfg!(target_os = "macos") { " (allow Screen Recording for your terminal in System Settings › Privacy & Security)" } else { "" })
    })?;
    // xcap may use its own `image` version: rebuild from raw bytes.
    let (w, h) = (img.width(), img.height());
    image::RgbaImage::from_raw(w, h, img.into_raw()).context("bad capture")
}
