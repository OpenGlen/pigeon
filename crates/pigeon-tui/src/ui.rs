//! Drawing. Two columns: chat + prompt editor on the left, the viewer on the right.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};

use crate::app::{
    App, Focus, Item, Level, Overlay, PopupKind, TABS, Tab, ToolState, context_window, human_tokens,
};
use crate::render::{clip, highlight, markdown, width, wrap};
use crate::theme::Theme;
use pigeon_core::{Mode, ToolKind, model_name, tool_label};

const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
pub const NARROW: u16 = 100;

fn pane<'a>(app: &App, title: &str, focused: bool) -> Block<'a> {
    let t = &app.theme;
    Block::bordered()
        .border_type(if app.plain_borders {
            BorderType::Plain
        } else {
            BorderType::Rounded
        })
        .border_style(Style::default().fg(if focused { t.accent } else { t.border }))
        .style(Style::default().bg(t.panel).fg(t.fg))
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(if focused { t.accent } else { t.dim }),
        ))
}

/// "▸ 2/5 · fix the parser" above the prompt.
fn plan_line(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let (done, total, cur) = pigeon_core::todo_progress(&app.todos);
    let mut spans = vec![
        Span::styled(" ▸ ", Style::default().fg(t.accent)),
        Span::styled(
            format!("{done}/{total}"),
            Style::default().fg(t.fg).add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(c) = cur {
        spans.push(Span::styled(
            format!(" · {}", clip(&c, area.width.saturating_sub(12) as usize)),
            Style::default().fg(t.fg),
        ));
    }
    spans.push(Span::styled("  (Plan tab)", Style::default().fg(t.dim)));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let t = app.theme.clone();
    f.render_widget(Block::default().style(t.base()), area);
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(6),
        Constraint::Length(1),
    ])
    .split(area);
    header(f, app, rows[0]);
    status(f, app, rows[2]);

    let body = Rect {
        x: rows[1].x + 1,
        y: rows[1].y,
        width: rows[1].width.saturating_sub(2),
        height: rows[1].height,
    };
    let wide = area.width >= NARROW;
    app.last_wide = wide;
    let show_side = wide && app.show_viewer;
    let (left, right) = if show_side {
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
    let editor_h = (app.editor.line_count().clamp(1, 12) as u16) + 2;
    // One line of task progress while the list has open items.
    let plan_h = u16::from(
        app.todos
            .iter()
            .any(|t| t.status != pigeon_core::TodoStatus::Done),
    );
    let lc = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(plan_h),
        Constraint::Length(editor_h),
    ])
    .split(left);
    chat(f, app, lc[0]);
    if plan_h > 0 {
        plan_line(f, app, lc[1]);
    }
    editor(f, app, lc[2]);
    app.chat_rect = lc[0];
    app.editor_rect = lc[2];
    app.viewer_rect = Rect::default();
    app.viewer_text_rect = Rect::default();
    if let Some(r) = right {
        viewer(f, app, r);
        app.viewer_rect = r;
    } else if !wide && app.narrow_viewer {
        f.render_widget(Clear, lc[0]);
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
    if app.popup.is_some() {
        popup(f, app, lc[1]);
    }
    if app.overlay.is_some() {
        // Dim everything behind the overlay.
        let buf = f.buffer_mut();
        for y in rows[1].y..rows[1].y + rows[1].height {
            for x in rows[1].x..rows[1].x + rows[1].width {
                if let Some(c) = buf.cell_mut((x, y)) {
                    c.set_fg(t.border);
                }
            }
        }
        overlay(f, app, rows[1]);
    }
}

