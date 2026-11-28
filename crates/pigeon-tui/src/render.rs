//! Text rendering helpers: word wrapping, Markdown and syntax highlighting.

use std::sync::OnceLock;

use pulldown_cmark::{CodeBlockKind, Event as Md, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::theme::Theme;

fn syntaxes() -> &'static SyntaxSet {
    static S: OnceLock<SyntaxSet> = OnceLock::new();
    S.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn themes() -> &'static ThemeSet {
    static T: OnceLock<ThemeSet> = OnceLock::new();
    T.get_or_init(ThemeSet::load_defaults)
}

/// Warm the syntax caches in the background so the first code block is fast.
pub fn preload() {
    std::thread::spawn(|| {
        let _ = syntaxes();
        let _ = themes();
    });
}

/// Highlight `code`; `hint` is a language name or a file name/extension.
pub fn highlight(code: &str, hint: &str, theme: &Theme) -> Vec<Vec<Span<'static>>> {
    let ss = syntaxes();
    let ext = hint.rsplit('.').next().unwrap_or(hint);
    let syntax = ss
        .find_syntax_by_token(hint)
        .or_else(|| ss.find_syntax_by_extension(ext))
        .or_else(|| ss.find_syntax_by_token(ext))
        .unwrap_or_else(|| ss.find_syntax_plain_text());
    let ts = themes();
    let Some(st) = ts
        .themes
        .get(&theme.syntax)
        .or_else(|| ts.themes.values().next())
    else {
        return code
            .lines()
            .map(|l| vec![Span::raw(l.to_string())])
            .collect();
    };
    let mut h = HighlightLines::new(syntax, st);
    let mut out = Vec::new();
    for line in code.split_inclusive('\n') {
        let spans = match h.highlight_line(line, ss) {
            Ok(regions) => regions
                .into_iter()
                .map(|(s, t)| {
                    let fg = Color::Rgb(s.foreground.r, s.foreground.g, s.foreground.b);
                    let mut style = Style::default().fg(fg);
                    if s.font_style
                        .contains(syntect::highlighting::FontStyle::BOLD)
                    {
                        style = style.add_modifier(Modifier::BOLD);
                    }
                    if s.font_style
                        .contains(syntect::highlighting::FontStyle::ITALIC)
                    {
                        style = style.add_modifier(Modifier::ITALIC);
                    }
                    Span::styled(
                        t.trim_end_matches(['\n', '\r']).replace('\t', "    "),
                        style,
                    )
                })
                .collect(),
            Err(_) => vec![Span::raw(line.trim_end_matches(['\n', '\r']).to_string())],
        };
        out.push(spans);
    }
    out
}

pub fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// Cut a string to at most `w` columns, adding `…` when cut.
pub fn clip(s: &str, w: usize) -> String {
    if width(s) <= w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw + 1 > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    out.push('…');
    out
}

/// Word-wrap styled spans to `width` columns. `prefix` starts the first line,
/// `cont` starts every following line.
pub fn wrap(
    spans: Vec<Span<'static>>,
    width: usize,
    prefix: Vec<Span<'static>>,
    cont: Vec<Span<'static>>,
) -> Vec<Line<'static>> {
    let width = width.max(4);
    let pw = |p: &[Span]| {
        p.iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum::<usize>()
    };
    let mut lines = Vec::new();
    let mut cur: Vec<Span<'static>> = prefix.clone();
    let mut cur_w = pw(&prefix);
    let start_w = |first: bool| if first { pw(&prefix) } else { pw(&cont) };
    let mut first = true;

    // Tokens: runs of spaces or non-spaces, each with its style.
    let mut tokens: Vec<(String, Style)> = Vec::new();
    for s in spans {
        let mut buf = String::new();
        let mut in_space = None;
        for c in s.content.chars() {
            let sp = c == ' ';
            if in_space.is_some_and(|x| x != sp) {
                tokens.push((std::mem::take(&mut buf), s.style));
            }
            in_space = Some(sp);
            buf.push(c);
        }
        if !buf.is_empty() {
            tokens.push((buf, s.style));
        }
    }

    for (tok, style) in tokens {
        let tw = UnicodeWidthStr::width(tok.as_str());
        let is_space = tok.starts_with(' ');
        if cur_w + tw <= width {
            cur.push(Span::styled(tok, style));
            cur_w += tw;
            continue;
        }
        if is_space {
            // Break at the space; drop it.
            lines.push(Line::from(std::mem::take(&mut cur)));
            first = false;
            cur = cont.clone();
            cur_w = start_w(first);
            continue;
        }
        if cur_w > start_w(first) && tw <= width - start_w(false) {
            lines.push(Line::from(std::mem::take(&mut cur)));
            first = false;
            cur = cont.clone();
            cur_w = start_w(first);
            cur.push(Span::styled(tok, style));
            cur_w += tw;
            continue;
        }
        // A word longer than the line: split by characters.
        let mut piece = String::new();
        for c in tok.chars() {
            let cw = c.width().unwrap_or(0);
            if cur_w + cw > width {
                if !piece.is_empty() {
                    cur.push(Span::styled(std::mem::take(&mut piece), style));
                }
                lines.push(Line::from(std::mem::take(&mut cur)));
                first = false;
                cur = cont.clone();
                cur_w = start_w(first);
            }
            piece.push(c);
            cur_w += cw;
        }
        if !piece.is_empty() {
            cur.push(Span::styled(piece, style));
        }
    }
    lines.push(Line::from(cur));
    lines
}

