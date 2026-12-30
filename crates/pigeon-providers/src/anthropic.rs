//! Anthropic Messages API (`POST /v1/messages`, streaming).

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use futures::StreamExt;
use pigeon_core::{
    Block, Event, EventStream, Message, Provider, ProviderRequest, Role, StopReason, Usage,
};
use serde_json::{Value, json};

use crate::ProviderSpec;
use crate::http::{Capture, send_with_retry, sse_stream};

const API_VERSION: &str = "2026-10-21";
/// Models that accept the server-side refusal fallback.
const FALLBACK_MODELS: &[&str] = &[
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-fable-5-2",
    "claude-fable-5-1",
    "claude-sonnet-5-5",
];

pub struct Anthropic {
    spec: ProviderSpec,
    http: reqwest::Client,
    capture: Option<Arc<Capture>>,
}

impl Anthropic {
    pub fn new(spec: ProviderSpec, http: reqwest::Client, capture: Option<Arc<Capture>>) -> Self {
        Self {
            spec,
            http,
            capture,
        }
    }

    fn official(&self) -> bool {
        self.spec.base_url.contains("api.anthropic.com")
    }

    /// `cache_control` for breakpoints (with the configured lifetime).
    fn cache(&self) -> Value {
        match self.spec.cache_ttl.as_deref() {
            Some("1h") => json!({"type": "ephemeral", "ttl": "1h"}),
            _ => json!({"type": "ephemeral"}),
        }
    }

    pub fn body(&self, req: &ProviderRequest) -> Value {
        let mut tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                let mut v =
                    json!({"name": t.name, "description": t.description, "input_schema": t.schema});
                if self.official() {
                    // Stream large tool inputs as they are generated; the agent validates the JSON.
                    v["eager_input_streaming"] = json!(true);
                }
                v
            })
            .collect();
        if let Some(last) = tools.last_mut() {
            last["cache_control"] = self.cache();
        }
        let mut body = json!({
            "model": req.model,
            "max_tokens": req.max_tokens,
            "stream": true,
            "system": [{"type": "text", "text": req.system, "cache_control": self.cache()}],
            "messages": to_messages(&req.messages),
            // Top-level automatic caching of the conversation prefix.
            "cache_control": self.cache(),
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
        }
        if let Some(e) = req.effort {
            body["output_config"] = json!({"effort": e.as_str()});
        }
        if self.official() && FALLBACK_MODELS.contains(&req.model.as_str()) {
            body["fallbacks"] = json!("default");
        }
        body
    }
}

/// An image content block (or a note when the file is gone).
fn image_block(i: &pigeon_core::ImageRef) -> Value {
    match i.base64() {
        Ok(data) => {
            json!({"type": "image", "source": {"type": "base64", "media_type": i.media_type, "data": data}})
        }
        Err(_) => json!({"type": "text", "text": format!("[image missing: {}]", i.path.display())}),
    }
}

pub fn to_messages(msgs: &[Message]) -> Vec<Value> {
    msgs.iter()
        .map(|m| {
            let role = match m.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            let content: Vec<Value> = m
                .content
                .iter()
                .map(|b| match b {
                    Block::Text { text } | Block::Notice { text } => {
                        json!({"type": "text", "text": text})
                    }
                    Block::ToolCall {
                        id, name, input, ..
                    } => json!({"type": "tool_use", "id": id, "name": name, "input": input}),
                    Block::ToolResult {
                        id,
                        output,
                        is_error,
                        images,
                    } => {
                        let text = if output.is_empty() { "(empty)" } else { output.as_str() };
                        let content = if images.is_empty() {
                            json!(text)
                        } else {
                            let mut parts = vec![json!({"type": "text", "text": text})];
                            parts.extend(images.iter().map(image_block));
                            Value::Array(parts)
                        };
                        json!({"type": "tool_result", "tool_use_id": id, "content": content, "is_error": is_error})
                    }
                    Block::Image(i) => image_block(i),
                    Block::Opaque { data, .. } => data.clone(),
                })
                .collect();
            json!({"role": role, "content": content})
        })
        .collect()
}

#[async_trait]
impl Provider for Anthropic {
    fn name(&self) -> &str {
        &self.spec.name
    }

