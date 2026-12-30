//! Drawing. One column: the chat, a status line, the prompt and a footer. The
//! viewer (files, diffs, output…) opens on the right when asked for.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};

use crate::app::{
    App, Focus, Item, Level, Overlay, PopupKind, TABS, Tab, ToolItem, ToolState, context_window,
    human_tokens,
};
use crate::render::{clip, highlight, markdown, width, wrap};
use crate::theme::Theme;
use pigeon_core::{Mode, Preview, TodoStatus, ToolKind, model_name, tool_label};

const SPIN: [&str; 8] = ["·", "✢", "*", "✶", "✻", "✶", "*", "✢"];
pub const NARROW: u16 = 100;
/// Rows of command output shown under a finished step.
const OUTPUT_ROWS: usize = 3;
/// Rows of an applied edit shown under its step.
const DIFF_ROWS: usize = 12;
/// Rows of the task list above the prompt.
const TODO_ROWS: usize = 6;
/// Rows of the `/` and `@` menus.
const MENU_ROWS: usize = 8;

fn border_type(app: &App) -> BorderType {
    if app.plain_borders {
        BorderType::Plain
    } else {
        BorderType::Rounded
    }
}

fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|s| width(&s.content)).sum()
}

/// Cut a row of spans to `w` columns.
fn clip_spans(spans: Vec<Span<'static>>, w: usize) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut left = w;
    for s in spans {
        let sw = width(&s.content);
        if sw <= left {
            left -= sw;
            out.push(s);
            continue;
        }
        if left > 0 {
            out.push(Span::styled(clip(&s.content, left), s.style));
        }
        break;
    }
    out
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    f.render_widget(Block::default().style(app.theme.base()), area);
    let body = Rect {
        x: area.x + 1,
        width: area.width.saturating_sub(2),
        ..area
    };
    let wide = area.width >= NARROW;
    app.last_wide = wide;
    let (left, right) = if wide && app.show_viewer {
        let cols = Layout::horizontal([
            Constraint::Percentage(app.split),
            Constraint::Percentage(100 - app.split),
        ])
        .spacing(1)
        .split(body);
        (cols[0], Some(cols[1]))
    } else {
        (body, None)
    };

    // Prompt text sits between two rules, after "❯ ".
    let text_w = left.width.saturating_sub(3).max(1) as usize;
    let rows: usize = app
        .editor
        .ta
        .lines()
        .iter()
        .map(|l| width(l) / text_w + 1)
        .sum();
    let max_rows = (area.height / 3).clamp(1, 12);
    let editor_h = (rows as u16).clamp(1, max_rows) + 2;
    let activity = activity_lines(app, left.width as usize, area.height);
    let activity_h = match activity.len() {
        0 => 0,
        n => n as u16 + 1,
    };
    let footer_h = match &app.popup {
        Some(p) => p.items.len().min(MENU_ROWS) as u16,
        None => 1,
    };
    let lc = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(activity_h),
        Constraint::Length(editor_h),
        Constraint::Length(footer_h),
    ])
    .split(left);
    chat(f, app, lc[0]);
    if activity_h > 0 {
        let r = Rect {
            y: lc[1].y + 1,
            height: lc[1].height.saturating_sub(1),
            ..lc[1]
        };
        f.render_widget(Paragraph::new(activity), r);
    }
    editor(f, app, lc[2]);
    if app.popup.is_some() {
        menu(f, app, lc[3]);
    } else {
        footer(f, app, lc[3]);
    }
    app.chat_rect = lc[0];
    app.editor_rect = lc[2];
    app.viewer_rect = Rect::default();
    app.viewer_text_rect = Rect::default();
    if let Some(r) = right {
        viewer(f, app, r);
        app.viewer_rect = r;
    } else if !wide && app.narrow_viewer {
        f.render_widget(Clear, lc[0]);
        f.render_widget(Block::default().style(app.theme.base()), lc[0]);
        viewer(f, app, lc[0]);
        app.viewer_rect = lc[0];
        app.chat_rect = Rect::default();
        app.chat_text_rect = Rect::default();
    }
    if let Some(sel) = app.selection {
        let r = match sel.pane {
            crate::app::Pane::Chat => app.chat_text_rect,
            crate::app::Pane::Viewer => app.viewer_text_rect,
        };
        let buf = f.buffer_mut();
        for y in r.y..r.y + r.height {
            for x in r.x..r.x + r.width {
                if sel.contains(x, y)
                    && let Some(c) = buf.cell_mut((x, y))
                {
                    c.set_style(Style::default().add_modifier(Modifier::REVERSED));
                }
            }
        }
    }
    if app.overlay.is_some() {
        overlay(f, app, body);
    }
}

/// "✻ Working… (12s · esc to interrupt)" and the open task list.
fn activity_lines(app: &App, w: usize, screen_h: u16) -> Vec<Line<'static>> {
    let t = &app.theme;
    let dim = Style::default().fg(t.dim);
    let mut out = Vec::new();
    let (done, total, current) = pigeon_core::todo_progress(&app.todos);
    let waiting = app.ask.is_some() || app.question.is_some() || app.step.is_some();
    if app.busy && !waiting {
        let secs = app.turn_started.map(|s| s.elapsed().as_secs()).unwrap_or(0);
        let time = if secs >= 60 {
            format!("{}m {}s", secs / 60, secs % 60)
        } else {
            format!("{secs}s")
        };
        let mut note = format!(" ({time} · esc to interrupt");
        if !app.queue.is_empty() {
            note.push_str(&format!(" · {} queued", app.queue.len()));
        }
        // Only once it takes a while, so it doesn't flicker by.
        let slow = app.items.iter().rev().take(20).any(|i| {
            matches!(i, Item::Tool(t) if t.name == "shell"
                && t.state == ToolState::Running
                && t.started.elapsed().as_secs() >= 3)
        });
        if slow {
            note.push_str(" · ctrl+b to run in background");
        }
        note.push(')');
        let what = clip(
            current.as_deref().unwrap_or("Working"),
            w.saturating_sub(width(&note) + 3),
        );
        out.push(Line::from(vec![
            Span::styled(
                format!("{} ", SPIN[app.spinner / 2 % SPIN.len()]),
                Style::default().fg(t.accent),
            ),
            Span::styled(format!("{what}…"), Style::default().fg(t.accent)),
            Span::styled(note, dim),
        ]));
    }
    if done == total {
        return out;
    }
    // A question or permission prompt needs the room, and so do short screens.
    if waiting || screen_h < 24 {
        out.push(Line::from(Span::styled(
            clip(&format!("  {done} of {total} tasks done"), w),
            dim,
        )));
        return out;
    }
    let rows = pigeon_core::todo_rows(&app.todos);
    let next = rows
        .iter()
        .position(|(_, td)| td.status != TodoStatus::Done)
        .unwrap_or(0);
    let start = next
        .saturating_sub(1)
        .min(rows.len().saturating_sub(TODO_ROWS));
    for (depth, td) in rows.iter().skip(start).take(TODO_ROWS) {
        let pad = "  ".repeat(depth + 1);
        let text = clip(&td.content, w.saturating_sub(width(&pad) + 2));
        let mut l = vec![Span::raw(pad)];
        l.extend(todo_spans(t, td.status, text));
        out.push(Line::from(l));
    }
    let hidden = rows.len().saturating_sub(TODO_ROWS);
    if hidden > 0 {
        out.push(Line::from(Span::styled(
            format!("  {done} of {total} tasks done · {hidden} more rows in the Plan tab"),
            dim,
        )));
    }
    out
}

fn todo_spans(t: &Theme, status: TodoStatus, text: String) -> Vec<Span<'static>> {
    let (mark, mark_style, style) = match status {
        TodoStatus::Done => (
            "✓ ",
            Style::default().fg(t.ok),
            Style::default()
                .fg(t.dim)
                .add_modifier(Modifier::CROSSED_OUT),
        ),
        TodoStatus::InProgress => (
            "■ ",
            Style::default().fg(t.accent),
            Style::default().fg(t.fg).add_modifier(Modifier::BOLD),
        ),
        TodoStatus::Pending => ("□ ", Style::default().fg(t.dim), Style::default().fg(t.fg)),
    };
    vec![Span::styled(mark, mark_style), Span::styled(text, style)]
}

