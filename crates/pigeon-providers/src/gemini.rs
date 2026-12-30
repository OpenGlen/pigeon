//! Google Gemini API (`models/{model}:streamGenerateContent?alt=sse`).

use std::sync::Arc;

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use futures::StreamExt;
use pigeon_core::message::tool_name_for_id;
use pigeon_core::{
    Block, Event, EventStream, Message, Provider, ProviderRequest, Role, StopReason, Usage,
};
use serde_json::{Map, Value, json};

use crate::ProviderSpec;
use crate::http::{Capture, send_with_retry, sse_stream};

pub struct Gemini {
    spec: ProviderSpec,
    http: reqwest::Client,
    capture: Option<Arc<Capture>>,
}

impl Gemini {
    pub fn new(spec: ProviderSpec, http: reqwest::Client, capture: Option<Arc<Capture>>) -> Self {
        Self {
            spec,
            http,
            capture,
        }
    }

    pub fn body(&self, req: &ProviderRequest) -> Value {
        let mut body = json!({
            "systemInstruction": {"parts": [{"text": req.system}]},
            "contents": to_contents(&req.messages),
            "generationConfig": {"maxOutputTokens": req.max_tokens},
        });
        if !req.tools.is_empty() {
            let decls: Vec<Value> = req
                .tools
                .iter()
                .map(|t| json!({"name": t.name, "description": t.description, "parameters": clean_schema(&t.schema)}))
                .collect();
            body["tools"] = json!([{"functionDeclarations": decls}]);
        }
        body
    }
}

/// Gemini accepts an OpenAPI subset: drop JSON Schema keywords it rejects.
pub fn clean_schema(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, val) in m {
                if matches!(
                    k.as_str(),
                    "additionalProperties" | "$schema" | "$id" | "default" | "examples"
                ) {
                    continue;
                }
                out.insert(k.clone(), clean_schema(val));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(clean_schema).collect()),
        other => other.clone(),
    }
}

/// An inline image part (or a note when the file is gone).
fn inline_image(i: &pigeon_core::ImageRef) -> Value {
    match i.base64() {
        Ok(data) => json!({"inlineData": {"mimeType": i.media_type, "data": data}}),
        Err(_) => json!({"text": format!("[image missing: {}]", i.path.display())}),
    }
}

pub fn to_contents(msgs: &[Message]) -> Vec<Value> {
    msgs.iter()
        .filter_map(|m| {
            let role = match m.role {
                Role::User => "user",
                Role::Assistant => "model",
            };
            let parts: Vec<Value> = m
                .content
                .iter()
                .flat_map(|b| match b {
                    Block::Text { text } | Block::Notice { text } => vec![json!({"text": text})],
                    Block::ToolCall {
                        id,
                        name,
                        input,
                        extra,
                    } => {
                        let mut fc = json!({"name": name, "args": input});
                        let ex = extra.clone().unwrap_or(Value::Null);
                        if ex["has_id"].as_bool().unwrap_or(false) {
                            fc["id"] = json!(id);
                        }
                        let mut part = json!({"functionCall": fc});
                        if let Some(sig) = ex["thoughtSignature"].as_str() {
                            part["thoughtSignature"] = json!(sig);
                        }
                        vec![part]
                    }
                    Block::ToolResult {
                        id,
                        output,
                        is_error,
                        images,
                    } => {
                        let name = tool_name_for_id(msgs, id).unwrap_or("tool");
                        let response = if *is_error {
                            json!({"error": output})
                        } else {
                            json!({"content": output})
                        };
                        let mut fr = json!({"name": name, "response": response});
                        // Only echo ids Gemini itself issued.
                        if !id.starts_with("call_") {
                            fr["id"] = json!(id);
                        }
                        // Images follow the response as parts of the same turn.
                        let mut v = vec![json!({"functionResponse": fr})];
                        v.extend(images.iter().map(inline_image));
                        v
                    }
                    Block::Image(i) => vec![inline_image(i)],
                    Block::Opaque { data, .. } => vec![data.clone()],
                })
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(json!({"role": role, "parts": parts}))
            }
        })
        .collect()
}