    async fn stream(&self, req: ProviderRequest) -> Result<EventStream> {
        let body = self.body(&req);
        let url = format!("{}/v1/messages", self.spec.base_url.trim_end_matches('/'));
        let cap = self
            .capture
            .as_ref()
            .map(|c| (c.clone(), c.request(&url, &body)));
        let key = self.spec.api_key.clone().unwrap_or_default();
        let use_fallback = body.get("fallbacks").is_some();
        let resp = send_with_retry(
            || {
                let mut r = self
                    .http
                    .post(&url)
                    .header("x-api-key", &key)
                    .header("anthropic-version", API_VERSION)
                    .header("content-type", "application/json")
                    .json(&body);
                if use_fallback {
                    r = r.header("anthropic-beta", "server-side-fallback-2026-07-01");
                }
                for (k, v) in &self.spec.headers {
                    r = r.header(k, v);
                }
                r
            },
            "Anthropic API",
        )
        .await?;

        let mut sse = Box::pin(sse_stream(resp, cap));
        let (tx, rx) = futures::channel::mpsc::unbounded();
        tokio::spawn(async move {
            let mut st = State::default();
            while let Some(item) = sse.next().await {
                let out = match item {
                    Ok(ev) => st.handle(&ev.event, &ev.data),
                    Err(e) => vec![Err(e)],
                };
                let done = st.done;
                for o in out {
                    if tx.unbounded_send(o).is_err() {
                        return;
                    }
                }
                if done {
                    return;
                }
            }
        });
        Ok(Box::pin(rx))
    }
}

#[derive(Default)]
struct State {
    /// content block index -> block being built (thinking, redacted thinking, other)
    opaque: HashMap<usize, Value>,
    tools: HashMap<usize, ()>,
    done: bool,
}

impl State {
    fn handle(&mut self, event: &str, data: &str) -> Vec<Result<Event>> {
        let v: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(_) => return vec![],
        };
        let kind = if event.is_empty() || event == "message" {
            v["type"].as_str().unwrap_or("")
        } else {
            event
        };
        match kind {
            "message_start" => {
                let u = &v["message"]["usage"];
                vec![Ok(Event::Usage {
                    usage: Usage {
                        input: u["input_tokens"].as_u64().unwrap_or(0),
                        output: u["output_tokens"].as_u64().unwrap_or(0),
                        cache_read: u["cache_read_input_tokens"].as_u64().unwrap_or(0),
                        cache_write: u["cache_creation_input_tokens"].as_u64().unwrap_or(0),
                    },
                })]
            }
            "content_block_start" => {
                let idx = v["index"].as_u64().unwrap_or(0) as usize;
                let b = &v["content_block"];
                match b["type"].as_str().unwrap_or("") {
                    "text" => {
                        let t = b["text"].as_str().unwrap_or("");
                        if t.is_empty() {
                            vec![]
                        } else {
                            vec![Ok(Event::TextDelta { text: t.into() })]
                        }
                    }
                    "tool_use" => {
                        self.tools.insert(idx, ());
                        vec![Ok(Event::ToolCallStart {
                            index: idx,
                            id: b["id"].as_str().unwrap_or("").into(),
                            name: b["name"].as_str().unwrap_or("").into(),
                            extra: None,
                        })]
                    }
                    _ => {
                        // thinking, redacted_thinking and anything else: replay unchanged
                        self.opaque.insert(idx, b.clone());
                        vec![]
                    }
                }
            }
            "content_block_delta" => {
                let idx = v["index"].as_u64().unwrap_or(0) as usize;
                let d = &v["delta"];
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => vec![Ok(Event::TextDelta {
                        text: d["text"].as_str().unwrap_or("").into(),
                    })],
                    "input_json_delta" => vec![Ok(Event::ToolCallArgsDelta {
                        index: idx,
                        json: d["partial_json"].as_str().unwrap_or("").into(),
                    })],
                    "thinking_delta" => {
                        if let Some(b) = self.opaque.get_mut(&idx) {
                            let cur = b["thinking"].as_str().unwrap_or("").to_string();
                            b["thinking"] = json!(cur + d["thinking"].as_str().unwrap_or(""));
                        }
                        vec![]
                    }
                    "signature_delta" => {
                        if let Some(b) = self.opaque.get_mut(&idx) {
                            let cur = b["signature"].as_str().unwrap_or("").to_string();
                            b["signature"] = json!(cur + d["signature"].as_str().unwrap_or(""));
                        }
                        vec![]
                    }
                    _ => vec![],
                }
            }
            "content_block_stop" => {
                let idx = v["index"].as_u64().unwrap_or(0) as usize;
                if self.tools.remove(&idx).is_some() {
                    vec![Ok(Event::ToolCallEnd { index: idx })]
                } else if let Some(b) = self.opaque.remove(&idx) {
                    vec![Ok(Event::Opaque { data: b })]
                } else {
                    vec![]
                }
            }
            "message_delta" => {
                let mut out = Vec::new();
                if let Some(u) = v.get("usage") {
                    out.push(Ok(Event::Usage {
                        usage: Usage {
                            output: u["output_tokens"].as_u64().unwrap_or(0),
                            ..Default::default()
                        },
                    }));
                }
                if let Some(r) = v["delta"]["stop_reason"].as_str() {
                    out.push(Ok(Event::Stop {
                        reason: stop_reason(r),
                    }));
                }
                out
            }
            "message_stop" => {
                self.done = true;
                vec![]
            }
            "error" => {
                self.done = true;
                let msg = v["error"]["message"].as_str().unwrap_or("unknown error");
                let ty = v["error"]["type"].as_str().unwrap_or("error");
                vec![Err(anyhow!("Anthropic API error ({ty}): {msg}"))]
            }
            _ => vec![],
        }
    }
}