/// The line under the prompt: mode and anything that needs attention on the
/// left, model and context on the right. A toast takes the right side.
fn footer(f: &mut Frame, app: &App, r: Rect) {
    let t = &app.theme;
    let dim = Style::default().fg(t.dim);
    let warn = Style::default().fg(t.warn);
    let mut left: Vec<Span<'static>> = Vec::new();
    let mut add = |text: String, st: Style| {
        if !left.is_empty() {
            left.push(Span::styled(" · ", dim));
        }
        left.push(Span::styled(text, st));
    };
    // Computer use comes first: it must stay visible on narrow screens.
    if let Some(c) = &app.computer {
        let text = match c.state.as_str() {
            "controlling" if app.busy => Some(" controlling your computer · Esc stops "),
            "observing" if app.busy => Some(" looking at your screen · Esc stops "),
            "stopped" => Some(" computer use paused: you took over "),
            _ => None,
        };
        if let Some(text) = text {
            add(
                text.to_string(),
                Style::default()
                    .fg(t.bg)
                    .bg(t.warn)
                    .add_modifier(Modifier::BOLD),
            );
        }
    }
    let mode = app.mode();
    let label = mode.title().to_lowercase();
    match mode {
        Mode::Default => {}
        Mode::AcceptEdits => add(format!("⏵⏵ {label}"), warn),
        Mode::Auto => add(format!("⏵⏵ {label} mode"), Style::default().fg(t.accent)),
        Mode::Plan => add(format!("⏸ {label}"), Style::default().fg(t.accent2)),
        Mode::Bypass => add(
            format!("⏵⏵ {label}: everything runs without asking"),
            Style::default().fg(t.error).add_modifier(Modifier::BOLD),
        ),
    }
    let errs = app
        .problems
        .iter()
        .filter(|d| d.severity == "error")
        .count();
    if errs > 0 {
        let s = if errs == 1 { "" } else { "s" };
        add(format!("{errs} error{s}"), Style::default().fg(t.error));
    }
    let bg = app.processes.iter().filter(|p| p.running).count();
    if bg > 0 {
        add(
            format!("{bg} background /tasks"),
            Style::default().fg(t.accent),
        );
    }
    if let Some(d) = &app.debug
        && matches!(d.state.as_str(), "starting" | "stopped" | "running")
    {
        let at = match (&d.file, d.line) {
            (Some(f), Some(l)) if d.state == "stopped" => format!(
                " at {}:{l}",
                std::path::Path::new(f)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(f)
            ),
            _ => String::new(),
        };
        add(format!("debugging {}{at} /debug", d.state), warn);
    }
    // MCP servers that aren't ready yet (or failed).
    if let Some(h) = &app.mcp {
        let st = h.statuses();
        let on: Vec<_> = st
            .iter()
            .filter(|s| s.status != pigeon_mcp::Status::Disabled)
            .collect();
        let ready = on
            .iter()
            .filter(|s| matches!(s.status, pigeon_mcp::Status::Ready { .. }))
            .count();
        if ready < on.len() {
            add(format!("MCP {ready}/{} /mcp", on.len()), warn);
        }
    }
    let hint = match app.focus {
        Focus::Chat => Some("↑↓ select a step · enter open · y copy · esc back"),
        Focus::Viewer => Some("←→ tabs · f pin · d side by side · y copy · esc back"),
        Focus::Editor if app.read_only => Some("read-only"),
        Focus::Editor if app.mode() == Mode::Default => Some("? for shortcuts"),
        Focus::Editor => Some("shift+tab to cycle"),
    };
    if let Some(h) = hint {
        add(h.to_string(), dim);
    }

    let w = r.width as usize;
    let right = match &app.toast {
        Some((m, _)) => Span::styled(clip(m, w), Style::default().fg(t.accent)),
        None => {
            let ctx = match context_window(&app.model_label) {
                Some(win) => format!(
                    "{} / {}{}",
                    human_tokens(app.ctx_tokens),
                    if pigeon_config::pricing::window_guessed(&app.model_label) {
                        "~"
                    } else {
                        ""
                    },
                    human_tokens(win)
                ),
                None => human_tokens(app.ctx_tokens),
            };
            let text = if app.ctx_tokens > 0 {
                format!("{} · {ctx} context", model_name(&app.model_label))
            } else {
                model_name(&app.model_label)
            };
            Span::styled(text, dim)
        }
    };
    let rw = width(&right.content);
    // A toast always shows; the model gives way to the left side.
    let show_right = app.toast.is_some() || spans_width(&left) + rw + 2 <= w;
    let mut spans = clip_spans(
        left,
        if show_right {
            w.saturating_sub(rw + 2)
        } else {
            w
        },
    );
    if show_right {
        let pad = w.saturating_sub(spans_width(&spans) + rw);
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(right);
    }
    f.render_widget(Paragraph::new(Line::from(spans)), r);
}

/// The first column of a step: its state.
fn step_mark(app: &App, st: ToolState) -> Span<'static> {
    let t = &app.theme;
    match st {
        ToolState::Done => Span::styled("● ", Style::default().fg(t.ok)),
        // Blinks about once a second.
        ToolState::Running if (app.spinner / 5).is_multiple_of(2) => {
            Span::styled("● ", Style::default().fg(t.dim))
        }
        ToolState::Running => Span::raw("  "),
        ToolState::Waiting => Span::styled("● ", Style::default().fg(t.warn)),
        ToolState::Error | ToolState::Denied => Span::styled("● ", Style::default().fg(t.error)),
    }
}

/// "Read(src/main.rs)", cut to `w` columns.
fn step_title(t: &Theme, tool: &ToolItem, w: usize) -> Vec<Span<'static>> {
    let name = clip(&tool_label(&tool.name), w);
    let room = w.saturating_sub(width(&name) + 2);
    let mut v = vec![Span::styled(
        name,
        Style::default().fg(t.fg).add_modifier(Modifier::BOLD),
    )];
    let summary = tool.summary.trim();
    if !summary.is_empty() && room > 1 {
        v.push(Span::styled(
            format!("({})", clip(summary, room)),
            Style::default().fg(t.fg),
        ));
    }
    v
}

/// Result lines under a step: the first starts with "⎿".
struct Under {
    lines: Vec<Line<'static>>,
    dim: Style,
}

impl Under {
    fn push(&mut self, spans: Vec<Span<'static>>) {
        let lead = if self.lines.is_empty() {
            "  ⎿  "
        } else {
            "     "
        };
        let mut l = vec![Span::styled(lead, self.dim)];
        l.extend(spans);
        self.lines.push(Line::from(l));
    }
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// Rows of a diff without its hunk header (kept between hunks).
fn diff_rows(t: &Theme, unified: &str, w: usize) -> Vec<Line<'static>> {
    let mut rows = diff_lines(t, unified, w, false);
    if unified.lines().any(|l| l.starts_with("@@")) && !rows.is_empty() {
        rows.remove(0);
    }
    rows
}

fn step_lines(app: &App, idx: usize, tool: &ToolItem, w: usize, out: &mut Vec<Line<'static>>) {
    let t = &app.theme;
    let dim = Style::default().fg(t.dim);
    let err = Style::default().fg(t.error);
    let selected = app.selected_tool == Some(idx);
    let mut title = vec![step_mark(app, tool.state)];
    title.extend(step_title(t, tool, w.saturating_sub(2)));
    out.push(Line::from(title).style(if selected {
        Style::default().bg(t.selection)
    } else {
        Style::default()
    }));

    let room = w.saturating_sub(5);
    let mut under = Under {
        lines: Vec::new(),
        dim,
    };
    let last = app.items.iter().rposition(|i| matches!(i, Item::Tool(_))) == Some(idx);
    let more = |n: usize| {
        let hint = if last { " (ctrl+o to expand)" } else { "" };
        format!("… +{}{hint}", plural(n, "line"))
    };
    let took = match tool.ms {
        Some(ms) if ms >= 1000 => format!(" · {:.1}s", ms as f64 / 1000.0),
        _ => String::new(),
    };
    let meta = tool.meta.clone().unwrap_or_default();
    let output: Vec<&str> = tool
        .output
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    match tool.state {
        ToolState::Waiting => {}
        ToolState::Running if tool.children.is_empty() => {
            if tool.name == "shell" {
                let skip = output.len().saturating_sub(OUTPUT_ROWS);
                for l in &output[skip..] {
                    let l = l.replace('\t', "    ");
                    under.push(vec![Span::styled(clip(&l, room), dim)]);
                }
            }
            let secs = tool.started.elapsed().as_secs();
            if under.lines.is_empty() {
                let s = if secs >= 2 {
                    format!("Running… {secs}s")
                } else {
                    "Running…".into()
                };
                under.push(vec![Span::styled(s, dim)]);
            } else if output.len() > OUTPUT_ROWS {
                let s = format!(
                    "+{} above · {secs}s",
                    plural(output.len() - OUTPUT_ROWS, "line")
                );
                under.push(vec![Span::styled(s, dim)]);
            }
        }
        ToolState::Running => {}
        ToolState::Error | ToolState::Denied => {
            let head = if meta.is_empty() {
                if tool.state == ToolState::Denied {
                    "Denied"
                } else {
                    "Failed"
                }
                .to_string()
            } else {
                meta
            };
            under.push(vec![Span::styled(
                clip(&format!("{head}{took}"), room),
                err,
            )]);
            let body: Vec<&&str> = output.iter().filter(|l| !l.starts_with('[')).collect();
            for l in body.iter().take(OUTPUT_ROWS) {
                let l = l.replace('\t', "    ");
                under.push(vec![Span::styled(clip(&l, room), err)]);
            }
            if body.len() > OUTPUT_ROWS {
                under.push(vec![Span::styled(more(body.len() - OUTPUT_ROWS), dim)]);
            }
        }
        ToolState::Done => match &tool.preview {
            Some(Preview::Diff {
                unified,
                added,
                removed,
                ..
            }) => {
                let what = match (*added, *removed) {
                    (a, 0) => format!("Added {}", plural(a, "line")),
                    (0, d) => format!("Removed {}", plural(d, "line")),
                    (a, d) => {
                        format!("Added {}, removed {}", plural(a, "line"), plural(d, "line"))
                    }
                };
                let s = format!("{what}{took}");
                under.push(vec![Span::styled(clip(&s, room), dim)]);
                let rows = diff_rows(t, unified, room);
                let hidden = rows.len().saturating_sub(DIFF_ROWS);
                for l in rows.into_iter().take(DIFF_ROWS) {
                    under.push(l.spans);
                }
                if hidden > 0 {
                    under.push(vec![Span::styled(more(hidden), dim)]);
                }
            }
            _ if tool.name == "shell" => {
                let body: Vec<&&str> = output
                    .iter()
                    .filter(|l| !l.starts_with("[exit code"))
                    .collect();
                for l in body.iter().take(OUTPUT_ROWS) {
                    let l = l.replace('\t', "    ");
                    under.push(vec![Span::styled(clip(&l, room), dim)]);
                }
                if body.len() > OUTPUT_ROWS {
                    under.push(vec![Span::styled(
                        format!("{}{took}", more(body.len() - OUTPUT_ROWS)),
                        dim,
                    )]);
                } else if body.is_empty() {
                    under.push(vec![Span::styled(format!("(no output){took}"), dim)]);
                }
            }
            _ if !meta.is_empty() => {
                under.push(vec![Span::styled(
                    clip(&format!("{meta}{took}"), room),
                    dim,
                )]);
            }
            _ => {}
        },
    }

    // A sub-agent's steps: the latest while it runs, all of them when selected.
    let working = matches!(tool.state, ToolState::Running | ToolState::Waiting);
    let n = tool.children.len();
    let shown = if selected {
        n
    } else if working {
        3
    } else {
        0
    };
    let from = n.saturating_sub(shown);
    if working && from > 0 {
        under.push(vec![Span::styled(
            format!("… {}", plural(from, "earlier step")),
            dim,
        )]);
    }
    for (i, c) in tool.children.iter().enumerate() {
        // Whatever waits for an answer is always on screen.
        if i < from && c.state != ToolState::Waiting {
            continue;
        }
        let mut l = vec![step_mark(app, c.state)];
        l.extend(step_title(t, c, room.saturating_sub(2)));
        let l = clip_spans(l, room);
        let free = room.saturating_sub(spans_width(&l) + 2);
        let mut l = l;
        if let Some(m) = c.meta.as_ref().filter(|m| width(m) <= free) {
            l.push(Span::styled(format!("  {m}"), dim));
        }
        under.push(l);
        prompt_lines(app, &c.id, w, &mut under.lines);
    }
    out.extend(under.lines);
    prompt_lines(app, &tool.id, w, out);
}