fn header(f: &mut Frame, app: &App, r: Rect) {
    let t = &app.theme;
    let mut left = vec![
        Span::styled(
            " ◆ pigeon ",
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {} ", app.project), Style::default().fg(t.fg)),
    ];
    if let Some(b) = &app.branch {
        left.push(Span::styled(format!(" ⎇ {b} "), Style::default().fg(t.dim)));
    }
    let right = format!(
        "{}  ·  session {} ",
        model_name(&app.model_label),
        app.session_short()
    );
    let lw: usize = left.iter().map(|s| width(&s.content)).sum();
    let pad = (r.width as usize).saturating_sub(lw + width(&right));
    left.push(Span::raw(" ".repeat(pad)));
    left.push(Span::styled(right, Style::default().fg(t.dim)));
    f.render_widget(
        Paragraph::new(Line::from(left)).style(Style::default().bg(t.bg)),
        r,
    );
}

fn status(f: &mut Frame, app: &App, r: Rect) {
    let t = &app.theme;
    let mode = app.mode();
    let bar_bg = if mode == Mode::Bypass {
        t.error
    } else {
        t.status_bg
    };
    let chip_bg = match mode {
        Mode::Default => t.accent,
        Mode::AcceptEdits => t.warn,
        Mode::Plan => t.accent2,
        Mode::Bypass => t.error,
    };
    let chip_label = format!(" {} ", mode.title());
    let sep = Span::styled("│", Style::default().fg(t.border).bg(bar_bg));
    let seg = |s: String| Span::styled(s, Style::default().fg(t.fg).bg(bar_bg));
    let mut spans = vec![Span::styled(
        chip_label,
        Style::default()
            .fg(t.bg)
            .bg(chip_bg)
            .add_modifier(Modifier::BOLD),
    )];
    let ctx = match context_window(&app.model_label) {
        Some(w) => format!(
            " ctx {} / {}{} ",
            human_tokens(app.ctx_tokens),
            if pigeon_config::pricing::window_guessed(&app.model_label) {
                "~"
            } else {
                ""
            },
            human_tokens(w)
        ),
        None => format!(" ctx {} ", human_tokens(app.ctx_tokens)),
    };
    spans.push(seg(ctx));
    let errs = app
        .problems
        .iter()
        .filter(|d| d.severity == "error")
        .count();
    if errs > 0 {
        spans.push(sep.clone());
        spans.push(Span::styled(
            format!(" {errs} errors "),
            Style::default().fg(t.error).bg(bar_bg),
        ));
    }
    let bg = app.processes.iter().filter(|p| p.running).count();
    if bg > 0 {
        spans.push(sep.clone());
        spans.push(Span::styled(
            format!(" {bg} background · /tasks "),
            Style::default().fg(t.accent).bg(bar_bg),
        ));
    }
    if let Some(c) = &app.computer {
        let text = match c.state.as_str() {
            "controlling" if app.busy => {
                Some(" controlling your computer · Esc stops ".to_string())
            }
            "observing" if app.busy => Some(" looking at your screen · Esc stops ".to_string()),
            "stopped" => Some(" computer use paused: you took over ".to_string()),
            _ => None,
        };
        if let Some(text) = text {
            spans.push(sep.clone());
            spans.push(Span::styled(
                text,
                Style::default()
                    .fg(t.bg)
                    .bg(t.warn)
                    .add_modifier(Modifier::BOLD),
            ));
        }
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
        spans.push(sep.clone());
        spans.push(Span::styled(
            format!(" debugging {}{at} · /debug ", d.state),
            Style::default().fg(t.warn).bg(bar_bg),
        ));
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
            spans.push(sep.clone());
            spans.push(Span::styled(
                format!(" MCP {ready}/{} · /mcp ", on.len()),
                Style::default().fg(t.warn).bg(bar_bg),
            ));
        }
    }
    spans.push(sep.clone());
    // Tokens this session (dollar amounts are hidden for now).
    let used = pigeon_core::budget::weighted(&app.usage);
    if used > 0 {
        spans.push(seg(format!(
            " {} tokens ",
            pigeon_core::budget::human(used)
        )));
        spans.push(sep.clone());
    }
    if app.busy {
        let secs = app.turn_started.map(|s| s.elapsed().as_secs()).unwrap_or(0);
        spans.push(Span::styled(
            format!(
                " {} {secs}s · Esc interrupts ",
                SPIN[app.spinner % SPIN.len()]
            ),
            Style::default().fg(t.warn).bg(bar_bg),
        ));
        spans.push(sep.clone());
    }
    if !app.queue.is_empty() {
        spans.push(seg(format!(" {} queued ", app.queue.len())));
        spans.push(sep.clone());
    }
    let right = match &app.toast {
        Some((m, _)) => Span::styled(
            format!(" {m} "),
            Style::default()
                .fg(t.accent)
                .bg(bar_bg)
                .add_modifier(Modifier::BOLD),
        ),
        None => Span::styled(
            " ⇧⇥ mode · ^P model · Alt+1/2/3 focus · ^\\ viewer · F12 events · /help ",
            Style::default().fg(t.dim).bg(bar_bg),
        ),
    };
    let used: usize = spans.iter().map(|s| width(&s.content)).sum();
    let avail = (r.width as usize).saturating_sub(used);
    let right_text = clip(&right.content, avail);
    let pad = avail.saturating_sub(width(&right_text));
    spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bar_bg)));
    spans.push(Span::styled(right_text, right.style));
    f.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(bar_bg)),
        r,
    );
}

