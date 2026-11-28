//! Listing a provider's models for the model picker and `pigeon doctor`.

use anyhow::{Result, bail};
use serde_json::Value;

use crate::{Kind, ProviderSpec};

#[derive(Clone, Debug)]
pub struct ModelInfo {
    pub id: String,
    pub detail: Option<String>,
}

pub async fn list_models(spec: &ProviderSpec, http: &reqwest::Client) -> Result<Vec<ModelInfo>> {
    let base = spec.base_url.trim_end_matches('/');
    let key = spec.api_key.clone().unwrap_or_default();
    let req = match spec.kind {
        Kind::Anthropic => http
            .get(format!("{base}/v1/models?limit=100"))
            .header("x-api-key", &key)
            .header("anthropic-version", "2026-10-21"),
        Kind::Gemini => http
            .get(format!("{base}/v1beta/models?pageSize=200"))
            .header("x-goog-api-key", &key),
        Kind::OpenAiCompat => {
            let url = spec
                .models_url
                .clone()
                .unwrap_or_else(|| format!("{base}/models"));
            let r = http.get(url);
            if key.is_empty() {
                r
            } else {
                r.bearer_auth(&key)
            }
        }
    };
    let resp = req
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await?;
    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        bail!(
            "HTTP {status}: {}",
            crate::http::error_message(status, &text)
        );
    }
    let v: Value = serde_json::from_str(&text)?;
    let mut out = Vec::new();
    match spec.kind {
        Kind::Gemini => {
            for m in v["models"].as_array().into_iter().flatten() {
                let supports = m["supportedGenerationMethods"]
                    .as_array()
                    .map(|a| a.iter().any(|x| x == "generateContent"))
                    .unwrap_or(true);
                if !supports {
                    continue;
                }
                let id = m["name"]
                    .as_str()
                    .unwrap_or("")
                    .trim_start_matches("models/")
                    .to_string();
                let detail = m["inputTokenLimit"]
                    .as_u64()
                    .map(|n| format!("{} context", human(n)));
                out.push(ModelInfo { id, detail });
            }
        }
        _ => {
            for m in v["data"].as_array().into_iter().flatten() {
                let id = m["id"].as_str().unwrap_or("").to_string();
                if id.is_empty() {
                    continue;
                }
                let detail = m["max_input_tokens"]
                    .as_u64()
                    .or_else(|| m["context_length"].as_u64())
                    .map(|n| format!("{} context", human(n)));
                out.push(ModelInfo { id, detail });
            }
        }
    }
    Ok(out)
}

fn human(n: u64) -> String {
    if n >= 1_000_000 {
        // Context sizes are given either in millions (1,000,000) or binary (1,048,576).
        let unit = if n.is_multiple_of(1_048_576) {
            1_048_576.0
        } else {
            1_000_000.0
        };
        let s = format!("{:.1}", n as f64 / unit);
        format!("{}M", s.trim_end_matches(".0"))
    } else if n >= 1000 {
        format!("{}k", n / 1000)
    } else {
        n.to_string()
    }
}
