//! Compaction: replace older messages with a summary so long sessions fit in
//! the model's context window. The full history stays in the session file.

use crate::message::{Block, Message, Role};

/// Settings for automatic compaction.
#[derive(Clone, Debug)]
pub struct CompactSettings {
    pub auto: bool,
    /// Fraction of the context window that triggers it.
    pub threshold: f64,
    /// Recent turns kept word for word.
    pub keep_recent_turns: usize,
}

impl Default for CompactSettings {
    fn default() -> Self {
        Self {
            auto: true,
            threshold: 0.85,
            keep_recent_turns: 2,
        }
    }
}

/// What the model is asked to write.
pub const SUMMARY_PROMPT: &str = "Your context is nearly full, so the earlier part of this conversation will be replaced by your summary. \
Do not call any tools now. Write a summary that lets you continue the work without the original messages:\n\
1. The user's requests and intent, in their own words where it matters.\n\
2. Key decisions, constraints and preferences the user stated.\n\
3. Files read, created or changed, and what state they are in (with paths).\n\
4. Errors met and how they were fixed.\n\
5. What has been done, and what remains (the next steps).\n\
Be specific (names, paths, commands, values); leave out chit-chat. Write it as plain text under those five headings.";

/// Does this message start a user turn (has the user's own text, not only tool results)?
fn starts_turn(m: &Message) -> bool {
    m.role == Role::User
        && m.content
            .iter()
            .any(|b| matches!(b, Block::Text { .. } | Block::Image(_)))
}

/// Index of the first message kept as is: the start of the `keep` most recent
/// user turns. Messages before it are summarized. 0 means nothing to compact.
/// A split never separates a tool call from its result, because turns start
/// with the user's own message.
pub fn split_point(messages: &[Message], keep: usize) -> usize {
    let starts: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| starts_turn(m))
        .map(|(i, _)| i)
        .collect();
    if starts.len() > keep {
        return starts[starts.len() - keep];
    }
    // Fewer turns than that: keep only the latest turn (one long turn can still
    // fill the context with tool results).
    match starts.last() {
        Some(&i) if i > 0 => i,
        _ => 0,
    }
}

/// Inside one long turn: split after its first message, at the last point where
/// the assistant's tool calls have all been answered (an assistant message
/// followed by its results), keeping the last `keep_steps` steps.
pub fn split_within_turn(messages: &[Message], keep_steps: usize) -> usize {
    // Candidate points: indexes of assistant messages (each step starts with one).
    let steps: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(i, m)| *i > 0 && m.role == Role::Assistant)
        .map(|(i, _)| i)
        .collect();
    if steps.len() > keep_steps {
        steps[steps.len() - keep_steps]
    } else {
        0
    }
}

/// Cut long tool output, for a summary request that didn't fit.
pub fn shorten_outputs(messages: &mut [Message], max_chars: usize) {
    for b in messages.iter_mut().flat_map(|m| m.content.iter_mut()) {
        if let Block::ToolResult { output, images, .. } = b {
            images.clear();
            if let Some((i, _)) = output.char_indices().nth(max_chars) {
                output.truncate(i);
                output.push_str("\n[cut to fit the context]");
            }
        }
    }
}

/// The conversation after compaction: the summary (with notes) goes in front of
/// the first kept message, which is a user message.
pub fn apply(summary: &str, notes: &str, kept: Vec<Message>) -> Vec<Message> {
    let mut text = format!(
        "[Summary of the earlier conversation, written when the context was nearly full. The full history is in the session file.]\n\n{}",
        summary.trim()
    );
    if !notes.trim().is_empty() {
        text.push_str("\n\n");
        text.push_str(notes.trim());
    }
    let mut out = kept;
    match out.first_mut() {
        Some(first) if first.role == Role::User => first.content.insert(0, Block::Text { text }),
        _ => out.insert(0, Message::user_text(text)),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(t: &str) -> Message {
        Message::user_text(t)
    }
    fn call(id: &str) -> Message {
        Message::assistant(vec![Block::ToolCall {
            id: id.into(),
            name: "shell".into(),
            input: json!({}),
            extra: None,
        }])
    }
    fn result(id: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![Block::ToolResult {
                id: id.into(),
                output: "ok".into(),
                is_error: false,
                images: vec![],
            }],
        }
    }
    fn text(t: &str) -> Message {
        Message::assistant(vec![Block::Text { text: t.into() }])
    }

    #[test]
    fn splits_at_turn_starts() {
        let h = vec![
            user("a"),
            call("1"),
            result("1"),
            text("done a"),
            user("b"),
            text("done b"),
            user("c"),
            call("2"),
            result("2"),
        ];
        assert_eq!(split_point(&h, 2), 4);
        assert_eq!(split_point(&h, 1), 6);
        // Fewer turns than kept: keep just the latest.
        assert_eq!(split_point(&h, 5), 6);
        assert_eq!(split_point(&h[..4], 2), 0, "one turn: nothing to split");
        // Never between a call and its result.
        for k in 1..4 {
            let i = split_point(&h, k);
            assert!(i == 0 || starts_turn(&h[i]));
        }
    }

    #[test]
    fn splits_inside_one_long_turn() {
        let h = vec![
            user("a"),
            call("1"),
            result("1"),
            call("2"),
            result("2"),
            call("3"),
            result("3"),
        ];
        assert_eq!(split_within_turn(&h, 1), 5);
        assert_eq!(h[5].role, Role::Assistant);
        assert_eq!(split_within_turn(&h, 9), 0);
    }

    #[test]
    fn summary_goes_in_front() {
        let out = apply("did things", "Files: a.rs", vec![user("c"), text("ok")]);
        assert_eq!(out.len(), 2);
        let t = out[0].text();
        assert!(
            t.starts_with("[Summary of the earlier conversation")
                && t.contains("did things")
                && t.contains("Files: a.rs")
                && t.ends_with("c"),
            "{t}"
        );
        // Kept part starting with the assistant: a user message is added.
        let out = apply("s", "", vec![call("9"), result("9")]);
        assert_eq!(out[0].role, Role::User);
        assert_eq!(out.len(), 3);
    }
}
