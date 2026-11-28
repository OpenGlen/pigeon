//! Model provider adapters. Each converts Pigeon's neutral message model to
//! one API family and turns its streaming response into `pigeon_core::Event`s.

pub mod anthropic;
pub mod gemini;
pub mod http;
pub mod limits;
pub mod models;
pub mod openai_compat;
pub mod presets;
pub mod vision;

use std::sync::Arc;

use anyhow::Result;
use pigeon_core::Provider;

pub use http::Capture;
pub use presets::{Kind, PRESETS, Preset};
pub use reqwest;

/// Everything needed to construct a provider.
#[derive(Clone, Debug)]
pub struct ProviderSpec {
    /// Name the user refers to, e.g. `anthropic`, `ollama`, `my-vllm`.
    pub name: String,
    pub kind: Kind,
    pub base_url: String,
    pub api_key: Option<String>,
    /// OpenAI-compatible only: send `max_completion_tokens` instead of `max_tokens`.
    pub max_completion_tokens: bool,
    /// OpenAI-compatible only: stream when tools are present (some APIs can't).
    pub stream_with_tools: bool,
    /// Override for the models list URL.
    pub models_url: Option<String>,
    /// Extra HTTP headers.
    pub headers: Vec<(String, String)>,
    /// Anthropic only: prompt cache lifetime (`5m` default, or `1h`).
    pub cache_ttl: Option<String>,
}

impl ProviderSpec {
    pub fn from_preset(p: &Preset, api_key: Option<String>) -> Self {
        Self {
            name: p.name.into(),
            kind: p.kind,
            base_url: p.base_url.into(),
            api_key,
            max_completion_tokens: p.max_completion_tokens,
            stream_with_tools: p.stream_with_tools,
            models_url: p.models_url.map(String::from),
            headers: Vec::new(),
            cache_ttl: None,
        }
    }
}

pub fn build(
    spec: ProviderSpec,
    http: reqwest::Client,
    capture: Option<Arc<Capture>>,
) -> Result<Arc<dyn Provider>> {
    Ok(match spec.kind {
        Kind::Anthropic => Arc::new(anthropic::Anthropic::new(spec, http, capture)),
        Kind::OpenAiCompat => Arc::new(openai_compat::OpenAiCompat::new(spec, http, capture)),
        Kind::Gemini => Arc::new(gemini::Gemini::new(spec, http, capture)),
    })
}

/// HTTP client for model APIs: no overall timeout (responses can stream for minutes).
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("pigeon/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(300))
        .build()
        .expect("http client")
}
