//! Pigeon's computer use: screenshots and mouse/keyboard control through one
//! `computer` tool. The backend is chosen at runtime, with no settings:
//! Wayland → desktop portal + uinput; X11, macOS, Windows → native input.

pub mod desktop;
pub mod fake;
pub mod native;
pub mod tool;
#[cfg(target_os = "linux")]
pub mod wayland;

use std::sync::Arc;

pub use desktop::{Desktop, Dir, Key, MouseButton, parse_combo};
pub use tool::{ComputerTool, Opener, Options};

/// The desktop of this session, picked by what works here.
pub fn open_desktop() -> anyhow::Result<Arc<dyn Desktop>> {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return Ok(Arc::new(wayland::Wayland::new()));
        }
        if std::env::var_os("DISPLAY").is_some() {
            return Ok(Arc::new(native::Native::open()?));
        }
        anyhow::bail!("there is no graphical session (neither WAYLAND_DISPLAY nor DISPLAY is set)")
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Arc::new(native::Native::open()?))
    }
}

/// Give an agent the `computer` tool.
pub fn attach(tools: &mut pigeon_core::ToolRegistry, opts: Options) {
    let open: Opener = Arc::new(open_desktop);
    tools.register(Arc::new(ComputerTool::new(open, opts)));
}
