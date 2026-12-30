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

/// Zoom saved from the last run.
pub fn load_zoom() {
    let z = crate::prefs::load().zoom.unwrap_or(1.0);
    ZOOM.store(z.clamp(ZOOM_MIN, ZOOM_MAX).to_bits(), Ordering::Relaxed);
}

/// Set the zoom, rescale widget text, save it and redraw.
pub fn set_zoom(z: f32, window: &mut Window, cx: &mut App) {
    let z = (z.clamp(ZOOM_MIN, ZOOM_MAX) * 10.).round() / 10.;
    ZOOM.store(z.to_bits(), Ordering::Relaxed);
    apply_zoom(window, cx);
    crate::prefs::update(|p| p.zoom = Some(z));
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
    // Nothing uses it now; themes still define it.
    #[allow(dead_code)]
    pub purple: Hsla,
    pub add_bg: Hsla,
    pub add_fg: Hsla,
    pub del_bg: Hsla,
    pub del_fg: Hsla,
    pub dark: bool,
    pub radius: Pixels,
    pub radius_lg: Pixels,
}

pub const UI_FONT: &str = "Inter";
pub const MONO_FONT: &str = "JetBrains Mono";

/// Desktop themes. Ids are shared with the TUI (`theme` in config.toml).
pub const THEMES: &[(&str, &str)] = &[
    ("pigeon-dark", "Pigeon Dark"),
    ("pigeon-light", "Pigeon Light"),
    ("high-contrast", "High Contrast"),
    ("dusk", "Dusk"),
];

/// Order: canvas s1 s2 s3 s4 s5 line line2 text muted dim strong yellow red green blue purple add_bg add_fg del_bg del_fg
fn palette(id: &str) -> ([u32; 21], bool) {
    match id {
        "pigeon-light" => (
            [
                0xf6f6f7, 0xffffff, 0xfbfbfc, 0xf1f1f3, 0xe8e8ec, 0xdfdfe4, 0xe2e2e7, 0xd2d2d9,
                0x16171a, 0x55575e, 0x6a6c74, 0x111214, 0xa36f00, 0xc93636, 0x1b8553, 0x1b6fc2,
                0x7448a8, 0xdcf2e1, 0x174f28, 0xfae1e1, 0x7a1c1c,
            ],
            false,
        ),
        "high-contrast" => (
            [
                0x000000, 0x000000, 0x0a0a0a, 0x141414, 0x222222, 0x2e2e2e, 0x8a8a8a, 0xe6e6e6,
                0xffffff, 0xe6e6e6, 0xc4c4c4, 0xffffff, 0xffd400, 0xff6060, 0x4dff6a, 0x00e1ff,
                0xff9dff, 0x00380f, 0xa4ffb5, 0x470000, 0xffb8b8,
            ],
            true,
        ),
        "dusk" => (
            [
                0x1d1a2c, 0x232035, 0x27243b, 0x2b2741, 0x2f2a47, 0x3a3452, 0x3a3452, 0x4a4366,
                0xe7e2f5, 0xb3adc9, 0x968faf, 0xffffff, 0xf1cd8a, 0xf19aa9, 0x9edb98, 0x8fd3c8,
                0xc6a5ff, 0x223829, 0xcbf0c6, 0x42253a, 0xf6c8d4,
            ],
            true,
        ),
        // pigeon-dark: the Raycast design language of the mockups.
        _ => (
            [
                0x07080a, 0x0d0d0d, 0x101111, 0x121212, 0x18191b, 0x1f2022, 0x242728, 0x2e3133,
                0xf4f4f6, 0x9c9da0, 0x7c7e81, 0xffffff, 0xffc533, 0xff6161, 0x59d499, 0x57c1ff,
                0xb892e2, 0x0f2a1d, 0x9ff0c6, 0x2e1214, 0xffb3b3,
            ],
            true,
        ),
    }
}