fn choice_line(t: &Theme, on: bool, text: String, w: usize) -> Vec<Span<'static>> {
    let st = if on {
        Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(t.fg)
    };
    vec![
        Span::raw("  "),
        Span::styled(
            clip(
                &format!("{} {text}", if on { "❯" } else { " " }),
                w.saturating_sub(2),
            ),
            st,
        ),
    ]
}

/// The question card or permission prompt waiting on tool call `id`, if any.
fn prompt_lines(app: &App, id: &str, w: usize, out: &mut Vec<Line<'static>>) {
    let t = &app.theme;
    let dim = Style::default().fg(t.dim);
    let bold = Style::default().fg(t.fg).add_modifier(Modifier::BOLD);
    let pad = || vec![Span::raw("  ")];
    if let Some(q) = app.question.as_ref().filter(|q| q.ask.question.id == id) {
        let qq = &q.ask.question;
        out.push(Line::default());
        out.extend(wrap(
            vec![Span::styled(qq.question.clone(), bold)],
            w,
            pad(),
            pad(),
        ));
        let n = qq.options.len();
        for i in 0..=n {
            let (label, desc) = if i < n {
                (
                    qq.options[i].label.clone(),
                    qq.options[i].description.clone(),
                )
            } else {
                ("Other…".to_string(), "type your own answer".to_string())
            };
            let tick = if qq.multi_select && i < n {
                if q.picked[i] { "[x] " } else { "[ ] " }
            } else {
                ""
            };
            let mut spans = choice_line(t, i == q.sel, format!("{}. {tick}{label}", i + 1), w);
            let free = w.saturating_sub(spans_width(&spans) + 2);
            if !desc.is_empty() && free > 8 {
                spans.push(Span::styled(format!("  {}", clip(&desc, free)), dim));
            }
            out.push(Line::from(spans));
        }
        let hint = if q.typing {
            "Type your answer below · enter to send · esc to go back"
        } else if qq.multi_select {
            "space to tick · enter to confirm · esc to dismiss"
        } else {
            "enter to confirm · esc to dismiss"
        };
        out.push(Line::default());
        out.push(Line::from(Span::styled(clip(&format!("  {hint}"), w), dim)));
    }
    if let Some(a) = app.ask.as_ref().filter(|a| a.ask.call_id == id) {
        // What is being approved, in full: the viewer may be closed.
        match &a.ask.preview {
            Some(Preview::Diff { unified, .. }) => {
                out.push(Line::default());
                let rows = diff_rows(t, unified, w.saturating_sub(2));
                out.extend(rows.into_iter().map(|l| {
                    let mut s = pad();
                    s.extend(l.spans);
                    Line::from(s)
                }));
            }
            // The step's title already shows a short command in full.
            Some(Preview::Command { command, .. })
                if *command == a.ask.summary
                    && !command.contains('\n')
                    && width(command) + 12 <= w => {}
            Some(Preview::Command { command, .. }) => {
                out.push(Line::default());
                for l in command.lines() {
                    out.extend(wrap(
                        vec![Span::styled(
                            l.replace('\t', "    "),
                            Style::default().fg(t.fg),
                        )],
                        w,
                        vec![Span::raw("    ")],
                        vec![Span::raw("    ")],
                    ));
                }
            }
            _ => {}
        }
        let q = match a.ask.kind {
            ToolKind::Write => format!("Apply this change to {}?", a.ask.summary),
            ToolKind::Execute => "Run this command?".to_string(),
            ToolKind::Network => format!("Allow {} {}?", tool_label(&a.ask.tool), a.ask.summary),
            ToolKind::Read => format!("Read {}?", a.ask.summary),
            ToolKind::Observe => "Take a screenshot of your screen?".to_string(),
            ToolKind::Control => format!("Control your mouse/keyboard: {}?", a.ask.summary),
        };
        out.push(Line::default());
        out.extend(wrap(vec![Span::styled(q, bold)], w, pad(), pad()));
        if let Some(why) = &a.ask.reason {
            out.extend(wrap(
                vec![Span::styled(
                    format!("Auto mode asks: {why}"),
                    Style::default().fg(t.warn),
                )],
                w,
                pad(),
                pad(),
            ));
        }
        if a.ask.outside_project {
            out.push(Line::from(Span::styled(
                clip("  This is outside the project directory.", w),
                Style::default().fg(t.warn),
            )));
        }
        for (i, o) in app.ask_options().iter().enumerate() {
            out.push(Line::from(choice_line(
                t,
                i == a.sel,
                format!("{}. {o}", i + 1),
                w,
            )));
        }
        let hint = if a.noting {
            "Type your note below · enter to send · esc to deny without a note"
        } else {
            "enter to confirm · esc to deny · d for details"
        };
        out.push(Line::default());
        out.push(Line::from(Span::styled(clip(&format!("  {hint}"), w), dim)));
    }
}

/// Logo, model and folder at the top of the conversation.
fn welcome(app: &App, w: usize) -> Vec<Line<'static>> {
    let t = &app.theme;
    let dim = Style::default().fg(t.dim);
    let dir = match std::env::var("HOME") {
        Ok(h) if !h.is_empty() => match app.cwd.strip_prefix(&h) {
            Ok(p) if p.as_os_str().is_empty() => "~".to_string(),
            Ok(p) => format!("~/{}", p.display()),
            Err(_) => app.cwd.display().to_string(),
        },
        _ => app.cwd.display().to_string(),
    };
    let place = match &app.branch {
        Some(b) => format!("{dir} · {b}"),
        None => dir,
    };
    let mut model = model_name(&app.model_label);
    let id = app.session_short();
    if !id.is_empty() {
        model.push_str(&format!(" · session {id}"));
    }
    let mut out = vec![
        Line::default(),
        Line::from(vec![
            Span::styled("◆ ", Style::default().fg(t.accent)),
            Span::styled(
                "Pigeon",
                Style::default().fg(t.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" v{}", env!("CARGO_PKG_VERSION")), dim),
        ]),
        Line::from(Span::styled(clip(&format!("  {model}"), w), dim)),
        Line::from(Span::styled(clip(&format!("  {place}"), w), dim)),
    ];
    if app.items.is_empty() && !app.busy {
        out.push(Line::default());
        out.extend(wrap(
            vec![Span::styled(
                "Describe a task to start. @ adds files, / lists commands, ? shows the keys.",
                Style::default().fg(t.fg),
            )],
            w,
            vec![Span::raw("  ")],
            vec![Span::raw("  ")],
        ));
    }
    out
}

/// Markdown with "● " in front of its first line.
fn reply_lines(text: &str, t: &Theme, w: usize) -> Vec<Line<'static>> {
    let mut lines = markdown(text, t, w, 2);
    if let Some(l) = lines
        .iter_mut()
        .find(|l| l.spans.iter().any(|s| !s.content.trim().is_empty()))
        && let Some(first) = l.spans.first_mut()
        && let Some(rest) = first.content.strip_prefix("  ")
    {
        *first = Span::styled(rest.to_string(), first.style);
        l.spans
            .insert(0, Span::styled("● ", Style::default().fg(t.fg)));
    }
    lines
}

