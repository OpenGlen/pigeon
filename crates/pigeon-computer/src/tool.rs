//! `computer`: the agent looks at the screen and uses the mouse and keyboard.
//! Coordinates are pixels of the last screenshot; Pigeon maps them to the screen.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use pigeon_core::{Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
use serde_json::{Value, json};

use crate::desktop::{Desktop, Dir, Key, MouseButton, parse_combo};

const OBSERVE: &[&str] = &["screenshot", "zoom", "cursor_position", "wait"];
const CONTROL: &[&str] = &[
    "mouse_move",
    "left_click",
    "right_click",
    "middle_click",
    "double_click",
    "triple_click",
    "left_click_drag",
    "scroll",
    "type",
    "key",
    "hold_key",
];

/// Opens the desktop on first use (so nothing is created until needed).
pub type Opener = Arc<dyn Fn() -> anyhow::Result<Arc<dyn Desktop>> + Send + Sync>;

#[derive(Clone, Debug)]
pub struct Options {
    pub screenshot_after_action: bool,
    pub settle: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            screenshot_after_action: true,
            settle: Duration::from_millis(500),
        }
    }
}

#[derive(Default)]
struct State {
    /// Screen pixels per screenshot pixel.
    scale: f64,
    /// Screen size in pixels (from the last capture).
    screen: (u32, u32),
    /// Where Pigeon left the cursor (screen pixels), to notice the user moving it.
    left_at: Option<(i32, i32)>,
}

pub struct ComputerTool {
    open: Opener,
    desktop: tokio::sync::Mutex<Option<Arc<dyn Desktop>>>,
    state: Mutex<State>,
    opts: Options,
}

impl ComputerTool {
    pub fn new(open: Opener, opts: Options) -> Self {
        Self {
            open,
            desktop: tokio::sync::Mutex::new(None),
            state: Mutex::new(State {
                scale: 1.0,
                ..Default::default()
            }),
            opts,
        }
    }

    async fn desktop(&self) -> Result<Arc<dyn Desktop>, String> {
        let mut g = self.desktop.lock().await;
        if g.is_none() {
            *g = Some(
                (self.open)().map_err(|e| format!("Computer use isn't available here: {e:#}"))?,
            );
        }
        Ok(g.clone().unwrap())
    }

    /// Model coordinates (screenshot pixels) → screen pixels.
    fn to_screen(&self, x: f64, y: f64) -> (i32, i32) {
        let s = self.state.lock().unwrap();
        let (w, h) = s.screen;
        let sx = (x * s.scale).round() as i32;
        let sy = (y * s.scale).round() as i32;
        if w > 0 && h > 0 {
            (sx.clamp(0, w as i32 - 1), sy.clamp(0, h as i32 - 1))
        } else {
            (sx, sy)
        }
    }

    async fn screenshot(&self, d: &Arc<dyn Desktop>, ctx: &ToolCtx) -> Result<ToolOutput, String> {
        let img = d
            .capture()
            .await
            .map_err(|e| format!("Couldn't take a screenshot: {e:#}"))?;
        let (w, h) = (img.width(), img.height());
        let (r, scale) = ctx
            .images
            .store(image::DynamicImage::ImageRgba8(img))
            .map_err(|e| format!("{e:#}"))?;
        {
            let mut s = self.state.lock().unwrap();
            s.scale = scale;
            s.screen = (w, h);
        }
        let mut out = ToolOutput::ok(format!(
            "Screenshot {}×{} (screen {w}×{h}). Give coordinates in this image's pixels.",
            r.width, r.height
        ))
        .with_summary(r.label());
        out.images = vec![r];
        Ok(out)
    }

    /// Stop if the user moved the mouse since Pigeon last did.
    fn check_takeover(&self, d: &Arc<dyn Desktop>, ctx: &ToolCtx) -> Result<(), String> {
        let (Some(now), Some(was)) = (d.cursor(), self.state.lock().unwrap().left_at) else {
            return Ok(());
        };
        if (now.0 - was.0).abs() > 8 || (now.1 - was.1).abs() > 8 {
            self.state.lock().unwrap().left_at = None;
            d.release_all();
            if let Some(p) = &ctx.permissions {
                p.lock().unwrap().revoke_desktop(ToolKind::Control);
            }
            return Err("The user moved the mouse, so Pigeon stopped controlling the computer. Ask the user whether to continue before using the mouse or keyboard again.".into());
        }
        Ok(())
    }

