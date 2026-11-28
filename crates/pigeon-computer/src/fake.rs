//! An in-memory desktop for tests: a plain screen that records input, and a
//! way to pretend the user moved the mouse.

use std::sync::Mutex;

use anyhow::Result;
use async_trait::async_trait;

use crate::desktop::{Desktop, Dir, Key, MouseButton};

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Move(i32, i32),
    Button(MouseButton, Dir),
    Scroll(i32, i32),
    Key(Key, Dir),
    Text(String),
    ReleaseAll,
}

pub struct FakeDesktop {
    pub width: u32,
    pub height: u32,
    pub events: Mutex<Vec<Input>>,
    cursor: Mutex<(i32, i32)>,
    /// Whether `cursor()` reports a position (Wayland backends can't).
    pub knows_cursor: bool,
}

impl FakeDesktop {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            events: Mutex::new(Vec::new()),
            cursor: Mutex::new((0, 0)),
            knows_cursor: true,
        }
    }
    /// The user moves the mouse.
    pub fn user_moves(&self, x: i32, y: i32) {
        *self.cursor.lock().unwrap() = (x, y);
    }
    pub fn take(&self) -> Vec<Input> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }
    fn push(&self, i: Input) {
        self.events.lock().unwrap().push(i);
    }
}

#[async_trait]
impl Desktop for FakeDesktop {
    fn name(&self) -> String {
        "fake".into()
    }
    async fn capture(&self) -> Result<image::RgbaImage> {
        // A gradient, so crops differ from the full screen.
        Ok(image::RgbaImage::from_fn(
            self.width,
            self.height,
            |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255]),
        ))
    }
    fn cursor(&self) -> Option<(i32, i32)> {
        self.knows_cursor.then(|| *self.cursor.lock().unwrap())
    }
    fn move_to(&self, x: i32, y: i32) -> Result<()> {
        *self.cursor.lock().unwrap() = (x, y);
        self.push(Input::Move(x, y));
        Ok(())
    }
    fn button(&self, b: MouseButton, d: Dir) -> Result<()> {
        self.push(Input::Button(b, d));
        Ok(())
    }
    fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
        self.push(Input::Scroll(dx, dy));
        Ok(())
    }
    fn key(&self, k: &Key, d: Dir) -> Result<()> {
        self.push(Input::Key(k.clone(), d));
        Ok(())
    }
    fn type_text(&self, text: &str) -> Result<()> {
        self.push(Input::Text(text.into()));
        Ok(())
    }
    fn release_all(&self) {
        self.push(Input::ReleaseAll);
    }
}
