//! The prompt editor: a multi-line text area with standard keys, history,
//! collapsed long pastes and token helpers for `@file` and `/command`.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui_textarea::{CursorMove, Input, Key, TextArea, WrapMode};

use crate::theme::Theme;

const PASTE_COLLAPSE_LINES: usize = 10;
const MAX_HISTORY: usize = 500;

pub struct Editor {
    pub ta: TextArea<'static>,
    history: Vec<String>,
    hist_pos: Option<usize>,
    stash: Option<String>,
    history_file: Option<PathBuf>,
    draft_file: Option<PathBuf>,
    pastes: Vec<String>,
}

pub enum EditorAction {
    None,
    /// Cursor at the edge; the caller may use the key (e.g. scrolling).
    Unhandled,
}

fn chip(i: usize, lines: usize) -> String {
    format!("[pasted {lines} lines #{}]", i + 1)
}

impl Editor {
    pub fn new(history_file: Option<PathBuf>, draft_file: Option<PathBuf>, theme: &Theme) -> Self {
        let history = history_file
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| {
                t.lines()
                    .filter_map(|l| serde_json::from_str::<String>(l).ok())
                    .collect()
            })
            .unwrap_or_default();
        let draft = draft_file
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        let mut e = Self {
            ta: TextArea::default(),
            history,
            hist_pos: None,
            stash: None,
            history_file,
            draft_file,
            pastes: Vec::new(),
        };
        e.set_text(&draft);
        e.restyle(theme);
        e
    }

    pub fn restyle(&mut self, t: &Theme) {
        self.ta.set_wrap_mode(WrapMode::WordOrGlyph);
        self.ta.set_style(Style::default().fg(t.fg).bg(t.panel));
        self.ta.set_cursor_line_style(Style::default());
        self.ta.set_line_number_style(Style::default().fg(t.dim));
        self.ta.set_cursor_style(Style::default().bg(t.fg).fg(t.bg));
        self.ta.set_selection_style(
            Style::default()
                .bg(t.selection)
                .add_modifier(Modifier::BOLD),
        );
        self.ta.set_placeholder_style(Style::default().fg(t.dim));
        self.ta
            .set_placeholder_text("Ask Pigeon… (@ files, / commands)");
    }

    pub fn set_placeholder(&mut self, s: &str) {
        self.ta.set_placeholder_text(s);
    }

    pub fn text(&self) -> String {
        self.ta.lines().join("\n")
    }

    pub fn line_count(&self) -> usize {
        self.ta.lines().len()
    }

    pub fn set_text(&mut self, s: &str) {
        let lines: Vec<String> = if s.is_empty() {
            vec![String::new()]
        } else {
            s.split('\n').map(String::from).collect()
        };
        let mut ta = TextArea::new(lines);
        ta.set_style(self.ta.style());
        if let Some(st) = self.ta.line_number_style() {
            ta.set_line_number_style(st);
        }
        ta.set_cursor_style(self.ta.cursor_style());
        ta.set_selection_style(self.ta.selection_style());
        ta.set_cursor_line_style(Style::default());
        ta.set_wrap_mode(WrapMode::WordOrGlyph);
        ta.set_placeholder_text(self.ta.placeholder_text().to_string());
        if let Some(ps) = self.ta.placeholder_style() {
            ta.set_placeholder_style(ps);
        }
        ta.move_cursor(CursorMove::Bottom);
        ta.move_cursor(CursorMove::End);
        self.ta = ta;
    }

    /// Clear the editor and return its text with pasted blocks expanded.
    pub fn take(&mut self) -> String {
        let raw = self.text();
        let full = self.expand(&raw);
        if !raw.trim().is_empty() {
            self.push_history(raw);
        }
        self.pastes.clear();
        self.set_text("");
        self.hist_pos = None;
        self.stash = None;
        full
    }

    fn expand(&self, s: &str) -> String {
        let mut out = s.to_string();
        for (i, p) in self.pastes.iter().enumerate() {
            out = out.replace(&chip(i, p.lines().count()), p);
        }
        out
    }

    /// Replace collapsed paste chips with their full text (Ctrl+E).
    pub fn expand_pastes(&mut self) {
        let t = self.expand(&self.text());
        self.pastes.clear();
        self.set_text(&t);
    }

    pub fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let n = text.lines().count();
        if n > PASTE_COLLAPSE_LINES {
            let i = self.pastes.len();
            self.pastes.push(text);
            self.ta.insert_str(chip(i, n));
        } else {
            self.ta.insert_str(text);
        }
    }

    fn push_history(&mut self, s: String) {
        if self.history.last() == Some(&s) {
            return;
        }
        self.history.push(s.clone());
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
        if let Some(p) = &self.history_file {
            if let Some(d) = p.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let body: String = self
                .history
                .iter()
                .map(|h| serde_json::to_string(h).unwrap_or_default() + "\n")
                .collect();
            let _ = std::fs::write(p, body);
        }
    }

    pub fn save_draft(&self) {
        if let Some(p) = &self.draft_file {
            let t = self.text();
            if t.trim().is_empty() {
                let _ = std::fs::remove_file(p);
            } else {
                if let Some(d) = p.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                let _ = std::fs::write(p, self.expand(&t));
            }
        }
    }

    fn history_prev(&mut self) -> bool {
        if self.history.is_empty() {
            return false;
        }
        let pos = match self.hist_pos {
            None => {
                self.stash = Some(self.text());
                self.history.len() - 1
            }
            Some(0) => return true,
            Some(p) => p - 1,
        };
        self.hist_pos = Some(pos);
        let t = self.history[pos].clone();
        self.set_text(&t);
        true
    }

    fn history_next(&mut self) -> bool {
        match self.hist_pos {
            None => false,
            Some(p) if p + 1 < self.history.len() => {
                self.hist_pos = Some(p + 1);
                let t = self.history[p + 1].clone();
                self.set_text(&t);
                true
            }
            Some(_) => {
                self.hist_pos = None;
                let t = self.stash.take().unwrap_or_default();
                self.set_text(&t);
                true
            }
        }
    }

    pub fn insert_newline(&mut self) {
        self.ta.insert_newline();
    }

    pub fn copy_selection(&mut self) -> bool {
        if self.ta.is_selecting() {
            self.ta.copy();
            true
        } else {
            false
        }
    }

    /// The `@token` or leading `/command` around the cursor: (start column, text).
    pub fn token_at_cursor(&self) -> Option<(usize, String)> {
        let (row, col) = (self.ta.cursor().0, self.ta.cursor().1);
        let line: Vec<char> = self.ta.lines().get(row)?.chars().collect();
        let col = col.min(line.len());
        let mut start = col;
        while start > 0 && !line[start - 1].is_whitespace() {
            start -= 1;
        }
        let tok: String = line[start..col].iter().collect();
        if tok.starts_with('@')
            || (tok.starts_with('/') && row == 0 && start == 0 && self.line_count() == 1)
        {
            Some((start, tok))
        } else {
            None
        }
    }

    /// Replace the token returned by `token_at_cursor` with `with`.
    pub fn replace_token(&mut self, with: &str) {
        if let Some((start, tok)) = self.token_at_cursor() {
            let _ = start;
            self.ta.delete_str(0); // no-op; keeps undo grouping simple
            for _ in 0..tok.chars().count() {
                self.ta.delete_char();
            }
            self.ta.insert_str(with);
        }
    }

    pub fn handle_key(&mut self, k: KeyEvent) -> EditorAction {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let mv = |e: &mut Self, m: CursorMove| {
            if shift {
                if !e.ta.is_selecting() {
                    e.ta.start_selection();
                }
            } else if e.ta.is_selecting() {
                e.ta.cancel_selection();
            }
            e.ta.move_cursor(m);
        };
        match k.code {
            KeyCode::Char('z') if ctrl && shift => {
                self.ta.redo();
            }
            KeyCode::Char('Z') if ctrl => {
                self.ta.redo();
            }
            KeyCode::Char('z') if ctrl => {
                self.ta.undo();
            }
            KeyCode::Char('y') if ctrl => {
                self.ta.redo();
            }
            KeyCode::Char('a') if ctrl => self.ta.select_all(),
            KeyCode::Char('x') if ctrl => {
                self.ta.cut();
            }
            KeyCode::Char('v') if ctrl => {
                self.ta.paste();
            }
            KeyCode::Char('k') if ctrl => {
                self.ta.delete_line_by_end();
            }
            KeyCode::Char('u') if ctrl => {
                self.ta.delete_line_by_head();
            }
            KeyCode::Char('w') if ctrl => {
                self.ta.delete_word();
            }
            KeyCode::Char('e') if ctrl => self.expand_pastes(),
            KeyCode::Char('j') if ctrl => self.ta.insert_newline(),
            KeyCode::Backspace if ctrl || alt => {
                self.ta.delete_word();
            }
            KeyCode::Delete if ctrl || alt => {
                self.ta.delete_next_word();
            }
            KeyCode::Left if alt || ctrl => mv(self, CursorMove::WordBack),
            KeyCode::Right if alt || ctrl => mv(self, CursorMove::WordForward),
            KeyCode::Left => mv(self, CursorMove::Back),
            KeyCode::Right => mv(self, CursorMove::Forward),
            KeyCode::Home if ctrl => mv(self, CursorMove::Top),
            KeyCode::End if ctrl => mv(self, CursorMove::Bottom),
            KeyCode::Home => mv(self, CursorMove::Head),
            KeyCode::End => mv(self, CursorMove::End),
            KeyCode::Up => {
                let row = self.ta.cursor().0;
                if row == 0 && !shift {
                    if !self.history_prev() {
                        return EditorAction::Unhandled;
                    }
                } else {
                    mv(self, CursorMove::Up);
                }
            }
            KeyCode::Down => {
                let row = self.ta.cursor().0;
                if row + 1 >= self.line_count() && !shift {
                    if !self.history_next() {
                        return EditorAction::Unhandled;
                    }
                } else {
                    mv(self, CursorMove::Down);
                }
            }
            KeyCode::Char(c) if !ctrl => {
                if self.ta.is_selecting() {
                    self.ta.cut();
                }
                self.ta.insert_char(c);
            }
            KeyCode::Backspace | KeyCode::Delete | KeyCode::Tab => {
                let input = Input {
                    key: match k.code {
                        KeyCode::Backspace => Key::Backspace,
                        KeyCode::Delete => Key::Delete,
                        _ => Key::Tab,
                    },
                    ctrl: false,
                    alt: false,
                    shift: false,
                };
                if self.ta.is_selecting() && k.code != KeyCode::Tab {
                    self.ta.cut();
                } else {
                    self.ta.input_without_shortcuts(input);
                }
            }
            _ => return EditorAction::Unhandled,
        }
        EditorAction::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(c, m)
    }

    #[test]
    fn typing_undo_and_history() {
        let t = crate::theme::builtins().remove(0);
        let mut e = Editor::new(None, None, &t);
        for c in "hi".chars() {
            e.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE));
        }
        e.insert_newline();
        e.handle_key(key(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(e.text(), "hi\nx");
        e.handle_key(key(KeyCode::Char('z'), KeyModifiers::CONTROL));
        assert_eq!(e.text(), "hi\n");
        assert_eq!(e.take(), "hi\n");
        assert!(e.text().is_empty());
        e.handle_key(key(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(e.text(), "hi\n");
    }

    #[test]
    fn long_paste_becomes_chip() {
        let t = crate::theme::builtins().remove(0);
        let mut e = Editor::new(None, None, &t);
        let big: String = (0..20).map(|i| format!("line {i}\n")).collect();
        e.paste(&big);
        assert!(e.text().contains("[pasted 20 lines #1]"));
        let full = e.take();
        assert!(full.contains("line 19"));
    }

    #[test]
    fn tokens() {
        let t = crate::theme::builtins().remove(0);
        let mut e = Editor::new(None, None, &t);
        e.paste("look at @src/ma");
        assert_eq!(e.token_at_cursor().unwrap().1, "@src/ma");
        e.replace_token("@src/main.rs ");
        assert_eq!(e.text(), "look at @src/main.rs ");
        e.set_text("/mo");
        assert_eq!(e.token_at_cursor().unwrap().1, "/mo");
    }
}