    fn point(&self, input: &Value, key: &str) -> Result<Option<(i32, i32)>, String> {
        let v = match key {
            "" => input.get("coordinate").cloned().or_else(|| {
                let (x, y) = (input.get("x")?, input.get("y")?);
                Some(json!([x, y]))
            }),
            k => input.get(k).cloned(),
        };
        let Some(v) = v else { return Ok(None) };
        let a = v.as_array().ok_or("coordinates are [x, y]")?;
        let (x, y) = (
            a.first().and_then(Value::as_f64),
            a.get(1).and_then(Value::as_f64),
        );
        match (x, y) {
            (Some(x), Some(y)) if x >= 0.0 && y >= 0.0 => Ok(Some(self.to_screen(x, y))),
            _ => Err("coordinates are two non-negative numbers [x, y] in screenshot pixels".into()),
        }
    }

    async fn act(
        &self,
        action: &str,
        input: &Value,
        d: &Arc<dyn Desktop>,
        ctx: &ToolCtx,
    ) -> Result<String, String> {
        let e = |r: anyhow::Result<()>| r.map_err(|e| format!("{e:#}"));
        let mods = match input.get("modifiers").and_then(Value::as_str) {
            Some(m) if !m.trim().is_empty() => parse_combo(m).map_err(|e| e.to_string())?,
            _ => Vec::new(),
        };
        let at = self.point(input, "")?;
        if let Some((x, y)) = at {
            e(d.move_to(x, y))?;
        }
        let click = |b: MouseButton, n: usize| -> Result<(), String> {
            for m in &mods {
                e(d.key(m, Dir::Press))?;
            }
            let mut r = Ok(());
            for i in 0..n {
                if let Err(x) = d.button(b, Dir::Click) {
                    r = Err(format!("{x:#}"));
                    break;
                }
                if i + 1 < n {
                    std::thread::sleep(Duration::from_millis(60));
                }
            }
            for m in mods.iter().rev() {
                let _ = d.key(m, Dir::Release);
            }
            r
        };
        let done = match action {
            "mouse_move" => {
                at.ok_or("mouse_move needs `coordinate`")?;
                "Moved the mouse.".to_string()
            }
            "left_click" => click(MouseButton::Left, 1).map(|_| "Clicked.".to_string())?,
            "right_click" => click(MouseButton::Right, 1).map(|_| "Right-clicked.".to_string())?,
            "middle_click" => {
                click(MouseButton::Middle, 1).map(|_| "Middle-clicked.".to_string())?
            }
            "double_click" => click(MouseButton::Left, 2).map(|_| "Double-clicked.".to_string())?,
            "triple_click" => click(MouseButton::Left, 3).map(|_| "Triple-clicked.".to_string())?,
            "left_click_drag" => {
                let from = self
                    .point(input, "start_coordinate")?
                    .or(at)
                    .ok_or("left_click_drag needs `start_coordinate` and `coordinate`")?;
                let to = at.ok_or("left_click_drag needs `coordinate` (where to drop)")?;
                e(d.move_to(from.0, from.1))?;
                e(d.button(MouseButton::Left, Dir::Press))?;
                // Move in steps so apps see a drag.
                for i in 1..=10 {
                    let x = from.0 + (to.0 - from.0) * i / 10;
                    let y = from.1 + (to.1 - from.1) * i / 10;
                    std::thread::sleep(Duration::from_millis(15));
                    if let Err(x) = d.move_to(x, y) {
                        let _ = d.button(MouseButton::Left, Dir::Release);
                        return Err(format!("{x:#}"));
                    }
                }
                e(d.button(MouseButton::Left, Dir::Release))?;
                "Dragged.".to_string()
            }
            "scroll" => {
                let n = input
                    .get("amount")
                    .and_then(Value::as_i64)
                    .unwrap_or(3)
                    .clamp(1, 50) as i32;
                let (dx, dy) = match input
                    .get("direction")
                    .and_then(Value::as_str)
                    .unwrap_or("down")
                {
                    "up" => (0, -n),
                    "down" => (0, n),
                    "left" => (-n, 0),
                    "right" => (n, 0),
                    o => {
                        return Err(format!(
                            "scroll direction '{o}': use up, down, left or right"
                        ));
                    }
                };
                for m in &mods {
                    e(d.key(m, Dir::Press))?;
                }
                let r = d.scroll(dx, dy);
                for m in mods.iter().rev() {
                    let _ = d.key(m, Dir::Release);
                }
                e(r)?;
                format!(
                    "Scrolled {} by {n}.",
                    input
                        .get("direction")
                        .and_then(Value::as_str)
                        .unwrap_or("down")
                )
            }
            "type" => {
                let t = input
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or("type needs `text`")?;
                e(d.type_text(t))?;
                format!("Typed {} characters.", t.chars().count())
            }
            "key" => {
                let spec = input
                    .get("text")
                    .or_else(|| input.get("keys"))
                    .and_then(Value::as_str)
                    .ok_or("key needs `text` (e.g. \"ctrl+s\", \"Return\")")?;
                let keys = parse_combo(spec).map_err(|e| e.to_string())?;
                press_combo(d, &keys)?;
                format!("Pressed {spec}.")
            }
            "hold_key" => {
                let spec = input
                    .get("text")
                    .or_else(|| input.get("keys"))
                    .and_then(Value::as_str)
                    .ok_or("hold_key needs `text`")?;
                let secs = input
                    .get("duration")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0)
                    .clamp(0.1, 10.0);
                let keys = parse_combo(spec).map_err(|e| e.to_string())?;
                for k in &keys {
                    e(d.key(k, Dir::Press))?;
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs_f64(secs)) => {}
                    _ = ctx.cancel.cancelled() => {}
                }
                for k in keys.iter().rev() {
                    let _ = d.key(k, Dir::Release);
                }
                format!("Held {spec} for {secs} s.")
            }
            other => return Err(format!("unknown action {other}")),
        };
        Ok(done)
    }
}

