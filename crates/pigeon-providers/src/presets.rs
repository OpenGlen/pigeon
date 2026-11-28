#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Anthropic,
    OpenAiCompat,
    Gemini,
}

impl std::str::FromStr for Kind {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Ok(match s {
            "anthropic" => Kind::Anthropic,
            "openai_compat" | "openai-compat" | "openai" => Kind::OpenAiCompat,
            "gemini" | "google" => Kind::Gemini,
            _ => {
                return Err(format!(
                    "unknown provider kind '{s}' (anthropic, openai_compat, gemini)"
                ));
            }
        })
    }
}

#[derive(Clone, Debug)]
pub struct Preset {
    pub name: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    pub base_url: &'static str,
    /// Environment variables checked for the key, in order. Empty: no key needed.
    pub key_env: &'static [&'static str],
    pub max_completion_tokens: bool,
    pub stream_with_tools: bool,
    pub models_url: Option<&'static str>,
    /// Model used when the user picks this provider without naming one.
    pub default_model: Option<&'static str>,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        name: "anthropic",
        label: "Anthropic",
        kind: Kind::Anthropic,
        base_url: "https://api.anthropic.com",
        key_env: &["ANTHROPIC_API_KEY"],
        max_completion_tokens: false,
        stream_with_tools: true,
        models_url: None,
        default_model: Some("claude-opus-5-5"),
    },
    Preset {
        name: "gemini",
        label: "Gemini",
        kind: Kind::Gemini,
        base_url: "https://generativelanguage.googleapis.com",
        key_env: &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        max_completion_tokens: false,
        stream_with_tools: true,
        models_url: None,
        default_model: None,
    },
    Preset {
        name: "openai",
        label: "OpenAI",
        kind: Kind::OpenAiCompat,
        base_url: "https://api.openai.com/v1",
        key_env: &["OPENAI_API_KEY"],
        max_completion_tokens: true,
        stream_with_tools: true,
        models_url: None,
        default_model: None,
    },
    Preset {
        name: "ollama",
        label: "Ollama",
        kind: Kind::OpenAiCompat,
        base_url: "http://localhost:11434/v1",
        key_env: &[],
        max_completion_tokens: false,
        stream_with_tools: true,
        models_url: None,
        default_model: None,
    },
    Preset {
        name: "openrouter",
        label: "OpenRouter",
        kind: Kind::OpenAiCompat,
        base_url: "https://openrouter.ai/api/v1",
        key_env: &["OPENROUTER_API_KEY"],
        max_completion_tokens: false,
        stream_with_tools: true,
        models_url: None,
        default_model: None,
    },
    Preset {
        // Legacy international endpoint, still served. Workspace-specific URLs
        // (https://{WorkspaceId}.{region}.maas.aliyuncs.com/compatible-mode/v1) go in config.
        name: "dashscope",
        label: "DashScope",
        kind: Kind::OpenAiCompat,
        base_url: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        key_env: &["DASHSCOPE_API_KEY"],
        max_completion_tokens: false,
        // DashScope's docs say tools can't be combined with stream=True, but
        // workspace endpoints accept it (verified 2026-11-28). Set
        // `stream_with_tools = false` in config if an endpoint rejects it.
        stream_with_tools: true,
        models_url: None,
        default_model: None,
    },
    Preset {
        name: "opencode-zen",
        label: "OpenCode Zen",
        kind: Kind::OpenAiCompat,
        base_url: "https://opencode.ai/inference/openai/v1",
        key_env: &["OPENCODE_API_KEY"],
        max_completion_tokens: false,
        stream_with_tools: true,
        models_url: Some("https://opencode.ai/inference/v1/models"),
        default_model: None,
    },
];

pub fn preset(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.name == name)
}