fn stop_reason(r: &str) -> StopReason {
    match r {
        "end_turn" | "stop_sequence" => StopReason::EndTurn,
        "tool_use" => StopReason::ToolUse,
        "max_tokens" | "model_context_window_exceeded" => StopReason::MaxTokens,
        "refusal" => StopReason::Refusal,
        other => StopReason::Other(other.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::preset;
    use pigeon_core::ToolSpec;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const SSE: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"cache_read_input_tokens\":3,\"output_tokens\":1}}}\n\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig\"}}\n\n\
event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Reading it.\"}}\n\n\
event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\",\"input\":{}}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\"}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"a.rs\\\"}\"}}\n\n\
event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":2}\n\n\
event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":40}}\n\n\
event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

    fn req() -> ProviderRequest {
        ProviderRequest {
            model: "claude-opus-5-5".into(),
            system: "sys".into(),
            messages: vec![Message::user_text("hi")],
            tools: vec![ToolSpec {
                name: "read_file".into(),
                description: "d".into(),
                schema: json!({"type":"object"}),
            }],
            max_tokens: 1000,
            effort: Some(pigeon_core::Effort::High),
        }
    }

    #[tokio::test]
    async fn streams_thinking_text_and_tool_call() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(header("x-api-key", "k"))
            .and(header("anthropic-version", API_VERSION))
            .respond_with(ResponseTemplate::new(200).set_body_raw(SSE, "text/event-stream"))
            .mount(&server)
            .await;
        let mut spec = ProviderSpec::from_preset(preset("anthropic").unwrap(), Some("k".into()));
        spec.base_url = server.uri();
        let dir = tempfile::tempdir().unwrap();
        let cap = Arc::new(Capture::new(dir.path().into()).unwrap());
        let p = Anthropic::new(spec, crate::http_client(), Some(cap));
        let events: Vec<Event> = p
            .stream(req())
            .await
            .unwrap()
            .map(|e| e.unwrap())
            .collect()
            .await;
        assert!(
            matches!(&events[0], Event::Usage { usage } if usage.input == 12 && usage.cache_read == 3)
        );
        assert!(
            matches!(&events[1], Event::Opaque { data } if data["type"] == "thinking" && data["signature"] == "sig")
        );
        assert!(matches!(&events[2], Event::TextDelta { text } if text == "Reading it."));
        assert!(
            matches!(&events[3], Event::ToolCallStart { id, name, .. } if id == "toolu_1" && name == "read_file")
        );
        assert!(events.contains(&Event::Stop {
            reason: StopReason::ToolUse
        }));
        // capture wrote the request without the key
        let reqf = std::fs::read_to_string(dir.path().join("turn-001.request.json")).unwrap();
        assert!(reqf.contains("claude-opus-5-5") && !reqf.contains("\"k\""));
        assert!(dir.path().join("turn-001.sse").exists());
    }

    #[test]
    fn body_shape() {
        let p = Anthropic::new(
            ProviderSpec::from_preset(preset("anthropic").unwrap(), None),
            crate::http_client(),
            None,
        );
        let b = p.body(&req());
        assert_eq!(b["output_config"]["effort"], "high");
        assert_eq!(b["fallbacks"], "default");
        assert_eq!(b["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(b["tools"][0]["cache_control"]["type"], "ephemeral");
        assert!(b["cache_control"].get("ttl").is_none());
        let mut spec = ProviderSpec::from_preset(preset("anthropic").unwrap(), None);
        spec.cache_ttl = Some("1h".into());
        let b1 = Anthropic::new(spec, crate::http_client(), None).body(&req());
        for c in [
            &b1["cache_control"],
            &b1["system"][0]["cache_control"],
            &b1["tools"][0]["cache_control"],
        ] {
            assert_eq!(c["ttl"], "1h");
        }
        let m = to_messages(&[Message::assistant(vec![
            Block::Opaque {
                provider: "anthropic".into(),
                data: json!({"type":"thinking","thinking":"","signature":"s"}),
            },
            Block::ToolCall {
                id: "t".into(),
                name: "x".into(),
                input: json!({}),
                extra: None,
            },
        ])]);
        assert_eq!(m[0]["content"][0]["type"], "thinking");
        assert_eq!(m[0]["content"][1]["type"], "tool_use");
    }

    #[tokio::test]
    async fn http_errors_are_readable() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(400).set_body_json(json!({"type":"error","error":{"type":"invalid_request_error","message":"bad model"}}))).mount(&server).await;
        let mut spec = ProviderSpec::from_preset(preset("anthropic").unwrap(), Some("k".into()));
        spec.base_url = server.uri();
        let p = Anthropic::new(spec, crate::http_client(), None);
        let err = p.stream(req()).await.err().unwrap().to_string();
        assert!(err.contains("bad model"), "{err}");
    }
}