#[derive(Default)]
struct State {
    next_index: usize,
    calls: usize,
    stop: Option<StopReason>,
}

impl State {
    fn chunk(&mut self, v: &Value) -> Vec<Result<Event>> {
        let mut out = Vec::new();
        if let Some(e) = v.get("error") {
            return vec![Err(anyhow!(
                "Gemini API error: {}",
                e["message"].as_str().unwrap_or(&e.to_string())
            ))];
        }
        if let Some(reason) = v
            .pointer("/promptFeedback/blockReason")
            .and_then(|r| r.as_str())
        {
            self.stop = Some(StopReason::Refusal);
            out.push(Ok(Event::TextDelta {
                text: format!("[Gemini blocked the prompt: {reason}]"),
            }));
        }
        let cand = &v["candidates"][0];
        if let Some(parts) = cand["content"]["parts"].as_array() {
            for p in parts {
                if let Some(fc) = p.get("functionCall") {
                    let idx = self.next_index;
                    self.next_index += 1;
                    self.calls += 1;
                    let id = fc["id"].as_str().unwrap_or("").to_string();
                    let mut extra = json!({"has_id": !id.is_empty()});
                    if let Some(sig) = p["thoughtSignature"].as_str() {
                        extra["thoughtSignature"] = json!(sig);
                    }
                    out.push(Ok(Event::ToolCallStart {
                        index: idx,
                        id,
                        name: fc["name"].as_str().unwrap_or("").into(),
                        extra: Some(extra),
                    }));
                    let args = if fc["args"].is_object() {
                        fc["args"].to_string()
                    } else {
                        "{}".into()
                    };
                    out.push(Ok(Event::ToolCallArgsDelta {
                        index: idx,
                        json: args,
                    }));
                    out.push(Ok(Event::ToolCallEnd { index: idx }));
                } else if p["thought"].as_bool() == Some(true) {
                    // Thought summaries: not shown, but returned unchanged if they carry a signature.
                    if p.get("thoughtSignature").is_some() {
                        out.push(Ok(Event::Opaque { data: p.clone() }));
                    }
                } else if let Some(t) = p["text"].as_str()
                    && !t.is_empty()
                {
                    out.push(Ok(Event::TextDelta { text: t.into() }));
                }
            }
        }
        if let Some(r) = cand["finishReason"].as_str() {
            self.stop = Some(match r {
                "STOP" => StopReason::EndTurn,
                "MAX_TOKENS" => StopReason::MaxTokens,
                "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" => {
                    StopReason::Refusal
                }
                other => StopReason::Other(other.to_lowercase()),
            });
        }
        let u = &v["usageMetadata"];
        if u.is_object() {
            let cached = u["cachedContentTokenCount"].as_u64().unwrap_or(0);
            out.push(Ok(Event::Usage {
                usage: Usage {
                    input: u["promptTokenCount"]
                        .as_u64()
                        .unwrap_or(0)
                        .saturating_sub(cached),
                    output: u["candidatesTokenCount"].as_u64().unwrap_or(0)
                        + u["thoughtsTokenCount"].as_u64().unwrap_or(0),
                    cache_read: cached,
                    cache_write: 0,
                },
            }));
        }
        out
    }

    fn end(&mut self) -> Event {
        let reason = match self.stop.take() {
            Some(StopReason::EndTurn) | None if self.calls > 0 => StopReason::ToolUse,
            Some(s) => s,
            None => StopReason::EndTurn,
        };
        Event::Stop { reason }
    }
}

#[async_trait]
impl Provider for Gemini {
    fn name(&self) -> &str {
        &self.spec.name
    }

