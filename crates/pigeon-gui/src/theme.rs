//! Design tokens (Raycast design language, from awesome-design-md), applied
//! to gpui-component's theme so its widgets match the mockups.

use std::borrow::Cow;

use gpui_kit::component::{Theme, ThemeMode};
use std::sync::atomic::{AtomicU32, Ordering};

use gpui_kit::{App, Hsla, Pixels, Window, rgb};

// ------------------------------------------------------------------ zoom

static ZOOM: AtomicU32 = AtomicU32::new(0x3f80_0000); // 1.0f32
pub const ZOOM_MIN: f32 = 0.6;
pub const ZOOM_MAX: f32 = 2.0;

/// Current UI zoom (1.0 = 100%).
pub fn zoom() -> f32 {
    f32::from_bits(ZOOM.load(Ordering::Relaxed))
}

/// A size in the app's layout: logical pixels scaled by the zoom.
pub fn px(v: f32) -> Pixels {
    gpui_kit::px(v * zoom())
}

fn zoom_file() -> Option<std::path::PathBuf> {
    pigeon_config::Dirs::detect()
        .ok()
        .map(|d| d.state.join("desktop-zoom"))
}

/// Zoom saved from the last run.
pub fn load_zoom() {
    let z = zoom_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|s| s.trim().parse::<f32>().ok())
        .unwrap_or(1.0);
    ZOOM.store(z.clamp(ZOOM_MIN, ZOOM_MAX).to_bits(), Ordering::Relaxed);
}

/// Set the zoom, rescale widget text, save it and redraw.
pub fn set_zoom(z: f32, window: &mut Window, cx: &mut App) {
    let z = (z.clamp(ZOOM_MIN, ZOOM_MAX) * 10.).round() / 10.;
    ZOOM.store(z.to_bits(), Ordering::Relaxed);
    apply_zoom(window, cx);
    if let Some(f) = zoom_file() {
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(f, format!("{z}"));
    }
    window.refresh();
}

/// Root font size and widget text follow the zoom.
pub fn apply_zoom(window: &mut Window, cx: &mut App) {
    window.set_rem_size(px(16.));
    Theme::global_mut(cx).font_size = px(13.);
}

/// Colors and sizes used across the app.
#[derive(Clone, Copy)]
pub struct Tokens {
    pub canvas: Hsla,
    pub s1: Hsla,
    pub s2: Hsla,
    pub s3: Hsla,
    pub s4: Hsla,
    pub s5: Hsla,
    pub line: Hsla,
    pub line2: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub dim: Hsla,
    pub white: Hsla,
    pub yellow: Hsla,
    pub red: Hsla,
    pub green: Hsla,
    pub blue: Hsla,
    pub radius: Pixels,
    pub radius_lg: Pixels,
}

pub const UI_FONT: &str = "Inter";
pub const MONO_FONT: &str = "JetBrains Mono";

pub fn tokens() -> Tokens {
    let c = |hex: u32| -> Hsla { rgb(hex).into() };
    Tokens {
        canvas: c(0x07080a),
        s1: c(0x0d0d0d),
        s2: c(0x101111),
        s3: c(0x121212),
        s4: c(0x18191b),
        s5: c(0x1f2022),
        line: c(0x242728),
        line2: c(0x2e3133),
        text: c(0xf4f4f6),
        muted: c(0x9c9da0),
        dim: c(0x6b6d70),
        white: c(0xffffff),
        yellow: c(0xffc533),
        red: c(0xff6161),
        green: c(0x59d499),
        blue: c(0x57c1ff),
        radius: px(8.),
        radius_lg: px(10.),
    }
}

/// Fonts shipped with the app (SIL Open Font License; see assets/fonts).
pub fn load_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/Inter-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Inter-Medium.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Inter-SemiBold.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf")),
    ];
    if let Err(e) = cx.text_system().add_fonts(fonts) {
        eprintln!("pigeon-desktop: could not load bundled fonts: {e}");
    }
}

/// Dark theme from the tokens. Light and the TUI themes arrive in G6.
pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let t = tokens();
    let theme = Theme::global_mut(cx);
    theme.font_family = UI_FONT.into();
    theme.mono_font_family = MONO_FONT.into();
    theme.font_size = px(13.);
    theme.radius = t.radius;
    theme.radius_lg = t.radius_lg;

    let c = &mut theme.colors;
    c.background = t.canvas;
    c.foreground = t.text;
    c.border = t.line;
    c.muted = t.s3;
    c.muted_foreground = t.muted;
    c.accent = t.s4;
    c.accent_foreground = t.text;
    c.ring = t.blue;
    c.selection = t.blue.opacity(0.3);
    c.caret = t.white;
    c.input = t.line2;
    c.popover = t.s2;
    c.popover_foreground = t.text;
    c.overlay = t.canvas.opacity(0.6);

    c.primary = t.white;
    c.primary_hover = t.text;
    c.primary_active = t.muted;
    c.primary_foreground = t.canvas;
    c.button_primary = t.white;
    c.button_primary_hover = t.text;
    c.button_primary_active = t.muted;
    c.button_primary_foreground = t.canvas;
    c.secondary = t.s3;
    c.secondary_hover = t.s4;
    c.secondary_active = t.s5;
    c.secondary_foreground = t.text;

    c.danger = t.red;
    c.warning = t.yellow;
    c.success = t.green;
    c.info = t.blue;

    c.title_bar = t.s1;
    c.title_bar_border = t.line;
    c.sidebar = t.s1;
    c.sidebar_border = t.line;
    c.sidebar_foreground = t.muted;
    c.sidebar_accent = t.s4;
    c.sidebar_accent_foreground = t.text;
    c.status_bar = t.s1;
    c.status_bar_border = t.line;
    c.list = t.canvas;
    c.list_hover = t.s3;
    c.list_active = t.s4;
    c.list_active_border = t.line2;
    c.scrollbar_thumb = t.line2;
    c.scrollbar_thumb_hover = t.dim;
    c.window_border = t.line2;
    cx.refresh_windows();
}
