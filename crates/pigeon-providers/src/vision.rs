//! Which models read images.

use serde_json::{Value, json};

use crate::{Kind, ProviderSpec};

/// What we know from the model's name; `None` when unknown.
pub fn known(kind: Kind, model: &str) -> Option<bool> {
    match kind {
        // Every current Claude and Gemini model reads images.
        Kind::Anthropic | Kind::Gemini => return Some(true),
        Kind::OpenAiCompat => {}
    }
    let m = model.to_lowercase();
    // `vendor/model` ids (OpenRouter) and tags (`llava:13b`): match on the whole id.
    let has = |s: &str| m.contains(s);
    let word = |s: &str| {
        m.split(|c: char| !c.is_ascii_alphanumeric() && c != '.')
            .any(|w| w == s)
    };
    let yes = has("claude")
        || has("gemini")
        || has("gpt-4o")
        || has("gpt-4.1")
        || has("gpt-5")
        || has("chatgpt-4o")
        || m.split('/')
            .next_back()
            .is_some_and(|n| n.starts_with("o3") || n.starts_with("o4") || n == "o1")
        || has("vision")
        || has("llava")
        || has("pixtral")
        || has("moondream")
        || has("minicpm-v")
        || has("omni")
        || has("qwen2.5vl")
        || has("qwen2.5-vl")
        || has("qwen3-vl")
        || has("qvq")
        || has("llama4")
        || has("llama-4")
        || has("gemma3")
        || has("gemma-3")
        || has("gemma4")
        || has("gemma-4")
        || has("grok-4")
        || word("vl");
    if yes {
        return Some(true);
    }
    // Families known to be text-only.
    let no = has("deepseek")
        || has("qwen-plus")
        || has("qwen-max")
        || has("qwen-turbo")
        || has("coder")
        || has("gpt-3.5")
        || has("o1-mini")
        || has("o3-mini");
    if no { Some(false) } else { None }
}

/// Ask an Ollama server whether the model has the `vision` capability.
pub async fn probe(spec: &ProviderSpec, model: &str, http: &reqwest::Client) -> Option<bool> {
    let base = spec.base_url.trim_end_matches('/');
    let looks_ollama = spec.name == "ollama" || base.contains(":11434");
    if !looks_ollama {
        return None;
    }
    let root = base.trim_end_matches("/v1");
    let resp = http
        .post(format!("{root}/api/show"))
        .json(&json!({"model": model}))
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .ok()?;
    let v: Value = resp.json().await.ok()?;
    let caps = v["capabilities"].as_array()?;
    Some(caps.iter().any(|c| c == "vision"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table() {
        assert_eq!(known(Kind::Anthropic, "claude-opus-5-5"), Some(true));
        assert_eq!(known(Kind::OpenAiCompat, "gpt-4o-mini"), Some(true));
        assert_eq!(known(Kind::OpenAiCompat, "qwen3-vl-plus"), Some(true));
        assert_eq!(known(Kind::OpenAiCompat, "qwen-vl-max"), Some(true));
        assert_eq!(
            known(Kind::OpenAiCompat, "anthropic/claude-sonnet-5"),
            Some(true)
        );
        assert_eq!(known(Kind::OpenAiCompat, "llava:13b"), Some(true));
        assert_eq!(known(Kind::OpenAiCompat, "qwen-plus"), Some(false));
        assert_eq!(known(Kind::OpenAiCompat, "qwen2.5-coder:7b"), Some(false));
        assert_eq!(known(Kind::OpenAiCompat, "some-model"), None);
    }
}
