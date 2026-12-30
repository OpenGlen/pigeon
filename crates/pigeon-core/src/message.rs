use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

/// One piece of a message. Adapters convert these to and from each provider's format.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text {
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        input: Value,
        /// Provider-specific data attached to the call (e.g. a Gemini thought signature).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra: Option<Value>,
    },
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
        /// Images the tool returned (screenshots, image files).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<crate::image::ImageRef>,
    },
    /// Something Pigeon tells the model between the user's messages, e.g. that a
    /// background command finished. May quote command output, so it never counts
    /// as the user's own words.
    Notice {
        text: String,
    },
    /// An image the user attached.
    Image(crate::image::ImageRef),
    /// Provider-specific block replayed unchanged to the provider that produced it
    /// (e.g. Anthropic thinking blocks). Other providers skip it.
    Opaque {
        provider: String,
        data: Value,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Block>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![Block::Text { text: text.into() }],
        }
    }

    pub fn assistant(content: Vec<Block>) -> Self {
        Self {
            role: Role::Assistant,
            content,
        }
    }

    /// Concatenated text blocks.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for b in &self.content {
            if let Block::Text { text } = b {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
        out
    }

    /// (id, name, input) of each tool call in order.
    pub fn tool_calls(&self) -> Vec<(&str, &str, &Value)> {
        self.content
            .iter()
            .filter_map(|b| match b {
                Block::ToolCall {
                    id, name, input, ..
                } => Some((id.as_str(), name.as_str(), input)),
                _ => None,
            })
            .collect()
    }

    pub fn char_len(&self) -> usize {
        self.content
            .iter()
            .map(|b| match b {
                Block::Text { text } | Block::Notice { text } => text.len(),
                Block::ToolCall { input, name, .. } => name.len() + input.to_string().len(),
                Block::ToolResult { output, images, .. } => {
                    output.len()
                        + images
                            .iter()
                            .map(|i| i.tokens() as usize * 4)
                            .sum::<usize>()
                }
                Block::Opaque { data, .. } => data.to_string().len() / 4,
                // Counted as tokens × 4 characters, like the rest of the estimate.
                Block::Image(i) => i.tokens() as usize * 4,
            })
            .sum()
    }
}

/// Find the name of the tool call with `id` anywhere in `history`
/// (some providers need the tool name alongside its result).
pub fn tool_name_for_id<'a>(history: &'a [Message], id: &str) -> Option<&'a str> {
    history.iter().rev().find_map(|m| {
        m.content.iter().find_map(|b| match b {
            Block::ToolCall { id: cid, name, .. } if cid == id => Some(name.as_str()),
            _ => None,
        })
    })
}