fn tool_icon(app: &App, st: ToolState) -> Span<'static> {
    let t = &app.theme;
    match st {
        ToolState::Done => Span::styled("●", Style::default().fg(t.ok)),
        ToolState::Running => {
            Span::styled(SPIN[app.spinner % SPIN.len()], Style::default().fg(t.warn))
        }
        ToolState::Waiting => Span::styled(
            "?",
            Style::default().fg(t.warn).add_modifier(Modifier::BOLD),
        ),
        ToolState::Error => Span::styled("✕", Style::default().fg(t.error)),
        ToolState::Denied => Span::styled("⊘", Style::default().fg(t.error)),
    }
}

/// The question card or permission prompt waiting on tool call `id`, if any.
fn prompt_lines(app: &App, id: &str, w: usize, out: &mut Vec<Line<'static>>) {
    let t = &app.theme;
    if let Some(q) = app.question.as_ref().filter(|q| q.ask.question.id == id) {
        let bar = Span::styled("   ┃ ", Style::default().fg(t.accent2));
        let qq = &q.ask.question;
        out.extend(crate::render::wrap(
            vec![Span::styled(
                qq.question.clone(),
                Style::default().fg(t.fg).add_modifier(Modifier::BOLD),
            )],
            w,
            vec![bar.clone()],
            vec![bar.clone()],
        ));
        let n = qq.options.len();
        for i in 0..=n {
            let on = i == q.sel;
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
            let text = format!("{} {}. {tick}{label}", if on { "❯" } else { " " }, i + 1);
            let st = if on {
                Style::default()
                    .fg(t.accent)
                    .bg(t.selection)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.fg)
            };
            let used = width(&text) + 5;
            let mut spans = vec![bar.clone(), Span::styled(text, st)];
            if !desc.is_empty() {
                spans.push(Span::styled(
                    format!("  {}", clip(&desc, w.saturating_sub(used + 2))),
                    Style::default().fg(t.dim),
                ));
            }
            out.push(Line::from(spans));
        }
        let hint = if q.typing {
            "Type your answer in the prompt below · Enter sends · Esc goes back"
        } else if qq.multi_select {
            "↑↓ move · Space tick · Enter confirm · 1-9 · Esc dismiss"
        } else {
            "↑↓ choose · Enter confirm · 1-9 · Esc dismiss"
        };
        out.push(Line::from(vec![
            bar,
            Span::styled(hint, Style::default().fg(t.dim)),
        ]));
    }
    if let Some(a) = app.ask.as_ref().filter(|a| a.ask.call_id == id) {
        let bar = Span::styled("   ┃ ", Style::default().fg(t.warn));
        let q = match a.ask.kind {
            ToolKind::Write => format!("Apply this change to {}?", a.ask.summary),
            ToolKind::Execute => "Run this command?".to_string(),
            ToolKind::Network => format!("Allow {} {}?", tool_label(&a.ask.tool), a.ask.summary),
            ToolKind::Read => format!("Read {}?", a.ask.summary),
            ToolKind::Observe => "Take a screenshot of your screen?".to_string(),
            ToolKind::Control => format!("Control your mouse/keyboard: {}?", a.ask.summary),
        };
        out.push(Line::from(vec![
            bar.clone(),
            Span::styled(q, Style::default().fg(t.fg).add_modifier(Modifier::BOLD)),
        ]));
        if a.ask.outside_project {
            out.push(Line::from(vec![
                bar.clone(),
                Span::styled(
                    "This is outside the project directory.",
                    Style::default().fg(t.warn),
                ),
            ]));
        }
        for (i, o) in app.ask_options().iter().enumerate() {
            let on = i == a.sel;
            let text = format!("{} {}. {o}", if on { "❯" } else { " " }, i + 1);
            let st = if on {
                Style::default()
                    .fg(t.accent)
                    .bg(t.selection)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.fg)
            };
            out.push(Line::from(vec![bar.clone(), Span::styled(text, st)]));
        }
        let hint = if a.noting {
            "Type your note in the prompt below · Enter sends · Esc denies without a note"
        } else {
            "↑↓ choose · Enter confirm · 1/2/3 · Esc deny · d side-by-side diff"
        };
        out.push(Line::from(vec![
            bar,
            Span::styled(hint, Style::default().fg(t.dim)),
        ]));
    }
}