fn build(id: &str) -> Tokens {
    let (p, dark) = palette(id);
    let c = |i: usize| -> Hsla { rgb(p[i]).into() };
    Tokens {
        canvas: c(0),
        s1: c(1),
        s2: c(2),
        s3: c(3),
        s4: c(4),
        s5: c(5),
        line: c(6),
        line2: c(7),
        text: c(8),
        muted: c(9),
        dim: c(10),
        white: c(11),
        yellow: c(12),
        red: c(13),
        green: c(14),
        blue: c(15),
        purple: c(16),
        add_bg: c(17),
        add_fg: c(18),
        del_bg: c(19),
        del_fg: c(20),
        dark,
        radius: gpui_kit::px(8.),
        radius_lg: gpui_kit::px(10.),
    }
}

static CURRENT: std::sync::RwLock<Option<(String, Tokens)>> = std::sync::RwLock::new(None);

/// Colors of the current theme.
pub fn tokens() -> Tokens {
    if let Some((_, t)) = *CURRENT.read().unwrap() {
        return t;
    }
    build("pigeon-dark")
}

pub fn theme_id() -> String {
    CURRENT
        .read()
        .unwrap()
        .as_ref()
        .map(|(i, _)| i.clone())
        .unwrap_or_else(|| "pigeon-dark".into())
}

/// Theme from config.toml (shared with the TUI); unknown ids fall back to Pigeon Dark.
pub fn load_theme() {
    let id = pigeon_config::Dirs::detect()
        .ok()
        .map(|d| d.config_file())
        .filter(|f| f.exists())
        .and_then(|f| pigeon_config::read_file(&f).ok())
        .and_then(|c| c.theme)
        .filter(|id| THEMES.iter().any(|(t, _)| t == id))
        .unwrap_or_else(|| "pigeon-dark".into());
    *CURRENT.write().unwrap() = Some((id.clone(), build(&id)));
}

/// Switch theme now (saving it is the caller's job).
pub fn set_theme(id: &str, cx: &mut App) {
    *CURRENT.write().unwrap() = Some((id.to_string(), build(id)));
    apply(cx);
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

/// The current theme's tokens applied to gpui-component's theme.
pub fn apply(cx: &mut App) {
    let t = tokens();
    Theme::change(
        if t.dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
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

    let (pbg, phover, pactive, pfg) = primary(&t);
    c.primary = pbg;
    c.primary_hover = phover;
    c.primary_active = pactive;
    c.primary_foreground = pfg;
    c.button_primary = pbg;
    c.button_primary_hover = phover;
    c.button_primary_active = pactive;
    c.button_primary_foreground = pfg;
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
    // Components read their own resolved copy of these colors.
    theme.tokens = (&theme.colors).into();
    cx.refresh_windows();
}

/// Primary buttons: a raised surface with light text on dark themes (not
/// bright white), and dark ink on light themes. (background, hover, pressed, text)
pub fn primary(t: &Tokens) -> (Hsla, Hsla, Hsla, Hsla) {
    let shade = |c: Hsla, dl: f32| Hsla {
        l: (c.l + dl).clamp(0.0, 1.0),
        ..c
    };
    if t.dark {
        let bg = shade(t.s5, 0.04);
        (bg, shade(bg, 0.05), shade(bg, -0.03), t.white)
    } else {
        (t.text, shade(t.text, 0.12), shade(t.text, 0.2), t.canvas)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(hex: u32) -> f64 {
        let ch = |v: u32| {
            let c = v as f64 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(hex >> 16 & 0xff) + 0.7152 * ch(hex >> 8 & 0xff) + 0.0722 * ch(hex & 0xff)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// WCAG: body text AAA (7:1), secondary text AA (4.5:1), on every surface it's drawn on.
    #[test]
    fn every_theme_is_readable() {
        for (id, _) in THEMES {
            let (p, _) = palette(id);
            for surface in [0, 1, 2, 3] {
                assert!(
                    contrast(p[8], p[surface]) >= 7.0,
                    "{id}: text on surface {surface}"
                );
                assert!(
                    contrast(p[9], p[surface]) >= 4.5,
                    "{id}: muted text on surface {surface}"
                );
                assert!(
                    contrast(p[10], p[surface]) >= 4.5,
                    "{id}: dim text on surface {surface}"
                );
            }
        }
    }
}
