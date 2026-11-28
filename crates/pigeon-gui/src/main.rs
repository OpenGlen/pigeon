//! Pigeon Desktop: an agent control center built with GPUI.

mod theme;
mod ui;
mod views;

use gpui_kit::component::TitleBar;
use gpui_kit::{
    App, AppContext, Bounds, KeyBinding, WindowBounds, WindowDecorations, WindowOptions, actions,
    px, size,
};

actions!(pigeon, [Quit]);

fn main() {
    gpui_kit::application().run(|cx: &mut App| {
        gpui_kit::init(cx);
        theme::load_fonts(cx);
        theme::apply(cx);
        cx.bind_keys([KeyBinding::new("ctrl-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());

        let bounds = Bounds::centered(None, size(px(1240.), px(780.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(900.), px(560.))),
            app_id: Some("dev.pigeon.desktop".into()),
            // Draw our own title bar (with the window buttons) instead of the
            // desktop adding its own above it. Matters on Wayland desktops such as COSMIC.
            window_decorations: Some(WindowDecorations::Client),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, |_, cx| cx.new(views::shell::Shell::new))
            .expect("could not open the Pigeon window");
        cx.activate(true);
    });
}