fn chat_lines(app: &App, w: usize) -> Vec<Line<'static>> {
    let t = &app.theme;
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut prev_tool = false;
    for (idx, item) in app.items.iter().enumerate() {
        let is_tool = matches!(item, Item::Tool(_));
        let consecutive_tools = is_tool && prev_tool;
        if !out.is_empty() && !consecutive_tools {
            out.push(Line::default());
        }
        prev_tool = is_tool;
        match item {
            Item::User(text) => {
                let st = Style::default().fg(t.fg).bg(t.selection);
                for (i, l) in text.lines().enumerate() {
                    let prefix = if i == 0 {
                        Span::styled(
                            "› ",
                            Style::default()
                                .fg(t.accent2)
                                .bg(t.selection)
                                .add_modifier(Modifier::BOLD),
                        )
                    } else {
                        Span::styled("  ", st)
                    };
                    out.extend(wrap(
                        vec![Span::styled(l.to_string(), st)],
                        w,
                        vec![prefix],
                        vec![Span::styled("  ", st)],
                    ));
                }
            }
            Item::Assistant { text, cache } => {
                let mut c = cache.borrow_mut();
                let fresh = c
                    .as_ref()
                    .is_some_and(|(cw, len, _)| *cw == w && *len == text.len());
                if !fresh {
                    *c = Some((w, text.len(), markdown(text, t, w, 2)));
                }
                out.extend(c.as_ref().unwrap().2.iter().cloned());
            }
            Item::Notice(level, text) => {
                let (mark, color) = match level {
                    Level::Info => ("· ", t.dim),
                    Level::Warn => ("! ", t.warn),
                    Level::Error => ("✕ ", t.error),
                };
                for (i, line) in text.lines().enumerate() {
                    // The first line has the mark; indented lines stay indented.
                    let body = line.trim_start();
                    let pad = " ".repeat(line.len() - body.len());
                    let first = if i == 0 {
                        vec![Span::styled(
                            format!("  {mark}"),
                            Style::default().fg(color),
                        )]
                    } else {
                        vec![Span::raw(format!("    {pad}"))]
                    };
                    out.extend(wrap(
                        vec![Span::styled(body.to_string(), Style::default().fg(color))],
                        w,
                        first,
                        vec![Span::raw(format!("    {pad}"))],
                    ));
                }
            }
            Item::Tool(tool) => {
                let selected = app.selected_tool == Some(idx);
                let meta = match (tool.state, &tool.meta) {
                    (ToolState::Running, _) => {
                        format!("running {:.1} s", tool.started.elapsed().as_secs_f32())
                    }
                    (ToolState::Waiting, _) => "waiting for you".into(),
                    (_, Some(m)) => match tool.ms {
                        Some(ms) if ms >= 1000 => format!("{m} · {:.1} s", ms as f64 / 1000.0),
                        Some(ms) if ms > 0 => format!("{m} · {ms} ms"),
                        _ => m.clone(),
                    },
                    (_, None) => String::new(),
                };
                let meta_style = match tool.state {
                    ToolState::Error | ToolState::Denied => Style::default().fg(t.error),
                    ToolState::Waiting | ToolState::Running => Style::default().fg(t.warn),
                    _ => Style::default().fg(t.dim),
                };
                let name = format!("{} ", tool_label(&tool.name));
                let fixed = 3 + width(&name) + width(&meta) + 2;
                let summary = clip(&tool.summary, w.saturating_sub(fixed));
                let used = 3 + width(&name) + width(&summary);
                let pad = w.saturating_sub(used + width(&meta));
                let bg = if selected { t.selection } else { t.panel };
                let line = Line::from(vec![
                    Span::raw(" "),
                    tool_icon(app, tool.state),
                    Span::raw(" "),
                    Span::styled(name, Style::default().fg(t.fg).add_modifier(Modifier::BOLD)),
                    Span::styled(summary, Style::default().fg(t.fg)),
                    Span::raw(" ".repeat(pad)),
                    Span::styled(meta, meta_style),
                ])
                .style(Style::default().bg(bg));
                out.push(line);
                if tool.state == ToolState::Running
                    && tool.name == "shell"
                    && !tool.output.trim().is_empty()
                {
                    let lines: Vec<&str> = tool
                        .output
                        .lines()
                        .filter(|l| !l.trim().is_empty())
                        .collect();
                    for l in lines.iter().rev().take(3).rev() {
                        out.push(Line::from(vec![
                            Span::styled("   │ ", Style::default().fg(t.border)),
                            Span::styled(clip(l, w.saturating_sub(6)), Style::default().fg(t.dim)),
                        ]));
                    }
                }
                if matches!(tool.state, ToolState::Error | ToolState::Denied)
                    && let Some(l) = tool
                        .output
                        .lines()
                        .find(|l| !l.trim().is_empty() && !l.starts_with('['))
                {
                    out.push(Line::from(vec![
                        Span::styled("   └ ", Style::default().fg(t.border)),
                        Span::styled(clip(l, w.saturating_sub(6)), Style::default().fg(t.error)),
                    ]));
                }
                prompt_lines(app, &tool.id, w, &mut out);
                // A sub-agent's steps, under its task step.
                let n = tool.children.len();
                if n > 6 {
                    out.push(Line::from(vec![
                        Span::styled("   │ ", Style::default().fg(t.border)),
                        Span::styled(
                            format!("… {} earlier steps", n - 6),
                            Style::default().fg(t.dim),
                        ),
                    ]));
                }
                for c in tool.children.iter().skip(n.saturating_sub(6)) {
                    let meta = match (c.state, &c.meta) {
                        (ToolState::Running, _) => "running".to_string(),
                        (ToolState::Waiting, _) => "waiting for you".to_string(),
                        (_, Some(m)) => m.clone(),
                        _ => String::new(),
                    };
                    let name = format!("{} ", tool_label(&c.name));
                    let fixed = 5 + width(&name) + width(&meta) + 2;
                    out.push(Line::from(vec![
                        Span::styled("   │ ", Style::default().fg(t.border)),
                        tool_icon(app, c.state),
                        Span::raw(" "),
                        Span::styled(name, Style::default().fg(t.fg)),
                        Span::styled(
                            clip(&c.summary, w.saturating_sub(fixed)),
                            Style::default().fg(t.dim),
                        ),
                        Span::styled(format!("  {meta}"), Style::default().fg(t.dim)),
                    ]));
                    prompt_lines(app, &c.id, w, &mut out);
                }
            }
        }
    }
    // A question that belongs to no step on screen: show it at the end.
    if let Some(q) = &app.question {
        let id = q.ask.question.id.clone();
        let shown = app.items.iter().any(
            |i| matches!(i, Item::Tool(t) if t.id == id || t.children.iter().any(|c| c.id == id)),
        );
        if !shown {
            out.push(Line::default());
            prompt_lines(app, &id, w, &mut out);
        }
    }
    if let Some(s) = &app.step {
        out.push(Line::default());
        let bar = Span::styled("   ┃ ", Style::default().fg(t.accent2));
        out.push(Line::from(vec![
            bar.clone(),
            Span::styled(
                format!("Step mode: next is {}", s.what),
                Style::default().fg(t.fg).add_modifier(Modifier::BOLD),
            ),
        ]));
        out.push(Line::from(vec![
            bar,
            Span::styled(
                "c / Enter continue · s skip · a / Esc abort",
                Style::default().fg(t.dim),
            ),
        ]));
    }
    if app.busy
        && !app.streaming
        && app.ask.is_none()
        && app.step.is_none()
        && app.question.is_none()
    {
        let running_tool =
            matches!(app.items.last(), Some(Item::Tool(tl)) if tl.state == ToolState::Running);
        if !running_tool {
            out.push(Line::default());
            out.push(Line::from(Span::styled(
                format!("  {} thinking…", SPIN[app.spinner % SPIN.len()]),
                Style::default().fg(t.dim),
            )));
        }
    }
    if app.items.is_empty() && !app.busy {
        out.push(Line::default());
        out.push(Line::from(Span::styled(
            "  What should we work on?",
            Style::default().fg(t.fg).add_modifier(Modifier::BOLD),
        )));
        out.extend(wrap(vec![Span::styled("Type a task below. @ attaches files, / shows commands, Ctrl+P picks a model, /help lists keys.", Style::default().fg(t.dim))], w, vec![Span::raw("  ")], vec![Span::raw("  ")]));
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
    let focused = app.focus == Focus::Chat;
    let block = pane(app, "Chat", focused);
    let inner = block.inner(r);
    f.render_widget(block, r);
    let inner = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    };
    let lines = chat_lines(app, inner.width.saturating_sub(1) as usize);
    let h = inner.height as usize;
    let max_scroll = lines.len().saturating_sub(h);
    app.chat_scroll = app.chat_scroll.min(max_scroll);
    let start = lines.len().saturating_sub(h + app.chat_scroll);
    let visible: Vec<Line> = lines[start..(start + h).min(lines.len())].to_vec();
    f.render_widget(Paragraph::new(visible), inner);
    app.chat_text_rect = inner;
    app.chat_cells = cells(f, inner);
    if max_scroll > 0 {
        let mut st = ScrollbarState::new(max_scroll).position(max_scroll - app.chat_scroll);
        f.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .thumb_style(Style::default().fg(app.theme.dim))
                .track_style(Style::default().fg(app.theme.border)),
            Rect {
                x: r.x + r.width - 1,
                y: r.y + 1,
                width: 1,
                height: r.height.saturating_sub(2),
            },
            &mut st,
        );
    }
}