fn chat_lines(app: &App, w: usize) -> Vec<Line<'static>> {
    let t = &app.theme;
    let dim = Style::default().fg(t.dim);
    let mut out = welcome(app, w);
    for (idx, item) in app.items.iter().enumerate() {
        out.push(Line::default());
        match item {
            Item::User(text) => {
                let st = Style::default().fg(t.fg).bg(t.selection);
                for (i, l) in text.lines().enumerate() {
                    let prefix = if i == 0 {
                        Span::styled("❯ ", Style::default().fg(t.dim).bg(t.selection))
                    } else {
                        Span::styled("  ", st)
                    };
                    let mut rows = wrap(
                        vec![Span::styled(l.to_string(), st)],
                        w.saturating_sub(1),
                        vec![prefix],
                        vec![Span::styled("  ", st)],
                    );
                    for r in &mut rows {
                        r.spans.push(Span::styled(" ", st));
                    }
                    out.extend(rows);
                }
            }
            Item::Assistant { text, cache } => {
                let mut c = cache.borrow_mut();
                let fresh = c
                    .as_ref()
                    .is_some_and(|(cw, len, _)| *cw == w && *len == text.len());
                if !fresh {
                    *c = Some((w, text.len(), reply_lines(text, t, w)));
                }
                out.extend(c.as_ref().unwrap().2.iter().cloned());
            }
            Item::Notice(level, text) => {
                let (mark, color) = match level {
                    Level::Info => ("· ", t.dim),
                    Level::Warn => ("! ", t.warn),
                    Level::Error => ("✕ ", t.error),
                };
                let st = Style::default().fg(color);
                for (i, line) in text.lines().enumerate() {
                    // The first line has the mark; indented lines stay indented.
                    let body = line.trim_start();
                    let pad = " ".repeat(line.len() - body.len());
                    let first = if i == 0 {
                        Span::styled(mark, st)
                    } else {
                        Span::raw(format!("  {pad}"))
                    };
                    out.extend(wrap(
                        vec![Span::styled(body.to_string(), st)],
                        w,
                        vec![first],
                        vec![Span::raw(format!("  {pad}"))],
                    ));
                }
            }
            Item::Tool(tool) => step_lines(app, idx, tool, w, &mut out),
        }
    }
    // A question that belongs to no step on screen: show it at the end.
    if let Some(q) = &app.question {
        let id = q.ask.question.id.clone();
        let shown = app.items.iter().any(
            |i| matches!(i, Item::Tool(t) if t.id == id || t.children.iter().any(|c| c.id == id)),
        );
        if !shown {
            prompt_lines(app, &id, w, &mut out);
        }
    }
    if let Some(s) = &app.step {
        out.push(Line::default());
        out.extend(wrap(
            vec![Span::styled(
                format!("Step mode: next is {}", s.what),
                Style::default().fg(t.fg).add_modifier(Modifier::BOLD),
            )],
            w,
            vec![Span::raw("  ")],
            vec![Span::raw("  ")],
        ));
        out.push(Line::from(Span::styled(
            clip("  enter to continue · s to skip · esc to abort", w),
            dim,
        )));
    }
    out
}

/// The symbols drawn in `r`, one string per cell, row by row.
fn cells(f: &mut Frame, r: Rect) -> Vec<Vec<String>> {
    let buf = f.buffer_mut();
    (r.y..r.y + r.height)
        .map(|y| {
            (r.x..r.x + r.width)
                .map(|x| {
                    buf.cell((x, y))
                        .map(|c| c.symbol().to_string())
                        .unwrap_or_default()
                })
                .collect()
        })
        .collect()
}

fn chat(f: &mut Frame, app: &mut App, r: Rect) {
    let lines = chat_lines(app, r.width as usize);
    let h = r.height as usize;
    let max_scroll = lines.len().saturating_sub(h);
    app.chat_scroll = app.chat_scroll.min(max_scroll);
    let start = lines.len().saturating_sub(h + app.chat_scroll);
    let visible: Vec<Line> = lines[start..(start + h).min(lines.len())].to_vec();
    f.render_widget(Paragraph::new(visible), r);
    app.chat_text_rect = r;
    app.chat_cells = cells(f, r);
    if app.chat_scroll > 0 && r.height > 0 {
        // Scrolled up: say so where the newest lines would be.
        let text = format!(" ↓ {} below ", plural(app.chat_scroll, "line"));
        let tw = (width(&text) as u16).min(r.width);
        f.render_widget(
            Paragraph::new(Span::styled(
                text,
                Style::default().fg(app.theme.dim).bg(app.theme.selection),
            )),
            Rect {
                x: r.x + r.width - tw,
                y: r.y + r.height - 1,
                width: tw,
                height: 1,
            },
        );
    }
}

fn editor(f: &mut Frame, app: &mut App, r: Rect) {
    let t = app.theme.clone();
    let typing = app.question.as_ref().is_some_and(|q| q.typing);
    let noting = app.ask.as_ref().is_some_and(|a| a.noting) || typing;
    let focused = app.focus == Focus::Editor || noting;
    // The rule carries a title only when there is something to say.
    let title = if typing {
        Some("Your answer".to_string())
    } else if noting {
        Some("Tell Pigeon what to do instead".to_string())
    } else if !app.attachments.is_empty() {
        let list: Vec<String> = app
            .attachments
            .iter()
            .enumerate()
            .map(|(i, im)| format!("[Image #{} {}×{}]", i + 1, im.width, im.height))
            .collect();
        Some(format!("{} · backspace removes", list.join(" ")))
    } else {
        None
    };
    let rule = if noting {
        t.accent
    } else if focused {
        t.dim
    } else {
        t.border
    };
    let mut block = Block::new()
        .borders(Borders::TOP | Borders::BOTTOM)
        .border_style(Style::default().fg(rule));
    if let Some(s) = title {
        block = block.title(Span::styled(
            format!(" {s} "),
            Style::default().fg(t.accent),
        ));
    }
    let inner = block.inner(r);
    f.render_widget(block, r);
    f.render_widget(
        Paragraph::new(Span::styled(
            "❯",
            Style::default().fg(if focused { t.fg } else { t.dim }),
        )),
        Rect { height: 1, ..inner },
    );
    app.editor
        .ta
        .set_cursor_style(if focused && !app.read_only {
            Style::default().bg(t.fg).fg(t.bg)
        } else {
            Style::default()
        });
    let inner = Rect {
        x: inner.x + 2,
        width: inner.width.saturating_sub(2),
        ..inner
    };
    f.render_widget(&app.editor.ta, inner);
}

/// The `/` and `@` menu, under the prompt.
fn menu(f: &mut Frame, app: &App, r: Rect) {
    let Some(p) = &app.popup else { return };
    let t = &app.theme;
    let h = r.height as usize;
    let w = r.width as usize;
    let start = (p.sel + 1).saturating_sub(h);
    let col = if p.kind == PopupKind::Slash {
        let longest = p.items.iter().map(|(a, _)| width(a)).max().unwrap_or(0);
        longest.clamp(10, 28) + 2
    } else {
        0
    };
    let lines: Vec<Line> = p
        .items
        .iter()
        .enumerate()
        .skip(start)
        .take(h)
        .map(|(i, (a, b))| {
            let st = Style::default().fg(if i == p.sel { t.accent } else { t.dim });
            let name = clip(a, w.saturating_sub(2));
            let pad = col.saturating_sub(width(&name)).max(2);
            let free = w.saturating_sub(2 + width(&name) + pad);
            Line::from(vec![
                Span::raw("  "),
                Span::styled(name, st),
                Span::raw(" ".repeat(pad)),
                Span::styled(clip(b.lines().next().unwrap_or(""), free), st),
            ])
        })
        .collect();
    f.render_widget(Paragraph::new(lines), r);
}

fn diff_lines(t: &Theme, unified: &str, w: usize, side: bool) -> Vec<Line<'static>> {
    let mut rows: Vec<(char, Option<usize>, Option<usize>, String)> = Vec::new();
    let (mut o, mut n) = (0usize, 0usize);
    for l in unified.lines() {
        if l.starts_with("---") || l.starts_with("+++") {
            continue;
        }
        if let Some(rest) = l.strip_prefix("@@") {
            let nums: Vec<usize> = rest
                .split(|c: char| !c.is_ascii_digit())
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse().ok())
                .collect();
            o = nums.first().copied().unwrap_or(1);
            n = nums.get(2).copied().or(nums.get(1).copied()).unwrap_or(1);
            rows.push(('@', None, None, l.to_string()));
            continue;
        }
        let (tag, body) = l.split_at(l.chars().next().map(|c| c.len_utf8()).unwrap_or(0));
        match tag {
            "+" => {
                rows.push(('+', None, Some(n), body.to_string()));
                n += 1;
            }
            "-" => {
                rows.push(('-', Some(o), None, body.to_string()));
                o += 1;
            }
            _ => {
                rows.push((' ', Some(o), Some(n), body.to_string()));
                o += 1;
                n += 1;
            }
        }
    }
    let add = Style::default().bg(t.add_bg).fg(t.add_fg);
    let del = Style::default().bg(t.del_bg).fg(t.del_fg);
    let ctx = Style::default().fg(t.fg);
    let dim = Style::default().fg(t.dim);
    let cell =
        |num: Option<usize>, sign: &str, body: &str, st: Style, cw: usize| -> Vec<Span<'static>> {
            let gutter = num
                .map(|x| format!("{x:>4} "))
                .unwrap_or_else(|| "     ".into());
            let text = clip(&body.replace('\t', "    "), cw.saturating_sub(7));
            let pad = cw.saturating_sub(5 + 2 + width(&text));
            vec![
                Span::styled(gutter, dim),
                Span::styled(format!("{sign} "), st),
                Span::styled(format!("{text}{}", " ".repeat(pad)), st),
            ]
        };
    let mut out = Vec::new();
    if !side {
        for (tag, on, nn, body) in rows {
            match tag {
                '@' => out.push(Line::from(Span::styled(
                    body,
                    Style::default().fg(t.accent2),
                ))),
                '+' => out.push(Line::from(cell(nn, "+", &body, add, w))),
                '-' => out.push(Line::from(cell(on, "−", &body, del, w))),
                _ => out.push(Line::from(cell(nn, " ", &body, ctx, w))),
            }
        }
        return out;
    }
    let half = w.saturating_sub(1) / 2;
    let mut i = 0;
    while i < rows.len() {
        let (tag, on, nn, body) = &rows[i];
        match tag {
            '@' => {
                out.push(Line::from(Span::styled(
                    body.clone(),
                    Style::default().fg(t.accent2),
                )));
                i += 1;
            }
            ' ' => {
                let mut l = cell(*on, " ", body, ctx, half);
                l.push(Span::styled("│", Style::default().fg(t.border)));
                l.extend(cell(*nn, " ", body, ctx, half));
                out.push(Line::from(l));
                i += 1;
            }
            _ => {
                let mut dels = Vec::new();
                let mut adds = Vec::new();
                while i < rows.len() && rows[i].0 == '-' {
                    dels.push(rows[i].clone());
                    i += 1;
                }
                while i < rows.len() && rows[i].0 == '+' {
                    adds.push(rows[i].clone());
                    i += 1;
                }
                for k in 0..dels.len().max(adds.len()) {
                    let mut l = match dels.get(k) {
                        Some(d) => cell(d.1, "−", &d.3, del, half),
                        None => vec![Span::raw(" ".repeat(half))],
                    };
                    l.push(Span::styled("│", Style::default().fg(t.border)));
                    l.extend(match adds.get(k) {
                        Some(a) => cell(a.2, "+", &a.3, add, half),
                        None => vec![Span::raw(" ".repeat(half))],
                    });
                    out.push(Line::from(l));
                }
            }
        }
    }
    out
}