    async fn stream(&self, req: ProviderRequest) -> Result<EventStream> {
        let body = self.body(&req);
        let model = req.model.trim_start_matches("models/");
        let url = format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
            self.spec.base_url.trim_end_matches('/'),
            model
        );
        let cap = self
            .capture
            .as_ref()
            .map(|c| (c.clone(), c.request(&url, &body)));
        let key = self.spec.api_key.clone().unwrap_or_default();
        let resp = send_with_retry(
            || {
                let mut r = self
                    .http
                    .post(&url)
                    .header("x-goog-api-key", &key)
                    .json(&body);
                for (k, v) in &self.spec.headers {
                    r = r.header(k, v);
                }
                r
            },
            "Gemini API",
        )
        .await?;
        let mut sse = Box::pin(sse_stream(resp, cap));
        let (tx, rx) = futures::channel::mpsc::unbounded();
        tokio::spawn(async move {
            let mut st = State::default();
            // Gemini usage is cumulative per chunk: report only the last one.
            let mut last_usage = None;
            while let Some(item) = sse.next().await {
                let out = match item {
                    Ok(ev) => match serde_json::from_str::<Value>(&ev.data) {
                        Ok(v) => st.chunk(&v),
                        Err(_) => vec![],
                    },
                    Err(e) => vec![Err(e)],
                };
                for o in out {
                    if let Ok(Event::Usage { .. }) = &o {
                        last_usage = Some(o);
                        continue;
                    }
                    let failed = o.is_err();
                    if tx.unbounded_send(o).is_err() || failed {
                        return;
                    }
                }
            }
            if let Some(u) = last_usage {
                let _ = tx.unbounded_send(u);
            }
            let _ = tx.unbounded_send(Ok(st.end()));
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

    #[tokio::test]
    async fn function_call_with_signature_roundtrips() {
        let sse = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Looking.\"}]}}]}\n\n\
data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"functionCall\":{\"name\":\"read_file\",\"args\":{\"path\":\"a.rs\"}},\"thoughtSignature\":\"SIG\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":10,\"candidatesTokenCount\":5,\"thoughtsTokenCount\":2}}\n\n";
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1beta/models/gemini-x:streamGenerateContent"))
            .and(header("x-goog-api-key", "k"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream"))
            .mount(&server)
            .await;
        let mut spec = ProviderSpec::from_preset(preset("gemini").unwrap(), Some("k".into()));
        spec.base_url = server.uri();
        let p = Gemini::new(spec, crate::http_client(), None);
        let req = ProviderRequest {
            model: "gemini-x".into(),
            system: "s".into(),
            messages: vec![Message::user_text("hi")],
            tools: vec![ToolSpec {
                name: "read_file".into(),
                description: "d".into(),
                schema: json!({"type":"object","additionalProperties":false,"properties":{}}),
            }],
            max_tokens: 100,
            effort: None,
        };
        assert!(
            p.body(&req)["tools"][0]["functionDeclarations"][0]["parameters"]
                .get("additionalProperties")
                .is_none()
        );
        let ev: Vec<Event> = p
            .stream(req)
            .await
            .unwrap()
            .map(|e| e.unwrap())
            .collect()
            .await;
        assert_eq!(
            ev[0],
            Event::TextDelta {
                text: "Looking.".into()
            }
        );
        let Event::ToolCallStart { extra, .. } = &ev[1] else {
            panic!("{ev:?}")
        };
        assert_eq!(extra.as_ref().unwrap()["thoughtSignature"], "SIG");
        assert!(
            ev.iter()
                .any(|e| matches!(e, Event::Usage { usage } if usage.output == 7))
        );
        assert_eq!(
            ev.last().unwrap(),
            &Event::Stop {
                reason: StopReason::ToolUse
            }
        );

        // Sending it back includes the signature, and the result names the function.
        let contents = to_contents(&[
            Message::assistant(vec![Block::ToolCall {
                id: "call_abc".into(),
                name: "read_file".into(),
                input: json!({"path":"a.rs"}),
                extra: extra.clone(),
            }]),
            Message {
                role: Role::User,
                content: vec![Block::ToolResult {
                    id: "call_abc".into(),
                    output: "x".into(),
                    is_error: false,
                    images: vec![],
                }],
            },
        ]);
        assert_eq!(contents[0]["parts"][0]["thoughtSignature"], "SIG");
        assert!(contents[0]["parts"][0]["functionCall"].get("id").is_none());
        assert_eq!(
            contents[1]["parts"][0]["functionResponse"]["name"],
            "read_file"
        );
    }
}