fn editor(f: &mut Frame, app: &mut App, r: Rect) {
    let t = app.theme.clone();
    let typing = app.question.as_ref().is_some_and(|q| q.typing);
    let noting = app.ask.as_ref().is_some_and(|a| a.noting) || typing;
    let focused = app.focus == Focus::Editor || noting;
    let with_images;
    let title = if typing {
        "Your answer"
    } else if noting {
        "Tell Pigeon what to do instead"
    } else if !app.attachments.is_empty() {
        let list: Vec<String> = app
            .attachments
            .iter()
            .enumerate()
            .map(|(i, im)| format!("[Image #{} {}×{}]", i + 1, im.width, im.height))
            .collect();
        with_images = format!("Prompt · {} · Backspace removes", list.join(" "));
        with_images.as_str()
    } else {
        "Prompt"
    };
    let hints = if app.read_only {
        " read-only ".to_string()
    } else {
        " Enter send · Alt+Enter new line · @ files · Ctrl+V image · / commands · ↑ history "
            .to_string()
    };
    let block = pane(app, title, focused)
        .title_bottom(Line::from(Span::styled(hints, Style::default().fg(t.dim))).right_aligned());
    let inner = block.inner(r);
    f.render_widget(block, r);
    app.editor
        .ta
        .set_cursor_style(if focused && !app.read_only {
            Style::default().bg(t.fg).fg(t.bg)
        } else {
            Style::default()
        });
    let inner = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(1),
        ..inner
    };
    f.render_widget(&app.editor.ta, inner);
}

