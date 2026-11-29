//! How many tokens a model takes in (its context window).

use serde_json::{Value, json};

use crate::{Kind, ProviderSpec};

/// What we know from the model's name; `None` when unknown.
pub fn known_window(kind: Kind, model: &str) -> Option<u64> {
    let m = model.to_lowercase();
    let has = |s: &str| m.contains(s);
    if kind == Kind::Anthropic || has("claude") {
        // Current Claude models take 1M tokens; Haiku 4.5 and older 200k.
        return Some(
            if has("haiku-4-5")
                || has("claude-3")
                || has("sonnet-4-5")
                || has("opus-4-5")
                || has("opus-4-1")
            {
                200_000
            } else {
                1_000_000
            },
        );
    }
    if kind == Kind::Gemini || has("gemini") {
        return Some(1_000_000);
    }
    Some(match () {
        _ if has("gpt-4.1") => 1_000_000,
        // Alibaba's docs give 1M for this one; other omni models aren't documented.
        _ if has("qwen3.8-omni-flash") && !has("realtime") => 1_000_000,
        _ if has("gpt-5") => 400_000,
        _ if has("gpt-4o") || has("o3") || has("o4") => 128_000,
        _ if has("qwen-long")
            || has("qwen-turbo")
            || has("qwen-plus")
            || has("qwen-flash")
            || has("qwen3-coder") =>
        {
            1_000_000
        }
        _ if has("qwen-max") || has("qwen3-max") => 256_000,
        _ if has("deepseek") => 128_000,
        _ if has("kimi") => 256_000,
        _ if has("glm-4") || has("glm-5") => 200_000,
        _ if has("llama-4") || has("llama4") => 1_000_000,
        _ if has("mistral-large") || has("codestral") => 256_000,
        _ => return None,
    })
}

fn num(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())
}

/// Ask the provider. Ollama: the server's context size for this model (what it
/// really accepts), else the model's maximum. Gemini: `inputTokenLimit`.
/// OpenAI-style lists (OpenRouter and others): `context_length` / `max_input_tokens`.
pub async fn probe_window(spec: &ProviderSpec, model: &str, http: &reqwest::Client) -> Option<u64> {
    let base = spec.base_url.trim_end_matches('/');
    let timeout = std::time::Duration::from_secs(5);
    let key = spec.api_key.clone().unwrap_or_default();
    if spec.name == "ollama" || base.contains(":11434") {
        let root = base.trim_end_matches("/v1");
        let v: Value = http
            .post(format!("{root}/api/show"))
            .json(&json!({"model": model}))
            .timeout(timeout)
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        // `num_ctx` set in the model's parameters wins; otherwise Ollama's default.
        let params = v["parameters"].as_str().unwrap_or("");
        let num_ctx = params.lines().find_map(|l| {
            let mut it = l.split_whitespace();
            (it.next()? == "num_ctx")
                .then(|| it.next()?.parse::<u64>().ok())
                .flatten()
        });
        let max = v["model_info"].as_object().and_then(|o| {
            o.iter()
                .find(|(k, _)| k.ends_with(".context_length"))
                .and_then(|(_, v)| num(v))
        });
        let server = num_ctx.unwrap_or_else(|| {
            std::env::var("OLLAMA_CONTEXT_LENGTH")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(4096)
        });
        return Some(match max {
            Some(m) => m.min(server),
            None => server,
        });
    }
    match spec.kind {
        Kind::Gemini => {
            let v: Value = http
                .get(format!("{base}/v1beta/models/{model}"))
                .header("x-goog-api-key", &key)
                .timeout(timeout)
                .send()
                .await
                .ok()?
                .json()
                .await
                .ok()?;
            num(&v["inputTokenLimit"])
        }
        Kind::OpenAiCompat => {
            let url = spec
                .models_url
                .clone()
                .unwrap_or_else(|| format!("{base}/models"));
            let mut r = http.get(url).timeout(timeout);
            if !key.is_empty() {
                r = r.bearer_auth(&key);
            }
            let v: Value = r.send().await.ok()?.json().await.ok()?;
            let m = v["data"].as_array()?.iter().find(|m| m["id"] == model)?;
            num(&m["context_length"])
                .or_else(|| num(&m["max_input_tokens"]))
                .or_else(|| num(&m["top_provider"]["context_length"]))
                .or_else(|| num(&m["context_window"]))
        }
        Kind::Anthropic => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table() {
        assert_eq!(
            known_window(Kind::Anthropic, "claude-opus-5-5"),
            Some(1_000_000)
        );
        assert_eq!(
            known_window(Kind::Anthropic, "claude-haiku-4-5"),
            Some(200_000)
        );
        assert_eq!(
            known_window(Kind::OpenAiCompat, "gpt-4o-mini"),
            Some(128_000)
        );
        assert_eq!(
            known_window(Kind::OpenAiCompat, "qwen-plus"),
            Some(1_000_000)
        );
        assert_eq!(
            known_window(Kind::OpenAiCompat, "anthropic/claude-sonnet-5"),
            Some(1_000_000)
        );
        assert_eq!(
            known_window(Kind::OpenAiCompat, "qwen3.8-omni-flash"),
            Some(1_000_000)
        );
        assert_eq!(
            known_window(Kind::OpenAiCompat, "qwen3.8-omni-flash-realtime"),
            None
        );
        assert_eq!(known_window(Kind::OpenAiCompat, "mystery-7b"), None);
    }
}
