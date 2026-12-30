//! OpenAI-compatible Chat Completions (`POST {base}/chat/completions`).
//! Covers OpenAI, Ollama, OpenRouter, DashScope, OpenCode Zen and custom endpoints.

use std::collections::HashSet;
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

pub struct OpenAiCompat {
    spec: ProviderSpec,
    http: reqwest::Client,
    capture: Option<Arc<Capture>>,
}

impl OpenAiCompat {
    pub fn new(spec: ProviderSpec, http: reqwest::Client, capture: Option<Arc<Capture>>) -> Self {
        Self {
            spec,
            http,
            capture,
        }
    }

    fn streaming(&self, req: &ProviderRequest) -> bool {
        self.spec.stream_with_tools || req.tools.is_empty()
    }

    pub fn body(&self, req: &ProviderRequest) -> Value {
        let mut messages = vec![json!({"role": "system", "content": req.system})];
        messages.extend(to_messages(&req.messages));
        let mut body = json!({"model": req.model, "messages": messages});
        let tok_key = if self.spec.max_completion_tokens {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        body[tok_key] = json!(req.max_tokens);
        if !req.tools.is_empty() {
            body["tools"] = Value::Array(
                req.tools
                    .iter()
                    .map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.description, "parameters": t.schema}}))
                    .collect(),
            );
        }
        if self.streaming(req) {
            body["stream"] = json!(true);
            body["stream_options"] = json!({"include_usage": true});
        }
        if self.spec.name == "openai"
            && let Some(e) = req.effort
        {
            // OpenAI reasoning models take low/medium/high.
            let v = match e {
                pigeon_core::Effort::Low => "low",
                pigeon_core::Effort::Medium => "medium",
                _ => "high",
            };
            body["reasoning_effort"] = json!(v);
        }
        body
    }
}

/// An `image_url` content part with a data URL (or a note when the file is gone).
fn image_part(i: &pigeon_core::ImageRef) -> Value {
    match i.data_url() {
        Ok(url) => json!({"type": "image_url", "image_url": {"url": url}}),
        Err(_) => json!({"type": "text", "text": format!("[image missing: {}]", i.path.display())}),
    }
}

pub fn to_messages(msgs: &[Message]) -> Vec<Value> {
    let mut out = Vec::new();
    for m in msgs {
        match m.role {
            Role::User => {
                // Tool results become separate `tool` messages, before any text.
                // Tool messages can't hold images, so those follow in the user
                // message after them.
                let mut text = Vec::new();
                let mut images: Vec<Value> = Vec::new();
                for b in &m.content {
                    match b {
                        Block::ToolResult {
                            id,
                            output,
                            is_error,
                            images: imgs,
                        } => {
                            let content = if *is_error {
                                format!("Error: {output}")
                            } else {
                                output.clone()
                            };
                            out.push(
                                json!({"role": "tool", "tool_call_id": id, "content": content}),
                            );
                            if !imgs.is_empty() {
                                images.push(json!({"type": "text", "text": format!("Images from tool call {id}:")}));
                                images.extend(imgs.iter().map(image_part));
                            }
                        }
                        Block::Text { text: t } | Block::Notice { text: t } => text.push(t.clone()),
                        Block::Image(i) => images.push(image_part(i)),
                        _ => {}
                    }
                }
                if images.is_empty() {
                    if !text.is_empty() {
                        out.push(json!({"role": "user", "content": text.join("\n\n")}));
                    }
                } else {
                    let mut parts = Vec::new();
                    if !text.is_empty() {
                        parts.push(json!({"type": "text", "text": text.join("\n\n")}));
                    }
                    parts.extend(images);
                    out.push(json!({"role": "user", "content": parts}));
                }
            }
            Role::Assistant => {
                let text: Vec<&str> = m
                    .content
                    .iter()
                    .filter_map(|b| {
                        if let Block::Text { text } = b {
                            Some(text.as_str())
                        } else {
                            None
                        }
                    })
                    .collect();
                let calls: Vec<Value> = m
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        Block::ToolCall {
                            id, name, input, ..
                        } => Some(json!({
                            "id": id, "type": "function",
                            "function": {"name": name, "arguments": input.to_string()}})),
                        _ => None,
                    })
                    .collect();
                let mut msg = json!({"role": "assistant"});
                msg["content"] = if text.is_empty() {
                    Value::Null
                } else {
                    json!(text.join("\n\n"))
                };
                if !calls.is_empty() {
                    msg["tool_calls"] = Value::Array(calls);
                }
                out.push(msg);
            }
        }
    }
    out
}