fn popup(f: &mut Frame, app: &App, editor: Rect) {
    let Some(p) = &app.popup else { return };
    let t = &app.theme;
    let h = (p.items.len() as u16 + 2).min(editor.y.saturating_sub(1));
    if h < 3 {
        return;
    }
    let w = editor.width.saturating_sub(4).min(76);
    let r = Rect {
        x: editor.x + 2,
        y: editor.y - h,
        width: w,
        height: h,
    };
    f.render_widget(Clear, r);
    let title = if p.kind == PopupKind::Files {
        " files · Tab accept "
    } else {
        " commands · Tab accept "
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(t.accent))
        .style(Style::default().bg(t.panel).fg(t.fg))
        .title(Span::styled(title, Style::default().fg(t.dim)));
    let inner = block.inner(r);
    f.render_widget(block, r);
    let lines: Vec<Line> = p
        .items
        .iter()
        .enumerate()
        .map(|(i, (a, b))| {
            let on = i == p.sel;
            let st = if on {
                Style::default()
                    .fg(t.accent)
                    .bg(t.selection)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.fg)
            };
            let left = format!("{} {a}", if on { "❯" } else { " " });
            let colw: usize = if p.kind == PopupKind::Slash { 12 } else { 0 };
            let pad = colw.saturating_sub(width(&left)).max(2);
            Line::from(vec![
                Span::styled(left, st),
                Span::raw(" ".repeat(pad)),
                Span::styled(b.clone(), Style::default().fg(t.dim)),
            ])
            .style(if on {
                Style::default().bg(t.selection)
            } else {
                Style::default()
            })
        })
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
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
    let block = pane(app, "Viewer", focused);
    let inner = block.inner(r);
    f.render_widget(block, r);
    let inner = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    };
    if inner.height < 4 {
        return;
    }
    let w = inner.width as usize;
    // Tabs
    let mut tabs = Vec::new();
    for (i, tab) in TABS.iter().enumerate() {
        let on = *tab == app.viewer.tab;
        let st = if on {
            Style::default()
                .fg(t.fg)
                .bg(t.selection)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.dim)
        };
        tabs.push(Span::styled(format!(" {} ", tab.label()), st));
        if i + 1 < TABS.len() {
            tabs.push(Span::raw(" "));
        }
    }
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
                            use pigeon_core::TodoStatus;
                            let (mark, style) = match td.status {
                                TodoStatus::Done => (
                                    "✓ ",
                                    Style::default()
                                        .fg(t.dim)
                                        .add_modifier(Modifier::CROSSED_OUT),
                                ),
                                TodoStatus::InProgress => (
                                    "▸ ",
                                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                                ),
                                TodoStatus::Pending => ("○ ", Style::default().fg(t.fg)),
                            };
                            let mark_style = match td.status {
                                TodoStatus::Done => Style::default().fg(t.ok),
                                _ => style,
                            };
                            Line::from(vec![
                                Span::raw("  ".repeat(depth)),
                                Span::styled(mark, mark_style),
                                Span::styled(td.content.clone(), style),
                            ])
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

