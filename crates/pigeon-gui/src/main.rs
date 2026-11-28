// No console window behind the app on Windows (release builds).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! Pigeon Desktop: an agent control center built with GPUI.

mod prefs;
#[cfg(test)]
mod snapshot_tests;
mod state;
mod theme;
mod ui;
mod views;

use gpui_kit::component::TitleBar;
use gpui_kit::{
    App, AppContext, Bounds, KeyBinding, WindowBounds, WindowDecorations, WindowOptions, actions,
    size,
};

actions!(pigeon, [Quit]);

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            theme::load_fonts(cx);
            prefs::init();
            theme::load_zoom();
            theme::load_theme();
            theme::apply(cx);
            cx.bind_keys([KeyBinding::new("ctrl-q", Quit, None)]);
            views::shell::bind_keys(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());

            let bounds = Bounds::centered(None, size(gpui_kit::px(1240.), gpui_kit::px(780.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(gpui_kit::px(900.), gpui_kit::px(560.))),
                app_id: Some("dev.pigeon.desktop".into()),
                // Draw our own title bar (with the window buttons) instead of the
                // desktop adding its own above it. Matters on Wayland desktops such as COSMIC.
                window_decorations: Some(WindowDecorations::Client),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                theme::apply_zoom(window, cx);
                cx.new(|cx| views::shell::Shell::new(window, cx))
            })
            .expect("could not open the Pigeon window");
            cx.activate(true);
        });
}