/// Render Markdown to wrapped lines.
pub fn markdown(text: &str, theme: &Theme, width: usize, indent: usize) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    let pad = " ".repeat(indent);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut styles: Vec<Style> = vec![Style::default().fg(theme.fg)];
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut item_prefix: Option<String> = None;
    let mut quote = 0usize;
    let mut code: Option<(String, String)> = None;
    let mut link: Option<String> = None;
    let mut table_row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut in_table = false;

    let cur = |styles: &Vec<Style>| *styles.last().unwrap();

    let flush = |out: &mut Vec<Line<'static>>,
                 spans: &mut Vec<Span<'static>>,
                 item_prefix: &mut Option<String>,
                 list_depth: usize,
                 quote: usize| {
        if spans.is_empty() && item_prefix.is_none() {
            return;
        }
        let base = format!("{pad}{}", "  ".repeat(list_depth.saturating_sub(1)));
        let q = if quote > 0 {
            "▎ ".repeat(quote)
        } else {
            String::new()
        };
        let (first, rest) = match item_prefix.take() {
            Some(p) => {
                let blank = " ".repeat(UnicodeWidthStr::width(p.as_str()));
                (format!("{base}{q}{p}"), format!("{base}{q}{blank}"))
            }
            None => (format!("{base}{q}"), format!("{base}{q}")),
        };
        let qs = Style::default().fg(theme.dim);
        let lines = wrap(
            std::mem::take(spans),
            width,
            vec![Span::styled(first, qs)],
            vec![Span::styled(rest, qs)],
        );
        out.extend(lines);
    };

    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for ev in Parser::new_ext(text, opts) {
        if let Some((_, buf)) = &mut code {
            match ev {
                Md::Text(t) => {
                    buf.push_str(&t);
                    continue;
                }
                Md::End(TagEnd::CodeBlock) => {}
                _ => continue,
            }
        }
        match ev {
            Md::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    flush(
                        &mut out,
                        &mut spans,
                        &mut item_prefix,
                        list_stack.len(),
                        quote,
                    );
                    if !out.is_empty() {
                        out.push(Line::default());
                    }
                    let st = Style::default()
                        .fg(if level == HeadingLevel::H1 {
                            theme.accent
                        } else {
                            theme.fg
                        })
                        .add_modifier(Modifier::BOLD);
                    styles.push(st);
                }
                Tag::Paragraph => {}
                Tag::Emphasis => styles.push(cur(&styles).add_modifier(Modifier::ITALIC)),
                Tag::Strong => styles.push(cur(&styles).add_modifier(Modifier::BOLD)),
                Tag::Strikethrough => styles.push(cur(&styles).add_modifier(Modifier::CROSSED_OUT)),
                Tag::BlockQuote(_) => {
                    flush(
                        &mut out,
                        &mut spans,
                        &mut item_prefix,
                        list_stack.len(),
                        quote,
                    );
                    quote += 1;
                    styles.push(
                        Style::default()
                            .fg(theme.dim)
                            .add_modifier(Modifier::ITALIC),
                    );
                }
                Tag::CodeBlock(kind) => {
                    flush(
                        &mut out,
                        &mut spans,
                        &mut item_prefix,
                        list_stack.len(),
                        quote,
                    );
                    let lang = match kind {
                        CodeBlockKind::Fenced(l) => {
                            l.split(',').next().unwrap_or("").trim().to_string()
                        }
                        CodeBlockKind::Indented => String::new(),
                    };
                    code = Some((lang, String::new()));
                }
                Tag::List(start) => {
                    flush(
                        &mut out,
                        &mut spans,
                        &mut item_prefix,
                        list_stack.len(),
                        quote,
                    );
                    list_stack.push(start);
                }
                Tag::Item => {
                    flush(
                        &mut out,
                        &mut spans,
                        &mut item_prefix,
                        list_stack.len(),
                        quote,
                    );
                    let p = match list_stack.last_mut() {
                        Some(Some(n)) => {
                            let s = format!("{n}. ");
                            *n += 1;
                            s
                        }
                        _ => "• ".to_string(),
                    };
                    item_prefix = Some(p);
                }
                Tag::Link { dest_url, .. } => {
                    link = Some(dest_url.to_string());
                    styles.push(
                        cur(&styles)
                            .fg(theme.accent)
                            .add_modifier(Modifier::UNDERLINED),
                    );
                }
                Tag::Table(_) => {
                    flush(
                        &mut out,
                        &mut spans,
                        &mut item_prefix,
                        list_stack.len(),
                        quote,
                    );
                    in_table = true;
                }
                Tag::TableHead | Tag::TableRow => table_row.clear(),
                Tag::TableCell => cell.clear(),
                _ => {}
            },
            Md::End(tag) => match tag {
                TagEnd::Heading(_) => {
                    styles.pop();
                    flush(
                        &mut out,
                        &mut spans,
                        &mut item_prefix,
                        list_stack.len(),
                        quote,
                    );
                }
                TagEnd::Paragraph => {
                    flush(
                        &mut out,
                        &mut spans,
                        &mut item_prefix,
                        list_stack.len(),
                        quote,
                    );
                    if list_stack.is_empty() && quote == 0 {
                        out.push(Line::default());
                    }
                }
                TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                    styles.pop();
                }
                TagEnd::BlockQuote(_) => {
                    flush(
                        &mut out,
                        &mut spans,
                        &mut item_prefix,
                        list_stack.len(),
                        quote,
                    );
                    quote = quote.saturating_sub(1);
                    styles.pop();
                }
                TagEnd::CodeBlock => {
                    if let Some((lang, buf)) = code.take() {
                        let bar = Style::default().fg(theme.border);
                        if !lang.is_empty() {
                            out.push(Line::from(vec![
                                Span::raw(pad.clone()),
                                Span::styled(format!("╭ {lang}"), bar),
                            ]));
                        }
                        for l in highlight(
                            buf.trim_end_matches('\n'),
                            if lang.is_empty() { "txt" } else { &lang },
                            theme,
                        ) {
                            let mut line = vec![Span::raw(pad.clone()), Span::styled("│ ", bar)];
                            line.extend(l);
                            out.extend(wrap(
                                line,
                                width,
                                vec![],
                                vec![Span::raw(pad.clone()), Span::styled("│ ", bar)],
                            ));
                        }
                        out.push(Line::default());
                    }
                }
                TagEnd::List(_) => {
                    flush(
                        &mut out,
                        &mut spans,
                        &mut item_prefix,
                        list_stack.len(),
                        quote,
                    );
                    list_stack.pop();
                    if list_stack.is_empty() {
                        out.push(Line::default());
                    }
                }
                TagEnd::Item => flush(
                    &mut out,
                    &mut spans,
                    &mut item_prefix,
                    list_stack.len(),
                    quote,
                ),
                TagEnd::Link => {
                    styles.pop();
                    if let Some(u) = link.take() {
                        let shown: String =
                            spans.iter().map(|s| s.content.as_ref()).collect::<String>();
                        if !shown.ends_with(u.as_str()) && !u.starts_with('#') {
                            spans.push(Span::styled(
                                format!(" ({u})"),
                                Style::default().fg(theme.dim),
                            ));
                        }
                    }
                }
                TagEnd::TableCell => table_row.push(std::mem::take(&mut cell)),
                TagEnd::TableHead | TagEnd::TableRow => {
                    let head = matches!(tag, TagEnd::TableHead);
                    let st = if head {
                        Style::default().fg(theme.fg).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.fg)
                    };
                    let mut line = vec![Span::raw(pad.clone())];
                    for (i, c) in table_row.iter().enumerate() {
                        if i > 0 {
                            line.push(Span::styled(" │ ", Style::default().fg(theme.border)));
                        }
                        line.push(Span::styled(c.clone(), st));
                    }
                    out.extend(wrap(
                        line,
                        width,
                        vec![],
                        vec![Span::raw(format!("{pad}  "))],
                    ));
                    if head {
                        out.push(Line::from(Span::styled(
                            format!("{pad}{}", "─".repeat(width.saturating_sub(indent).min(60))),
                            Style::default().fg(theme.border),
                        )));
                    }
                }
                TagEnd::Table => {
                    in_table = false;
                    out.push(Line::default());
                }
                _ => {}
            },
            Md::Text(t) => {
                if in_table {
                    cell.push_str(&t);
                } else {
                    spans.push(Span::styled(t.to_string(), cur(&styles)));
                }
            }
            Md::Code(t) => {
                if in_table {
                    cell.push_str(&t);
                } else {
                    spans.push(Span::styled(
                        t.to_string(),
                        Style::default().fg(theme.accent2),
                    ));
                }
            }
            // Keep the model's line breaks: chat output is not reflowed prose.
            Md::SoftBreak | Md::HardBreak => {
                flush(
                    &mut out,
                    &mut spans,
                    &mut item_prefix,
                    list_stack.len(),
                    quote,
                );
                if !list_stack.is_empty() {
                    // Continuation lines of a list item line up under its text.
                    item_prefix = Some("  ".into());
                }
            }
            Md::Rule => {
                flush(
                    &mut out,
                    &mut spans,
                    &mut item_prefix,
                    list_stack.len(),
                    quote,
                );
                out.push(Line::from(Span::styled(
                    format!("{pad}{}", "─".repeat(width.saturating_sub(indent).min(60))),
                    Style::default().fg(theme.border),
                )));
            }
            Md::TaskListMarker(done) => {
                item_prefix = Some(if done { "☑ ".into() } else { "☐ ".into() });
            }
            Md::Html(t) | Md::InlineHtml(t) => {
                spans.push(Span::styled(t.to_string(), Style::default().fg(theme.dim)))
            }
            _ => {}
        }
    }
    flush(
        &mut out,
        &mut spans,
        &mut item_prefix,
        list_stack.len(),
        quote,
    );
    while out
        .last()
        .is_some_and(|l| l.spans.iter().all(|s| s.content.trim().is_empty()))
    {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn wraps_words_and_long_tokens() {
        let l = wrap(vec![Span::raw("hello brave new world")], 11, vec![], vec![]);
        assert_eq!(text(&l), vec!["hello brave", "new world"]);
        let l = wrap(
            vec![Span::raw("abcdefghijklmnop")],
            6,
            vec![Span::raw("> ")],
            vec![Span::raw("  ")],
        );
        assert!(text(&l).iter().all(|s| width(s) <= 6));
    }

    #[test]
    fn single_newlines_are_kept() {
        let t = crate::theme::builtins().remove(0);
        let s = text(&markdown("1\n2\n3", &t, 40, 0));
        assert_eq!(s, vec!["1", "2", "3"]);
    }

    #[test]
    fn markdown_lists_and_code() {
        let t = crate::theme::builtins().remove(0);
        let l = markdown(
            "# Title\n\n- one\n- two\n\n```rust\nfn x() {}\n```\n",
            &t,
            40,
            0,
        );
        let s = text(&l);
        assert!(s.contains(&"Title".to_string()));
        assert!(s.iter().any(|x| x.contains("• one")));
        assert!(s.iter().any(|x| x.contains("fn x() {}")));
    }
}