fn viewer(f: &mut Frame, app: &mut App, r: Rect) {
    let t = app.theme.clone();
    let focused = app.focus == Focus::Viewer;
    let block = Block::new()
        .borders(Borders::LEFT)
        .border_type(border_type(app))
        .border_style(Style::default().fg(if focused { t.accent } else { t.border }));
    let inner = block.inner(r);
    f.render_widget(block, r);
    let inner = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(1),
        ..inner
    };
    if inner.height < 4 {
        return;
    }
    let w = inner.width as usize;
    // Tabs, starting late enough that the open one fits.
    let on = TABS
        .iter()
        .position(|tab| *tab == app.viewer.tab)
        .unwrap_or(0);
    let mut first = 0;
    while first < on
        && TABS[first..=on]
            .iter()
            .map(|tab| width(tab.label()) + 2)
            .sum::<usize>()
            > w
    {
        first += 1;
    }
    let mut tabs = Vec::new();
    for (i, tab) in TABS.iter().enumerate().skip(first) {
        let st = if i == on {
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.dim)
        };
        if i > first {
            tabs.push(Span::raw("  "));
        }
        tabs.push(Span::styled(tab.label(), st));
    }
    let tabs = clip_spans(tabs, w);
    f.render_widget(
        Paragraph::new(Line::from(tabs)),
        Rect { height: 1, ..inner },
    );

    let follow = if app.viewer.follow {
        "following · f"
    } else {
        "pinned · f"
    };
    let (head_left, head_style, body, anchor_bottom): (String, Style, Vec<Line<'static>>, bool) =
        match app.viewer.tab {
            Tab::File => match &app.viewer.file {
                Some((path, start, text)) => {
                    let n = text.lines().count();
                    let hl = highlight(text, path, &t);
                    let lines = hl
                        .into_iter()
                        .enumerate()
                        .map(|(i, spans)| {
                            let mut l = vec![Span::styled(
                                format!("{:>4} ", start + i),
                                Style::default().fg(t.dim),
                            )];
                            l.extend(spans);
                            Line::from(l)
                        })
                        .collect();
                    (
                        format!("{path}  lines {start}-{}", start + n.saturating_sub(1)),
                        Style::default().fg(t.accent),
                        lines,
                        false,
                    )
                }
                None => (
                    "no file yet".into(),
                    Style::default().fg(t.dim),
                    vec![Line::from(Span::styled(
                        "Files the agent reads appear here.",
                        Style::default().fg(t.dim),
                    ))],
                    false,
                ),
            },
            Tab::Diff => match &app.viewer.diff {
                Some((path, unified, a, d, pending)) => {
                    let state = if *pending {
                        "pending · not applied"
                    } else {
                        "applied"
                    };
                    (
                        format!(
                            "{path}  +{a} −{d}  {state}  {}",
                            if app.viewer.side_by_side {
                                "· side by side (d)"
                            } else {
                                "· d side by side"
                            }
                        ),
                        Style::default().fg(if *pending { t.warn } else { t.accent }),
                        diff_lines(&t, unified, w, app.viewer.side_by_side),
                        false,
                    )
                }
                None => (
                    "no changes yet".into(),
                    Style::default().fg(t.dim),
                    vec![Line::from(Span::styled(
                        "Edits appear here as diffs, before you approve them.",
                        Style::default().fg(t.dim),
                    ))],
                    false,
                ),
            },
            Tab::Output => match &app.viewer.output {
                Some((_, title, text, running)) => {
                    let lines = text
                        .lines()
                        .map(|l| {
                            Line::from(Span::styled(
                                clip(&l.replace('\t', "    "), w),
                                Style::default().fg(t.fg),
                            ))
                        })
                        .collect();
                    (
                        format!("{title}{}", if *running { "  running" } else { "" }),
                        Style::default().fg(t.accent),
                        lines,
                        true,
                    )
                }
                None => (
                    "no command yet".into(),
                    Style::default().fg(t.dim),
                    vec![Line::from(Span::styled(
                        "Shell commands and their live output appear here.",
                        Style::default().fg(t.dim),
                    ))],
                    false,
                ),
            },
            Tab::Debug => {
                let lines: Vec<Line> = app
                    .debug_text()
                    .lines()
                    .map(|l| {
                        let style = if l.starts_with('▶') {
                            Style::default().fg(t.warn).add_modifier(Modifier::BOLD)
                        } else if l == "Stack" || l == "Variables" || l.starts_with("Stopped") {
                            Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
                        } else if l.starts_with("  ") {
                            Style::default().fg(t.fg)
                        } else {
                            Style::default().fg(t.dim)
                        };
                        Line::from(Span::styled(clip(l, w.saturating_sub(2)), style))
                    })
                    .collect();
                let title = match &app.debug {
                    Some(d) => format!("{} · /debug stop ends it", d.state),
                    None => "no session".into(),
                };
                (title, Style::default().fg(t.accent), lines, true)
            }
            Tab::Problems => {
                let errors = app
                    .problems
                    .iter()
                    .filter(|d| d.severity == "error")
                    .count();
                let warnings = app.problems.len() - errors;
                let lines: Vec<Line> = app
                    .problems_text()
                    .lines()
                    .map(|l| {
                        let color = if l.contains(" error: ") {
                            t.error
                        } else if l.contains(" warning: ") {
                            t.warn
                        } else {
                            t.dim
                        };
                        Line::from(Span::styled(
                            clip(l, w.saturating_sub(2)),
                            Style::default().fg(color),
                        ))
                    })
                    .collect();
                (
                    format!("{errors} errors · {warnings} warnings"),
                    Style::default().fg(t.accent),
                    lines,
                    true,
                )
            }
            Tab::Processes => {
                let text = app.processes_text();
                let running = app.processes.iter().filter(|p| p.running).count();
                let lines: Vec<Line> = text
                    .lines()
                    .map(|l| {
                        let style = if l.starts_with("bg_") {
                            Style::default().fg(t.fg).add_modifier(Modifier::BOLD)
                        } else if l.starts_with("──") {
                            Style::default().fg(t.accent)
                        } else {
                            Style::default().fg(t.dim)
                        };
                        Line::from(Span::styled(clip(l, w.saturating_sub(2)), style))
                    })
                    .collect();
                (
                    format!("{running} running · /tasks stop ID"),
                    Style::default().fg(t.accent),
                    lines,
                    false,
                )
            }
            Tab::Plan => {
                let lines: Vec<Line> = if app.todos.is_empty() {
                    vec![Line::from(Span::styled(
                        "For longer tasks the agent writes its plan here and checks items off as it goes.",
                        Style::default().fg(t.dim),
                    ))]
                } else {
                    pigeon_core::todo_rows(&app.todos)
                        .into_iter()
                        .map(|(depth, td)| {
                            let mut l = vec![Span::raw("  ".repeat(depth))];
                            l.extend(todo_spans(&t, td.status, td.content.clone()));
                            Line::from(l)
                        })
                        .collect()
                };
                let (done, total, _) = pigeon_core::todo_progress(&app.todos);
                (
                    if total == 0 {
                        "no plan yet".into()
                    } else {
                        format!("{done} of {total} done")
                    },
                    Style::default().fg(t.accent),
                    lines,
                    true,
                )
            }
            Tab::Context => {
                let lines = match &app.viewer.context {
                    Some(c) => {
                        let total = c.total().max(1);
                        let row = |name: &str, v: u64, note: String| -> Line<'static> {
                            let barw = 18usize;
                            let fill = ((v as f64 / total as f64) * barw as f64).round() as usize;
                            Line::from(vec![
                                Span::styled(format!("{name:<16}"), Style::default().fg(t.fg)),
                                Span::styled(
                                    format!("{:>9} ", human_tokens(v)),
                                    Style::default().fg(t.fg),
                                ),
                                Span::styled(
                                    "█".repeat(fill.min(barw)),
                                    Style::default().fg(t.accent),
                                ),
                                Span::styled(
                                    "░".repeat(barw - fill.min(barw)),
                                    Style::default().fg(t.border),
                                ),
                                Span::styled(format!("  {note}"), Style::default().fg(t.dim)),
                            ])
                        };
                        let mut v = vec![
                            row(
                                "system prompt",
                                c.system,
                                "instructions, environment, PIGEON.md / AGENTS.md / CLAUDE.md"
                                    .into(),
                            ),
                            row("tools", c.tools, format!("{} tools", c.tool_count)),
                            row(
                                "messages",
                                c.messages,
                                format!("{} messages", c.message_count),
                            ),
                        ];
                        if let Some((name, n)) = &c.largest_result {
                            v.push(row("  largest result", *n, name.clone()));
                        }
                        v.push(Line::default());
                        let win = context_window(&app.model_label)
                            .map(|w| {
                                format!(
                                    " of {} ({:.1}%)",
                                    human_tokens(w),
                                    c.total() as f64 * 100.0 / w as f64
                                )
                            })
                            .unwrap_or_default();
                        v.push(Line::from(vec![
                            Span::styled(
                                format!("{:<16}{:>9}", "estimated total", human_tokens(c.total())),
                                Style::default().fg(t.fg).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(win, Style::default().fg(t.dim)),
                        ]));
                        if c.last_reported_input > 0 {
                            v.push(Line::from(Span::styled(
                                format!(
                                    "last request used {} input tokens (reported by the provider)",
                                    human_tokens(c.last_reported_input)
                                ),
                                Style::default().fg(t.dim),
                            )));
                        }
                        if let Some(pct) = (c.cache_read * 100).checked_div(c.session_input) {
                            v.push(Line::from(Span::styled(
                                format!(
                                    "prompt cache this session: {}% of input read from cache ({} read, {} written)",
                                    pct,
                                    human_tokens(c.cache_read),
                                    human_tokens(c.cache_write)
                                ),
                                Style::default().fg(t.dim),
                            )));
                        }
                        v.push(Line::from(Span::styled(
                            "Estimates use about 4 characters per token.",
                            Style::default().fg(t.dim),
                        )));
                        v
                    }
                    None => vec![Line::from(Span::styled(
                        "Shown when no request is running.",
                        Style::default().fg(t.dim),
                    ))],
                };
                (
                    format!("next request · {}", model_name(&app.model_label)),
                    Style::default().fg(t.accent),
                    lines,
                    false,
                )
            }
            Tab::Events => {
                let lines = app
                    .events_log
                    .iter()
                    .map(|l| {
                        let (ts, rest) = l.split_at(12.min(l.len()));
                        let rest = rest.trim_start();
                        let (name, detail) = rest.split_at(17.min(rest.len()));
                        let color = if name.starts_with("Warning") || name.starts_with("Error") {
                            t.warn
                        } else if name.starts_with("Permission") {
                            t.accent2
                        } else {
                            t.accent
                        };
                        Line::from(vec![
                            Span::styled(format!("{ts} "), Style::default().fg(t.dim)),
                            Span::styled(name.to_string(), Style::default().fg(color)),
                            Span::styled(
                                clip(detail, w.saturating_sub(30)),
                                Style::default().fg(t.fg),
                            ),
                        ])
                    })
                    .collect();
                (
                    format!(
                        "{} events · logs in {}",
                        app.events_log.len(),
                        app.dirs.logs().display()
                    ),
                    Style::default().fg(t.accent),
                    lines,
                    true,
                )
            }
        };
    let hl = clip(&head_left, w.saturating_sub(width(follow) + 2));
    let pad = w.saturating_sub(width(&hl) + width(follow));
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(hl, head_style),
            Span::raw(" ".repeat(pad)),
            Span::styled(follow, Style::default().fg(t.dim)),
        ])),
        Rect {
            y: inner.y + 1,
            height: 1,
            ..inner
        },
    );
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(w),
            Style::default().fg(t.border),
        ))),
        Rect {
            y: inner.y + 2,
            height: 1,
            ..inner
        },
    );
    let body_r = Rect {
        y: inner.y + 3,
        height: inner.height - 3,
        ..inner
    };
    let h = body_r.height as usize;
    let max = body.len().saturating_sub(h);
    let start = if anchor_bottom {
        app.viewer.scroll = app.viewer.scroll.min(max);
        max - app.viewer.scroll
    } else {
        app.viewer.scroll = app.viewer.scroll.min(max);
        app.viewer.scroll
    };
    let vis: Vec<Line> = body[start..(start + h).min(body.len())].to_vec();
    f.render_widget(Paragraph::new(vis), body_r);
    app.viewer_text_rect = body_r;
    app.viewer_cells = cells(f, body_r);
}

