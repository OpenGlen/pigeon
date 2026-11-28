//! Copy text to the system clipboard.
//!
//! Linux: `wl-copy` (Wayland), then `xclip` / `xsel` (X11). macOS: `pbcopy`.
//! Windows: the `arboard` crate. These keep the text after Pigeon exits.
//! An OSC 52 escape is also sent, which reaches the local clipboard over SSH
//! and inside tmux in terminals that support it.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn run(cmd: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(cmd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take()
        && stdin.write_all(text.as_bytes()).is_err()
    {
        return false;
    }
    // wl-copy and xclip fork a background owner and return quickly.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => return false,
        }
    }
    true
}

fn native(text: &str) -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        return run("pbcopy", &[], text).then_some("pbcopy");
    }
    #[cfg(windows)]
    {
        if let Ok(mut c) = arboard::Clipboard::new() {
            if c.set_text(text.to_string()).is_ok() {
                return Some("clipboard");
            }
        }
        return None;
    }
    #[allow(unreachable_code)]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() && run("wl-copy", &[], text) {
            return Some("wl-copy");
        }
        if std::env::var_os("DISPLAY").is_some() {
            if run("xclip", &["-selection", "clipboard"], text) {
                return Some("xclip");
            }
            if run("xsel", &["--clipboard", "--input"], text) {
                return Some("xsel");
            }
        }
        None
    }
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn osc52(text: &str) {
    // Terminals limit OSC 52 payloads; skip very large copies.
    if text.len() > 100_000 {
        return;
    }
    let seq = format!("\x1b]52;c;{}\x07", base64(text.as_bytes()));
    let seq = if std::env::var_os("TMUX").is_some() {
        format!("\x1bPtmux;{}\x1b\\", seq.replace('\x1b', "\x1b\x1b"))
    } else {
        seq
    };
    let mut out = std::io::stdout();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

/// Copy `text`; returns how it was copied, or an explanation when no system
/// clipboard tool worked (OSC 52 may still have worked).
pub fn copy(text: &str) -> Result<&'static str, String> {
    osc52(text);
    match native(text) {
        Some(m) => Ok(m),
        None => Err(if cfg!(target_os = "linux") {
            "no clipboard tool found (install wl-clipboard or xclip); sent it through the terminal instead".into()
        } else {
            "the system clipboard was not available; sent it through the terminal instead".into()
        }),
    }
}

/// The image on the system clipboard, if any (X11, Wayland, macOS, Windows).
pub fn read_image() -> Option<image::DynamicImage> {
    let mut c = arboard::Clipboard::new().ok()?;
    let img = c.get_image().ok()?;
    let buf =
        image::RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.into_owned())?;
    Some(image::DynamicImage::ImageRgba8(buf))
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_reference() {
        assert_eq!(super::base64(b""), "");
        assert_eq!(super::base64(b"f"), "Zg==");
        assert_eq!(super::base64(b"fo"), "Zm8=");
        assert_eq!(super::base64(b"foo"), "Zm9v");
        assert_eq!(super::base64("héllo".as_bytes()), "aMOpbGxv");
    }
}