fn finish(r: &str) -> StopReason {
    match r {
        "stop" | "end_turn" => StopReason::EndTurn,
        "tool_calls" | "function_call" => StopReason::ToolUse,
        "length" => StopReason::MaxTokens,
        "content_filter" => StopReason::Refusal,
        other => StopReason::Other(other.into()),
    }
}

fn usage(u: &Value) -> Option<Event> {
    if !u.is_object() {
        return None;
    }
    let cached = u
        .pointer("/prompt_tokens_details/cached_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let input = u["prompt_tokens"].as_u64().unwrap_or(0);
    Some(Event::Usage {
        usage: Usage {
            input: input.saturating_sub(cached),
            output: u["completion_tokens"].as_u64().unwrap_or(0),
            cache_read: cached,
            cache_write: 0,
        },
    })
}

#[derive(Default)]
struct State {
    started: HashSet<usize>,
    named: HashSet<usize>,
    stop: Option<StopReason>,
}

impl State {
    fn chunk(&mut self, v: &Value) -> Vec<Result<Event>> {
        let mut out = Vec::new();
        if let Some(e) = v.get("error") {
            let msg = e["message"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| e.to_string());
            return vec![Err(anyhow!("provider error: {msg}"))];
        }
        if let Some(choice) = v["choices"].get(0) {
            let d = &choice["delta"];
            if let Some(t) = d["content"].as_str()
                && !t.is_empty()
            {
                out.push(Ok(Event::TextDelta { text: t.into() }));
            }
            if let Some(calls) = d["tool_calls"].as_array() {
                for (pos, c) in calls.iter().enumerate() {
                    let idx = c["index"].as_u64().map(|i| i as usize).unwrap_or(pos);
                    let name = c["function"]["name"].as_str().unwrap_or("");
                    let id = c["id"].as_str().unwrap_or("");
                    if !self.started.contains(&idx)
                        || (!name.is_empty() && !self.named.contains(&idx))
                    {
                        self.started.insert(idx);
                        if !name.is_empty() {
                            self.named.insert(idx);
                        }
                        out.push(Ok(Event::ToolCallStart {
                            index: idx,
                            id: id.into(),
                            name: name.into(),
                            extra: None,
                        }));
                    }
                    // Arguments usually arrive as string fragments; some servers send an object.
                    match &c["function"]["arguments"] {
                        Value::String(s) if !s.is_empty() => {
                            out.push(Ok(Event::ToolCallArgsDelta {
                                index: idx,
                                json: s.clone(),
                            }))
                        }
                        Value::Object(_) => out.push(Ok(Event::ToolCallArgsDelta {
                            index: idx,
                            json: c["function"]["arguments"].to_string(),
                        })),
                        _ => {}
                    }
                }
            }
            if let Some(r) = choice["finish_reason"].as_str() {
                self.stop = Some(finish(r));
            }
        }
        if let Some(u) = usage(&v["usage"]) {
            out.push(Ok(u));
        }
        out
    }

    fn end(&mut self) -> Vec<Result<Event>> {
        let mut out: Vec<Result<Event>> = self
            .started
            .iter()
            .map(|&i| Ok(Event::ToolCallEnd { index: i }))
            .collect();
        let stop = match self.stop.take() {
            // Some servers say "stop" even when they called tools.
            Some(StopReason::EndTurn) | None if !self.started.is_empty() => StopReason::ToolUse,
            Some(s) => s,
            None => StopReason::EndTurn,
        };
        out.push(Ok(Event::Stop { reason: stop }));
        out
    }
}

/// Convert a complete (non-streaming) response to events.
fn full_response(v: &Value) -> Vec<Result<Event>> {
    let mut st = State::default();
    let mut out = Vec::new();
    if let Some(e) = v.get("error") {
        return vec![Err(anyhow!(
            "provider error: {}",
            e["message"].as_str().unwrap_or(&e.to_string())
        ))];
    }
    let msg = &v["choices"][0]["message"];
    if let Some(t) = msg["content"].as_str()
        && !t.is_empty()
    {
        out.push(Ok(Event::TextDelta { text: t.into() }));
    }
    if let Some(calls) = msg["tool_calls"].as_array() {
        for (i, c) in calls.iter().enumerate() {
            st.started.insert(i);
            out.push(Ok(Event::ToolCallStart {
                index: i,
                id: c["id"].as_str().unwrap_or("").into(),
                name: c["function"]["name"].as_str().unwrap_or("").into(),
                extra: None,
            }));
            let args = match &c["function"]["arguments"] {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out.push(Ok(Event::ToolCallArgsDelta {
                index: i,
                json: args,
            }));
        }
    }
    if let Some(r) = v["choices"][0]["finish_reason"].as_str() {
        st.stop = Some(finish(r));
    }
    if let Some(u) = usage(&v["usage"]) {
        out.push(Ok(u));
    }
    out.extend(st.end());
    out
}

#[async_trait]
impl Provider for OpenAiCompat {
    fn name(&self) -> &str {
        &self.spec.name
    }

    async fn stream(&self, req: ProviderRequest) -> Result<EventStream> {
        let body = self.body(&req);
        let streaming = body.get("stream").is_some();
        let url = format!(
            "{}/chat/completions",
            self.spec.base_url.trim_end_matches('/')
        );
        let cap = self
            .capture
            .as_ref()
            .map(|c| (c.clone(), c.request(&url, &body)));
        let what = format!("{} API", self.spec.name);
        let resp = send_with_retry(
            || {
                let mut r = self.http.post(&url).json(&body);
                if let Some(k) = self.spec.api_key.as_deref().filter(|k| !k.is_empty()) {
                    r = r.bearer_auth(k);
                }
                if self.spec.name == "openrouter" {
                    r = r.header("X-Title", "Pigeon");
                }
                for (k, v) in &self.spec.headers {
                    r = r.header(k, v);
                }
                r
            },
            &what,
        )
        .await?;

        if !streaming {
            let text = resp.text().await?;
            if let Some((c, n)) = &cap {
                c.append(*n, &text);
            }
            let v: Value = serde_json::from_str(&text)
                .map_err(|e| anyhow!("unexpected response from {what}: {e}"))?;
            return Ok(Box::pin(futures::stream::iter(full_response(&v))));
        }

        let mut sse = Box::pin(sse_stream(resp, cap));
        let (tx, rx) = futures::channel::mpsc::unbounded();
        tokio::spawn(async move {
            let mut st = State::default();
            while let Some(item) = sse.next().await {
                let out = match item {
                    Ok(ev) if ev.data.trim() == "[DONE]" => break,
                    Ok(ev) => match serde_json::from_str::<Value>(&ev.data) {
                        Ok(v) => st.chunk(&v),
                        Err(_) => vec![],
                    },
                    Err(e) => vec![Err(e)],
                };
                let failed = out.iter().any(|r| r.is_err());
                for o in out {
                    if tx.unbounded_send(o).is_err() {
                        return;
                    }
                }
                if failed {
                    return;
                }
            }
            for o in st.end() {
                let _ = tx.unbounded_send(o);
            }
        });
        Ok(Box::pin(rx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::preset;
    use pigeon_core::ToolSpec;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn req(tools: bool) -> ProviderRequest {
        ProviderRequest {
            model: "m".into(),
            system: "sys".into(),
            messages: vec![
                Message::user_text("hi"),
                Message::assistant(vec![
                    Block::Text {
                        text: "checking".into(),
                    },
                    Block::ToolCall {
                        id: "c1".into(),
                        name: "glob".into(),
                        input: json!({"pattern":"*"}),
                        extra: None,
                    },
                ]),
                Message {
                    role: Role::User,
                    content: vec![Block::ToolResult {
                        id: "c1".into(),
                        output: "a.rs".into(),
                        is_error: false,
                        images: vec![],
                    }],
                },
            ],
            tools: if tools {
                vec![ToolSpec {
                    name: "glob".into(),
                    description: "d".into(),
                    schema: json!({"type":"object"}),
                }]
            } else {
                vec![]
            },
            max_tokens: 100,
            effort: None,
        }
    }

    #[test]
    fn message_conversion() {
        let m = to_messages(&req(true).messages);
        assert_eq!(m[1]["role"], "assistant");
        assert_eq!(
            m[1]["tool_calls"][0]["function"]["arguments"],
            "{\"pattern\":\"*\"}"
        );
        assert_eq!(m[2]["role"], "tool");
        assert_eq!(m[2]["tool_call_id"], "c1");
    }

    #[tokio::test]
    async fn streams_split_tool_call_arguments() {
        let sse = "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Let me look.\"}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"glob\",\"arguments\":\"\"}}]}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"pattern\\\":\"}}]}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"*.rs\\\"}\"}}]}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n\
data: {\"choices\":[],\"usage\":{\"prompt_tokens\":50,\"completion_tokens\":9,\"prompt_tokens_details\":{\"cached_tokens\":20}}}\n\n\
data: [DONE]\n\n";
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", "Bearer k"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream"))
            .mount(&server)
            .await;
        let mut spec = ProviderSpec::from_preset(preset("openrouter").unwrap(), Some("k".into()));
        spec.base_url = format!("{}/v1", server.uri());
        let p = OpenAiCompat::new(spec, crate::http_client(), None);
        let ev: Vec<Event> = p
            .stream(req(true))
            .await
            .unwrap()
            .map(|e| e.unwrap())
            .collect()
            .await;
        assert_eq!(
            ev[0],
            Event::TextDelta {
                text: "Let me look.".into()
            }
        );
        assert!(
            matches!(&ev[1], Event::ToolCallStart { id, name, .. } if id == "call_1" && name == "glob")
        );
        let args: String = ev
            .iter()
            .filter_map(|e| {
                if let Event::ToolCallArgsDelta { json, .. } = e {
                    Some(json.clone())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(args, "{\"pattern\":\"*.rs\"}");
        assert!(ev.iter().any(
            |e| matches!(e, Event::Usage { usage } if usage.input == 30 && usage.cache_read == 20)
        ));
        assert_eq!(
            ev.last().unwrap(),
            &Event::Stop {
                reason: StopReason::ToolUse
            }
        );
    }

    #[tokio::test]
    async fn non_streaming_when_tools_cannot_stream() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"choices":[{"message":{"role":"assistant","content":null,
                "tool_calls":[{"id":"x","type":"function","function":{"name":"glob","arguments":"{\"pattern\":\"*\"}"}}]},"finish_reason":"tool_calls"}],
                "usage":{"prompt_tokens":5,"completion_tokens":2}})))
            .mount(&server).await;
        let mut spec = ProviderSpec::from_preset(preset("dashscope").unwrap(), Some("k".into()));
        spec.base_url = server.uri();
        spec.stream_with_tools = false;
        let p = OpenAiCompat::new(spec, crate::http_client(), None);
        assert!(p.body(&req(true)).get("stream").is_none());
        let ev: Vec<Event> = p
            .stream(req(true))
            .await
            .unwrap()
            .map(|e| e.unwrap())
            .collect()
            .await;
        assert!(matches!(&ev[0], Event::ToolCallStart { name, .. } if name == "glob"));
        assert_eq!(
            ev.last().unwrap(),
            &Event::Stop {
                reason: StopReason::ToolUse
            }
        );
    }

    #[test]
    fn openai_uses_max_completion_tokens() {
        let p = OpenAiCompat::new(
            ProviderSpec::from_preset(preset("openai").unwrap(), None),
            crate::http_client(),
            None,
        );
        let b = p.body(&req(false));
        assert!(b.get("max_completion_tokens").is_some() && b.get("max_tokens").is_none());
        assert_eq!(b["messages"][0]["role"], "system");
    }
}