fn press_combo(d: &Arc<dyn Desktop>, keys: &[Key]) -> Result<(), String> {
    let (mods, rest): (Vec<&Key>, Vec<&Key>) = keys.iter().partition(|k| k.is_modifier());
    for m in &mods {
        d.key(m, Dir::Press).map_err(|e| format!("{e:#}"))?;
    }
    let mut r = Ok(());
    for k in &rest {
        if let Err(e) = d.key(k, Dir::Click) {
            r = Err(format!("{e:#}"));
            break;
        }
    }
    if rest.is_empty() {
        // Just modifiers (e.g. "super"): tap them.
        for m in mods.iter().rev() {
            let _ = d.key(m, Dir::Release);
        }
        return r;
    }
    for m in mods.iter().rev() {
        let _ = d.key(m, Dir::Release);
    }
    r
}

fn action(input: &Value) -> &str {
    input.get("action").and_then(Value::as_str).unwrap_or("")
}

#[async_trait]
impl Tool for ComputerTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "computer".into(),
            description: "See and use the user's computer: take a screenshot, then move and click the mouse, type and press keys. \
                Always start with a screenshot; coordinates are pixels [x, y] of the latest screenshot. After each mouse or keyboard \
                action you get a new screenshot to check the result. Use `zoom` to read small text. Prefer keyboard shortcuts when \
                reliable. Stop and ask the user when something needs their decision (logins, payments, deleting things)."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": OBSERVE.iter().chain(CONTROL.iter()).collect::<Vec<_>>()},
                    "coordinate": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "[x, y] in screenshot pixels (clicks, mouse_move, scroll position, drag target)"},
                    "start_coordinate": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "left_click_drag: where to start"},
                    "region": {"type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4, "description": "zoom: [x, y, width, height] in screenshot pixels"},
                    "text": {"type": "string", "description": "type: text to type; key/hold_key: keys like \"ctrl+s\", \"Return\", \"alt+tab\""},
                    "modifiers": {"type": "string", "description": "clicks and scroll: keys held meanwhile, e.g. \"shift\" or \"ctrl+shift\""},
                    "direction": {"type": "string", "enum": ["up", "down", "left", "right"]},
                    "amount": {"type": "integer", "description": "scroll: notches (default 3)"},
                    "duration": {"type": "number", "description": "wait/hold_key: seconds"}
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Control
    }
    fn kind_for(&self, input: &Value) -> ToolKind {
        if OBSERVE.contains(&action(input)) {
            ToolKind::Observe
        } else {
            ToolKind::Control
        }
    }
    fn describe(&self, input: &Value) -> String {
        let a = action(input);
        let at = input.get("coordinate").and_then(Value::as_array).map(|c| {
            format!(
                " {},{}",
                c.first().and_then(Value::as_f64).unwrap_or(0.0) as i64,
                c.get(1).and_then(Value::as_f64).unwrap_or(0.0) as i64
            )
        });
        match a {
            "type" => {
                let t = input.get("text").and_then(Value::as_str).unwrap_or("");
                let short: String = t.chars().take(40).collect();
                format!(
                    "type \"{short}{}\"",
                    if t.chars().count() > 40 { "…" } else { "" }
                )
            }
            "key" | "hold_key" => format!(
                "{a} {}",
                input.get("text").and_then(Value::as_str).unwrap_or("")
            ),
            _ => format!("{a}{}", at.unwrap_or_default()),
        }
    }
    fn rule_subject(&self, input: &Value) -> String {
        action(input).to_string()
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        if ctx.services.as_ref().is_some_and(|s| s.parent.is_some()) {
            return ToolOutput::error("Computer use is only available to the main agent.");
        }
        let a = action(&input).to_string();
        let d = match self.desktop().await {
            Ok(d) => d,
            Err(e) => return ToolOutput::error(e),
        };
        // Tell the UIs before acting, so the banner shows while it happens.
        if let Some(sv) = &ctx.services {
            let state = if self.kind_for(&input) == ToolKind::Control {
                "controlling"
            } else {
                "observing"
            };
            sv.emit(pigeon_core::AgentEvent::Computer(
                pigeon_core::ComputerInfo {
                    state: state.into(),
                    backend: d.name(),
                    action: self.describe(&input),
                },
            ));
        }
        let r: Result<ToolOutput, String> = async {
            match a.as_str() {
                "screenshot" => self.screenshot(&d, ctx).await,
                "zoom" => {
                    let reg = input.get("region").and_then(Value::as_array).ok_or("zoom needs `region` [x, y, width, height]")?;
                    let n: Vec<f64> = reg.iter().filter_map(Value::as_f64).collect();
                    if n.len() != 4 || n[2] <= 0.0 || n[3] <= 0.0 {
                        return Err("zoom needs `region` [x, y, width, height] with a positive size".into());
                    }
                    let img = d.capture().await.map_err(|e| format!("Couldn't take a screenshot: {e:#}"))?;
                    let (x0, y0) = self.to_screen(n[0], n[1]);
                    let (x1, y1) = self.to_screen(n[0] + n[2], n[1] + n[3]);
                    let (w, h) = ((x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32);
                    let crop = image::imageops::crop_imm(&img, x0 as u32, y0 as u32, w, h).to_image();
                    let (r, _) = ctx.images.store(image::DynamicImage::ImageRgba8(crop)).map_err(|e| format!("{e:#}"))?;
                    let mut out = ToolOutput::ok(format!("Zoomed into {w}×{h} screen pixels, shown at {}×{}. Coordinates still refer to the full screenshot.", r.width, r.height)).with_summary(r.label());
                    out.images = vec![r];
                    Ok(out)
                }
                "cursor_position" => match d.cursor() {
                    Some((x, y)) => {
                        let s = self.state.lock().unwrap().scale.max(1e-6);
                        Ok(ToolOutput::ok(format!("The cursor is at [{}, {}] (screenshot pixels).", (x as f64 / s).round(), (y as f64 / s).round())))
                    }
                    None => Ok(ToolOutput::ok(format!("{} can't read the cursor position; look at a screenshot instead.", d.name()))),
                },
                "wait" => {
                    let secs = input.get("duration").and_then(Value::as_f64).unwrap_or(1.0).clamp(0.1, 30.0);
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs_f64(secs)) => {}
                        _ = ctx.cancel.cancelled() => return Err("Cancelled.".into()),
                    }
                    self.screenshot(&d, ctx).await
                }
                act if CONTROL.contains(&act) => {
                    if self.state.lock().unwrap().screen.0 == 0 {
                        // Positions need a screenshot to map to the screen.
                        let _ = self.screenshot(&d, ctx).await?;
                    }
                    self.check_takeover(&d, ctx)?;
                    let res = self.act(act, &input, &d, ctx).await;
                    self.state.lock().unwrap().left_at = d.cursor();
                    let done = match res {
                        Ok(t) => t,
                        Err(e) => {
                            d.release_all();
                            return Err(e);
                        }
                    };
                    if !self.opts.screenshot_after_action {
                        return Ok(ToolOutput::ok(done));
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(self.opts.settle) => {}
                        _ = ctx.cancel.cancelled() => return Ok(ToolOutput::ok(done)),
                    }
                    let mut shot = self.screenshot(&d, ctx).await?;
                    shot.content = format!("{done} {}", shot.content);
                    Ok(shot)
                }
                other => Err(format!("unknown action '{other}'; use one of {}", OBSERVE.iter().chain(CONTROL.iter()).copied().collect::<Vec<_>>().join(", "))),
            }
        }
        .await;
        if ctx.cancel.is_cancelled() {
            d.release_all();
        }
        // Tell the UIs (status bar, banner) what's going on.
        if let Some(sv) = &ctx.services {
            let took_over = matches!(&r, Err(e) if e.starts_with("The user moved the mouse"));
            let state = if took_over || ctx.cancel.is_cancelled() {
                "stopped"
            } else if self.kind_for(&input) == ToolKind::Control {
                "controlling"
            } else {
                "observing"
            };
            sv.emit(pigeon_core::AgentEvent::Computer(
                pigeon_core::ComputerInfo {
                    state: state.into(),
                    backend: d.name(),
                    action: self.describe(&input),
                },
            ));
        }
        match r {
            Ok(o) => o,
            Err(e) => ToolOutput::error(e),
        }
    }
}
