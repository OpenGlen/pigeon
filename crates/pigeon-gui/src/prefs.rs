//! Desktop-only preferences (`<state>/desktop.json`); shared settings live in config.toml.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Prefs {
    pub zoom: Option<f32>,
    /// Desktop notifications for approvals while the window isn't focused (default on).
    pub notifications: Option<bool>,
}

fn path() -> Option<std::path::PathBuf> {
    pigeon_config::Dirs::detect()
        .ok()
        .map(|d| d.state.join("desktop.json"))
}

pub fn load() -> Prefs {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn update(f: impl FnOnce(&mut Prefs)) {
    let mut p = load();
    f(&mut p);
    if let Some(file) = path() {
        if let Some(d) = file.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(file, serde_json::to_string_pretty(&p).unwrap_or_default());
    }
}

static NOTIFY: AtomicBool = AtomicBool::new(true);

pub fn init() {
    NOTIFY.store(load().notifications.unwrap_or(true), Ordering::Relaxed);
}

pub fn notifications() -> bool {
    NOTIFY.load(Ordering::Relaxed)
}

pub fn set_notifications(on: bool) {
    NOTIFY.store(on, Ordering::Relaxed);
    update(|p| p.notifications = Some(on));
}

/// Show a desktop notification; failures (no notification service) are only logged.
pub fn notify(title: &str, body: &str) {
    if !notifications() {
        return;
    }
    let (title, body) = (title.to_string(), body.to_string());
    // The D-Bus call can block briefly; keep it off the UI thread.
    std::thread::spawn(move || {
        let r = notify_rust::Notification::new()
            .appname("Pigeon")
            .summary(&title)
            .body(&body)
            .show();
        if let Err(e) = r {
            eprintln!("pigeon-desktop: notification failed: {e}");
        }
    });
}
