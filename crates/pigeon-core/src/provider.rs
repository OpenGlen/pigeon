use std::pin::Pin;

use async_trait::async_trait;
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::message::Message;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema of the tool input.
    pub schema: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    pub fn as_str(&self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
            Effort::Max => "max",
        }
    }
}

impl std::str::FromStr for Effort {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "low" => Effort::Low,
            "medium" => Effort::Medium,
            "high" => Effort::High,
            "xhigh" => Effort::Xhigh,
            "max" => Effort::Max,
            _ => {
                return Err(format!(
                    "unknown effort '{s}' (low, medium, high, xhigh, max)"
                ));
            }
        })
    }
}

#[derive(Clone, Debug)]
pub struct ProviderRequest {
    pub model: String,
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: u32,
    pub effort: Option<Effort>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    Refusal,
    Cancelled,
    MaxTurns,
    Other(String),
}

impl StopReason {
    /// Inverse of [`StopReason::label`].
    pub fn from_label(s: &str) -> Self {
        match s {
            "end_turn" => StopReason::EndTurn,
            "tool_use" => StopReason::ToolUse,
            "max_tokens" => StopReason::MaxTokens,
            "refusal" => StopReason::Refusal,
            "cancelled" => StopReason::Cancelled,
            "max_turns" => StopReason::MaxTurns,
            other => StopReason::Other(other.to_string()),
        }
    }

    pub fn label(&self) -> String {
        match self {
            StopReason::EndTurn => "end_turn".into(),
            StopReason::ToolUse => "tool_use".into(),
            StopReason::MaxTokens => "max_tokens".into(),
            StopReason::Refusal => "refusal".into(),
            StopReason::Cancelled => "cancelled".into(),
            StopReason::MaxTurns => "max_turns".into(),
            StopReason::Other(s) => s.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Usage {
    pub fn add(&mut self, o: &Usage) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
    }
}

/// Streaming events every adapter produces. Text and tool-call events arrive
/// in the order they appear in the response.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    TextDelta {
        text: String,
    },
    ToolCallStart {
        index: usize,
        id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra: Option<Value>,
    },
    ToolCallArgsDelta {
        index: usize,
        json: String,
    },
    ToolCallEnd {
        index: usize,
    },
    Opaque {
        data: Value,
    },
    Usage {
        usage: Usage,
    },
    Stop {
        reason: StopReason,
    },
}

pub type EventStream = Pin<Box<dyn Stream<Item = anyhow::Result<Event>> + Send>>;

#[async_trait]
pub trait Provider: Send + Sync {
    /// Short provider name, e.g. `anthropic`, `ollama`. Used to tag opaque blocks.
    fn name(&self) -> &str;
    async fn stream(&self, req: ProviderRequest) -> anyhow::Result<EventStream>;
}