fn centered(r: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(r.width.saturating_sub(4));
    let h = h.min(r.height.saturating_sub(2));
    Rect {
        x: r.x + (r.width - w) / 2,
        y: r.y + (r.height - h) / 2,
        width: w,
        height: h,
    }
}

fn overlay(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let Some(ov) = &app.overlay else { return };
    let sel_st = Style::default()
        .fg(t.accent)
        .bg(t.selection)
        .add_modifier(Modifier::BOLD);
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
                    "cycle permission mode (Ask first → Accept edits → Plan only)",
                ),
                ("Ctrl+P", "model picker"),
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
                ("Ctrl+\\", "show or hide the viewer"),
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
                "Commands: /model /mode /theme /resume /clear /context /cost /debug /help /exit",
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
    let width = 96u16;
    let max_h = area.height.saturating_sub(2);
    let content_h = max_h.saturating_sub(4) as usize;
    // Keep the selected row visible.
    if let Some(s) = sel_line
        && lines.len() > content_h
        && s >= content_h
    {
        let cut = s + 1 - content_h;
        lines.drain(..cut.min(lines.len()));
    }
    let h = (lines.len() as u16 + 4).min(max_h);
    let r = centered(area, width, h);
    f.render_widget(Clear, r);
    let block = Block::bordered()
        .border_type(if app.plain_borders {
            BorderType::Plain
        } else {
            BorderType::Rounded
        })
        .border_style(
            Style::default().fg(if matches!(ov, Overlay::BypassConfirm { .. }) {
                t.error
            } else {
                t.accent
            }),
        )
        .style(Style::default().bg(t.panel).fg(t.fg))
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(t.fg).add_modifier(Modifier::BOLD),
        ))
        .title_bottom(Line::from(Span::styled(format!(" {footer} "), dim)).right_aligned());
    let inner = block.inner(r);
    f.render_widget(block, r);
    let inner = Rect {
        x: inner.x + 1,
        y: inner.y + 1,
        width: inner.width.saturating_sub(2),
        height: inner.height.saturating_sub(1),
    };
    f.render_widget(Paragraph::new(lines), inner);
}