/// Pickers and dialogs: a sheet at the bottom, over the prompt.
fn overlay(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let Some(ov) = &app.overlay else { return };
    let sel_st = Style::default().fg(t.accent).add_modifier(Modifier::BOLD);
    let norm = Style::default().fg(t.fg);
    let dim = Style::default().fg(t.dim);
    let (title, mut lines, footer, sel_line): (&str, Vec<Line>, &str, Option<usize>) = match ov {
        Overlay::Help => {
            let keys = [
                ("Enter", "send"),
                ("Alt+Enter / Shift+Enter / Ctrl+J", "new line"),
                ("Esc", "interrupt the agent · close · back to the prompt"),
                (
                    "Shift+Tab",
                    "cycle permission mode (Ask first → Accept edits → Auto → Plan only)",
                ),
                (
                    "Ctrl+B",
                    "let the running command go on in the background (tmux: press twice)",
                ),
                ("Ctrl+P", "model picker"),
                ("? / /help", "this list (? in an empty prompt)"),
                ("/", "commands (at the start of the prompt)"),
                ("@", "attach a file"),
                ("Alt+1 / Alt+2 / Alt+3", "focus chat / viewer / prompt"),
                (
                    "Chat: ↑↓ Enter",
                    "select a tool call and open it in the viewer",
                ),
                ("Viewer: ←→ 1-5", "switch tabs"),
                (
                    "Viewer: f / d",
                    "follow the agent or pin · side-by-side diff",
                ),
                (
                    "Ctrl+← / Ctrl+→",
                    "resize the columns (chat or viewer focused)",
                ),
                ("Ctrl+\\", "show or hide the viewer (files, diffs, output…)"),
                ("Ctrl+O", "open the last tool call in the viewer"),
                ("F12", "Events tab"),
                (
                    "PgUp / PgDn, mouse wheel",
                    "scroll the panel (the wheel scrolls the one under the pointer)",
                ),
                (
                    "Drag",
                    "select text in the chat or viewer; copied when you let go",
                ),
                (
                    "y",
                    "copy: chat → selected tool output or last reply · viewer → whole tab",
                ),
                ("/copy", "copy the last reply"),
                ("Ctrl+Z / Ctrl+Y", "undo / redo in the prompt"),
                ("Ctrl+A, Shift+arrows", "select · Ctrl+X cut · Ctrl+C copy"),
                ("Ctrl+E", "expand pasted text"),
                ("Ctrl+C twice", "quit"),
            ];
            let mut l: Vec<Line> = keys
                .iter()
                .map(|(k, d)| {
                    Line::from(vec![
                        Span::styled(format!("{k:<34}"), Style::default().fg(t.accent)),
                        Span::styled(*d, norm),
                    ])
                })
                .collect();
            l.push(Line::default());
            l.push(Line::from(Span::styled(
                "Commands: /model /mode /skills /theme /resume /clear /context /cost /debug /help /exit",
                dim,
            )));
            ("Keys", l, "any key closes", None)
        }
        Overlay::Modes { sel } => {
            let modes = Mode::ALL.map(|m| (m.title(), m.about()));
            let l = modes
                .iter()
                .enumerate()
                .map(|(i, (m, d))| {
                    let on = i == *sel;
                    Line::from(vec![
                        Span::styled(
                            format!("{} {m:<14}", if on { "❯" } else { " " }),
                            if on { sel_st } else { norm },
                        ),
                        Span::styled(*d, dim),
                    ])
                })
                .collect();
            (
                "Permission mode",
                l,
                "↑↓ choose · Enter set · Esc close",
                Some(*sel),
            )
        }
        Overlay::Skills { filter, sel } => {
            let rows = app.skill_rows(filter);
            let mut l = vec![
                Line::from(vec![
                    Span::styled("⌕ ", dim),
                    Span::styled(filter.clone(), norm),
                    Span::styled("▏", Style::default().fg(t.accent)),
                    Span::styled(
                        if filter.is_empty() {
                            "  type to search"
                        } else {
                            ""
                        },
                        dim,
                    ),
                ]),
                Line::default(),
            ];
            if rows.is_empty() {
                let none = if app.skills.is_empty() {
                    "No skills yet. Put a folder with a SKILL.md in .pigeon/skills or ~/.config/pigeon/skills."
                } else {
                    "No skill matches."
                };
                l.push(Line::from(Span::styled(none, dim)));
            }
            let col = rows
                .iter()
                .map(|s| width(&s.name))
                .max()
                .unwrap_or(0)
                .clamp(10, 32);
            let w = area.width as usize;
            for (i, s) in rows.iter().enumerate() {
                let on = i == *sel;
                let name = clip(&s.name, col);
                let gap = " ".repeat(col - width(&name) + 2);
                let place = s.source.label();
                let about = s.description.lines().next().unwrap_or("");
                l.push(Line::from(vec![
                    Span::styled(
                        format!("{} ", if on { "❯" } else { " " }),
                        if on { sel_st } else { norm },
                    ),
                    if s.enabled {
                        Span::styled("✓ ", Style::default().fg(t.ok))
                    } else {
                        Span::styled("  ", dim)
                    },
                    Span::styled(
                        name,
                        if on {
                            sel_st
                        } else if s.enabled {
                            norm
                        } else {
                            dim
                        },
                    ),
                    Span::raw(gap),
                    Span::styled(
                        clip(
                            &format!("{}{place} · {about}", if s.enabled { "" } else { "off · " }),
                            w.saturating_sub(col + 6),
                        ),
                        dim,
                    ),
                ]));
            }
            (
                "Skills",
                l,
                "↑↓ move · Enter start · Space on/off · Esc close",
                Some(*sel + 2),
            )
        }
        Overlay::Remember { text, sel } => {
            let opts = [
                (
                    "Project memory",
                    "this project only; the agent sees it in new sessions",
                ),
                ("Global memory", "every project"),
                ("PIGEON.md", "appended to this project's instruction file"),
            ];
            let mut l = vec![
                Line::from(Span::styled(
                    format!("“{}”", text.chars().take(70).collect::<String>()),
                    norm,
                )),
                Line::default(),
            ];
            l.extend(opts.iter().enumerate().map(|(i, (m, d))| {
                let on = i == *sel;
                Line::from(vec![
                    Span::styled(
                        format!("{} {m:<16}", if on { "❯" } else { " " }),
                        if on { sel_st } else { norm },
                    ),
                    Span::styled(*d, dim),
                ])
            }));
            (
                "Remember",
                l,
                "↑↓ choose · Enter save · Esc cancel",
                Some(*sel + 2),
            )
        }
        Overlay::Plan { sel } => {
            let mut l = Vec::new();
            if let Some(p) = &app.plan {
                l.push(Line::from(Span::styled(
                    clip(&p.title, 90),
                    Style::default().fg(t.fg).add_modifier(Modifier::BOLD),
                )));
                l.push(Line::default());
                for (i, s) in p.steps.iter().enumerate() {
                    l.push(Line::from(vec![
                        Span::styled(format!("{:>3}  {:<50}", i + 1, clip(&s.title, 49)), norm),
                        Span::styled(clip(&p.step_note(i), 36), dim),
                    ]));
                }
                l.push(Line::default());
                l.push(Line::from(Span::styled(
                    if p.from_checklist {
                        "One step after another: the plan doesn't say what depends on what.".into()
                    } else {
                        clip(&format!("Order: {}", p.order()), 90)
                    },
                    dim,
                )));
                l.push(Line::default());
            }
            for (i, o) in crate::app::PLAN_CHOICES.iter().enumerate() {
                l.push(Line::from(Span::styled(
                    format!("{} {o}", if i == *sel { "❯" } else { " " }),
                    if i == *sel { sel_st } else { norm },
                )));
            }
            let line = l.len().saturating_sub(crate::app::PLAN_CHOICES.len()) + *sel;
            (
                "Plan ready",
                l,
                "↑↓ choose · Enter confirm · Esc later (/plan)",
                Some(line),
            )
        }
        Overlay::BypassConfirm { sel } => {
            let mut l = vec![
                Line::from(Span::styled(
                    "Every write, command and web request will run without asking,",
                    norm,
                )),
                Line::from(Span::styled(
                    "including paths outside this project. Use it only in a throwaway environment.",
                    norm,
                )),
                Line::default(),
            ];
            for (i, o) in [
                "No, keep the current mode",
                "Yes, stop asking for this session",
            ]
            .iter()
            .enumerate()
            {
                l.push(Line::from(Span::styled(
                    format!("{} {}. {o}", if i == *sel { "❯" } else { " " }, i + 1),
                    if i == *sel { sel_st } else { norm },
                )));
            }
            (
                "Turn on Don't ask mode?",
                l,
                "↑↓ choose · Enter confirm · Esc cancel",
                None,
            )
        }
        Overlay::Resume { list, sel } => {
            let l = list
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let on = i == *sel;
                    Line::from(vec![
                        Span::styled(
                            format!(
                                "{} {:<13}",
                                if on { "❯" } else { " " },
                                App::resume_label(s)
                            ),
                            if on { sel_st } else { norm },
                        ),
                        Span::styled(
                            format!("{:<48}", clip(&s.title, 46)),
                            if on { sel_st } else { norm },
                        ),
                        Span::styled(
                            format!(" {:>3} turns · {}", s.turns, model_name(&s.model)),
                            dim,
                        ),
                    ])
                })
                .collect();
            (
                "Resume a session",
                l,
                "↑↓ move · Enter open · i timeline · Esc cancel",
                Some(*sel),
            )
        }
        Overlay::Themes { sel, .. } => {
            let l = app
                .themes
                .iter()
                .enumerate()
                .map(|(i, th)| {
                    let on = i == *sel;
                    let th2 = th.for_depth(app.depth);
                    Line::from(vec![
                        Span::styled(
                            format!("{} {:<20}", if on { "❯" } else { " " }, th.name),
                            if on { sel_st } else { norm },
                        ),
                        Span::styled("■", Style::default().fg(th2.bg)),
                        Span::styled("■", Style::default().fg(th2.accent)),
                        Span::styled("■", Style::default().fg(th2.accent2)),
                        Span::styled("■", Style::default().fg(th2.ok)),
                        Span::styled(format!("   {}", th.id), dim),
                    ])
                })
                .collect();
            (
                "Theme",
                l,
                "↑↓ preview · Enter keep (saved to config.toml) · Esc revert",
                Some(*sel),
            )
        }
        Overlay::Models(mp) => {
            let mut l = vec![
                Line::from(vec![
                    Span::styled("⌕ ", dim),
                    Span::styled(mp.filter.clone(), norm),
                    Span::styled("▏", Style::default().fg(t.accent)),
                    Span::styled(
                        if mp.filter.is_empty() {
                            "  type to search, or provider:model for one that isn't listed"
                        } else {
                            ""
                        },
                        dim,
                    ),
                ]),
                Line::default(),
            ];
            if mp.entries.is_none() {
                l.push(Line::from(Span::styled("Checking providers…", dim)));
            }
            let rows = app.model_rows(mp);
            let offset = l.len();
            for (i, r) in rows.iter().enumerate() {
                if r.header {
                    let st = if r.detail.starts_with('✓') || r.detail.starts_with('●') {
                        Style::default().fg(t.ok)
                    } else {
                        Style::default().fg(t.dim)
                    };
                    l.push(Line::from(vec![
                        Span::styled(
                            format!("{:<16} ", r.label),
                            Style::default().fg(t.fg).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(r.detail.clone(), st),
                    ]));
                } else {
                    let on = i == mp.sel && r.pick.is_some();
                    l.push(Line::from(vec![
                        Span::styled(
                            format!(
                                "  {} {:<40}",
                                if on { "❯" } else { " " },
                                clip(&r.label, 40)
                            ),
                            if on {
                                sel_st
                            } else if r.pick.is_none() {
                                dim
                            } else {
                                norm
                            },
                        ),
                        Span::styled(clip(&r.detail, if r.current { 34 } else { 44 }), dim),
                        Span::styled(
                            if r.current { "  ✓ in use" } else { "" },
                            Style::default().fg(t.accent),
                        ),
                    ]));
                }
            }
            (
                "Select model",
                l,
                "↑↓ move · Enter switch · Esc close",
                Some(mp.sel + offset),
            )
        }
    };
    // Rule, title, blank, content, blank, footer.
    let max_h = area.height.saturating_sub(1);
    let content_h = max_h.saturating_sub(5) as usize;
    // Keep the selected row visible.
    if let Some(s) = sel_line
        && lines.len() > content_h
        && s >= content_h
    {
        let cut = s + 1 - content_h;
        lines.drain(..cut.min(lines.len()));
    }
    lines.truncate(content_h);
    let h = (lines.len() as u16 + 5).min(max_h);
    let r = Rect {
        y: area.y + area.height - h,
        height: h,
        ..area
    };
    let color = if matches!(ov, Overlay::BypassConfirm { .. }) {
        t.error
    } else {
        t.accent
    };
    let mut all = vec![
        Line::from(Span::styled(
            title,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )),
        Line::default(),
    ];
    all.extend(lines);
    all.push(Line::default());
    all.push(Line::from(Span::styled(footer, dim)));
    f.render_widget(Clear, r);
    f.render_widget(
        Paragraph::new(all).block(
            Block::new()
                .borders(Borders::TOP)
                .border_style(Style::default().fg(color))
                .style(t.base()),
        ),
        r,
    );
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use pigeon_core::testing::MockProvider;
    use pigeon_core::{
        Agent, AgentConfig, AgentEvent, PermissionAsk, PermissionState, Todo, ToolCtx, ToolRegistry,
    };
    use ratatui::{Terminal, backend::TestBackend};
    use serde_json::json;

    use super::*;

    fn app() -> (App, tempfile::TempDir) {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = pigeon_config::Dirs {
            config: tmp.path().join("cfg"),
            data: tmp.path().join("data"),
            state: tmp.path().join("state"),
        };
        let cwd = tmp.path().join("proj");
        std::fs::create_dir_all(&cwd).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let agent = Agent::new(
            Arc::new(MockProvider::new(vec![])),
            ToolRegistry::default(),
            Arc::new(Mutex::new(PermissionState::default())),
            ToolCtx::new(cwd.clone(), Arc::new(pigeon_tools::HostExecutor::new())),
            AgentConfig::default(),
            tx,
        );
        let rt = pigeon_config::Runtime::new(Default::default(), dirs.clone());
        (App::new(agent, Arc::new(rt), dirs, cwd, false, false), tmp)
    }

    fn screen(app: &mut App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, app)).unwrap();
        let b = t.backend().buffer().clone();
        (0..h)
            .map(|y| {
                let l: String = (0..w).map(|x| b[(x, y)].symbol()).collect();
                format!("{}\n", l.trim_end())
            })
            .collect()
    }

    fn started(app: &mut App, id: &str, name: &str, summary: &str) {
        app.on_agent_event(AgentEvent::ToolCallStarted {
            id: id.into(),
            name: name.into(),
            summary: summary.into(),
            input: json!({"command": summary}),
        });
    }

    fn finished(app: &mut App, id: &str, name: &str, output: &str, preview: Option<Preview>) {
        app.on_agent_event(AgentEvent::ToolCallFinished {
            id: id.into(),
            name: name.into(),
            is_error: false,
            duration_ms: 5,
            summary: Some("exit 0".into()),
            output: output.into(),
            preview,
        });
    }

    fn ask(app: &mut App, id: &str, tool: &str, kind: ToolKind, summary: &str, p: Preview) {
        let (a, _rx) =
            PermissionAsk::new(id.into(), tool.into(), kind, summary.into(), Some(p), false);
        app.on_agent_event(AgentEvent::PermissionRequest(a));
    }

    fn key(app: &mut App, c: char, m: KeyModifiers) {
        app.on_key(KeyEvent::new(KeyCode::Char(c), m));
    }

    fn diff() -> Preview {
        Preview::Diff {
            path: "a.rs".into(),
            unified: "--- a\n+++ b\n@@ -1,2 +1,2 @@\n fn a() {\n-    old();\n+    new();\n".into(),
            added: 1,
            removed: 1,
        }
    }

    #[test]
    fn steps_show_their_result_and_the_viewer_stays_closed() {
        let (mut app, _t) = app();
        app.items.push(Item::User("fix it".into()));
        started(&mut app, "1", "edit_file", "a.rs");
        finished(&mut app, "1", "edit_file", "ok", Some(diff()));
        started(&mut app, "2", "shell", "seq 9");
        finished(&mut app, "2", "shell", "1\n2\n3\n4\n5\n[exit code 0]", None);
        let s = screen(&mut app, 120, 40);
        for want in [
            "❯ fix it",
            "● Edit(a.rs)",
            "⎿  Added 1 line, removed 1 line",
            "+     new();",
            "● Run(seq 9)",
            "… +2 lines (ctrl+o to expand)",
        ] {
            assert!(s.contains(want), "{want}\n{s}");
        }
        // No line numbers in the prompt.
        assert!(
            s.contains("❯  Ask Pigeon") || s.contains("❯ Ask Pigeon"),
            "{s}"
        );
        assert!(!s.contains("Problems") && !s.contains("@@") && !s.contains("exit code"));
        key(&mut app, 'o', KeyModifiers::CONTROL);
        assert!(screen(&mut app, 120, 40).contains("Problems"));
        // The open tab is on screen however narrow the viewer is.
        app.viewer.tab = Tab::Events;
        assert!(screen(&mut app, 100, 40).contains("Events"));
        app.editor.set_text("hello");
        assert!(screen(&mut app, 120, 40).contains("❯ hello"));
        app.editor.set_text("");
        // Closing it gives the keyboard back to the prompt.
        app.focus = Focus::Viewer;
        key(&mut app, '\\', KeyModifiers::CONTROL);
        assert!(app.focus == Focus::Editor && !app.viewer_open());
        // Narrow screens show the viewer over the chat.
        screen(&mut app, 80, 30);
        key(&mut app, 'o', KeyModifiers::CONTROL);
        assert!(screen(&mut app, 80, 30).contains("Problems"));
    }

    #[test]
    fn permission_prompts_show_everything_being_approved() {
        let (mut app, _t) = app();
        let long = format!("echo {}\nrm -rf build && echo last", "word ".repeat(60));
        started(&mut app, "1", "shell", "echo word");
        let p = Preview::Command {
            command: long,
            cwd: "/x".into(),
        };
        ask(&mut app, "1", "shell", ToolKind::Execute, "echo word", p);
        let s = screen(&mut app, 80, 40);
        assert_eq!(s.matches("word").count() - 2, 60, "{s}");
        for want in ["rm -rf build && echo last", "Run this command?", "❯ 1. Yes"] {
            assert!(s.contains(want), "{want}\n{s}");
        }
        let p = Preview::Command {
            command: "ls -la".into(),
            cwd: "/x".into(),
        };
        app.ask = None;
        started(&mut app, "3", "shell", "ls -la");
        ask(&mut app, "3", "shell", ToolKind::Execute, "ls -la", p);
        let s = screen(&mut app, 80, 40);
        assert!(s.contains("● Run(ls -la)"), "{s}");
        // d opens the viewer, and closes it again where it hides the prompt.
        key(&mut app, 'd', KeyModifiers::NONE);
        assert!(!screen(&mut app, 80, 40).contains("Run this command?"));
        key(&mut app, 'd', KeyModifiers::NONE);
        assert!(screen(&mut app, 80, 40).contains("Run this command?"));

        app.ask.as_mut().unwrap().ask.reason = Some("It deploys.".into());
        assert!(screen(&mut app, 80, 40).contains("Auto mode asks: It deploys."));
        app.set_mode(Mode::Auto);
        assert!(screen(&mut app, 80, 40).contains("⏵⏵ auto mode"));

        app.ask = None;
        started(&mut app, "2", "edit_file", "a.rs");
        ask(&mut app, "2", "edit_file", ToolKind::Write, "a.rs", diff());
        let s = screen(&mut app, 80, 40);
        assert!(s.contains("+     new();") && s.contains("Apply this change to a.rs?"));
    }

    #[test]
    fn question_mark_opens_help_only_in_an_empty_prompt() {
        let (mut app, _t) = app();
        key(&mut app, 'a', KeyModifiers::NONE);
        key(&mut app, '?', KeyModifiers::NONE);
        assert_eq!(app.editor.text(), "a?");
        app.editor.set_text("");
        key(&mut app, '?', KeyModifiers::NONE);
        assert!(matches!(app.overlay, Some(Overlay::Help)));
        assert!(screen(&mut app, 120, 50).contains("any key closes"));
    }

    #[test]
    fn a_command_typed_in_full_is_the_one_that_runs() {
        let (mut app, _t) = app();
        for c in "/mode".chars() {
            key(&mut app, c, KeyModifiers::NONE);
        }
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.overlay, Some(Overlay::Modes { sel: 0 })));
        assert!(screen(&mut app, 120, 40).contains("Auto"));
    }

    #[test]
    fn skills_can_be_found_started_and_switched_off() {
        let (mut app, tmp) = app();
        for (n, d) in [("zz-deploy", "Ship it"), ("zz-notes", "Write notes")] {
            let dir = tmp.path().join("cfg/skills").join(n);
            std::fs::create_dir_all(&dir).unwrap();
            let text = format!("---\nname: {n}\ndescription: {d}\n---\nDo it.");
            std::fs::write(dir.join("SKILL.md"), text).unwrap();
        }
        let press = |app: &mut App, c| app.on_key(KeyEvent::new(c, KeyModifiers::NONE));
        app.run_command("/skills zz-");
        let s = screen(&mut app, 120, 40);
        assert!(
            s.contains("❯ ✓ zz-deploy") && s.contains("Write notes"),
            "{s}"
        );
        press(&mut app, KeyCode::Char(' '));
        assert!(screen(&mut app, 120, 40).contains("off · "));
        let saved = std::fs::read_to_string(tmp.path().join("cfg/config.toml")).unwrap();
        assert!(saved.contains("zz-deploy"));
        // One that is off doesn't start.
        press(&mut app, KeyCode::Enter);
        assert!(app.overlay.is_some());
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert!(app.overlay.is_none());
        assert_eq!(app.editor.text(), "/zz-notes ");
    }

    #[test]
    fn a_slow_command_can_go_to_the_background() {
        let (mut app, _t) = app();
        app.busy = true;
        started(&mut app, "1", "shell", "cargo build");
        assert!(!screen(&mut app, 100, 40).contains("ctrl+b"));
        if let Some(Item::Tool(t)) = app.items.last_mut() {
            t.started -= std::time::Duration::from_secs(5);
        }
        assert!(screen(&mut app, 100, 40).contains("ctrl+b to run in background"));
        key(&mut app, 'b', KeyModifiers::CONTROL);
        assert!(screen(&mut app, 100, 40).contains("No command to move"));
        let done = pigeon_core::process::ProcessInfo {
            id: "bg_1".into(),
            command: "cargo build".into(),
            running: false,
            exit_code: Some(0),
            killed: false,
            background: true,
            log: String::new(),
            seconds: 5,
        };
        app.on_agent_event(AgentEvent::Process(done));
        assert!(screen(&mut app, 100, 40).contains("bg_1 finished (exit code 0): cargo build"));
    }

    #[test]
    fn the_mode_picker_reaches_every_mode() {
        let (mut app, _t) = app();
        app.run_command("/mode");
        for _ in 0..9 {
            app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.overlay, Some(Overlay::BypassConfirm { .. })));
    }

    #[test]
    fn progress_tasks_and_toasts() {
        let (mut app, _t) = app();
        app.busy = true;
        app.todos = (0..10)
            .map(|i| {
                Todo::new(
                    format!("task {i}"),
                    match i {
                        0..=4 => TodoStatus::Done,
                        5 => TodoStatus::InProgress,
                        _ => TodoStatus::Pending,
                    },
                )
            })
            .collect();
        let s = screen(&mut app, 120, 40);
        assert!(s.contains("task 5… (0s · esc to interrupt)"), "{s}");
        assert!(s.contains("■ task 5") && s.contains("5 of 10 tasks done"));
        app.set_mode(Mode::Bypass);
        app.toast("Press Ctrl+C again to quit.");
        let s = screen(&mut app, 50, 20);
        assert!(s.contains("Press Ctrl+C again to quit."), "{s}");
    }

    #[test]
    fn copied_text_has_no_marks() {
        let (mut app, _t) = app();
        app.on_agent_event(AgentEvent::TextDelta("one\n\n- two".into()));
        let s = screen(&mut app, 80, 30);
        let y = s.lines().position(|l| l.contains("● one")).unwrap() as u16;
        app.selection = Some(crate::app::Selection {
            pane: crate::app::Pane::Chat,
            anchor: (1, y),
            head: (60, y + 2),
            dragging: false,
        });
        assert!(
            app.selected_text().starts_with("one\n"),
            "{:?}",
            app.selected_text()
        );
    }

    #[test]
    fn small_screens_do_not_panic() {
        let (mut app, _t) = app();
        started(&mut app, "1", "edit_file", "a.rs");
        ask(&mut app, "1", "edit_file", ToolKind::Write, "a.rs", diff());
        app.busy = true;
        app.show_viewer = true;
        app.narrow_viewer = true;
        for (w, h) in [(1, 1), (5, 3), (20, 6), (40, 10), (100, 5)] {
            app.overlay = None;
            screen(&mut app, w, h);
            app.overlay = Some(Overlay::Help);
            screen(&mut app, w, h);
        }
    }
}
