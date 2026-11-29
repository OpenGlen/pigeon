//! List prices in USD per million tokens, for cost estimates.
//! Unknown models return `None`; local providers cost nothing.

/// (input, output, cache read) per million tokens.
pub fn price(label: &str) -> Option<(f64, f64, f64)> {
    let (prov, model) = label.split_once(':')?;
    if prov == "ollama" {
        return Some((0.0, 0.0, 0.0));
    }
    if prov != "anthropic" {
        return None;
    }
    Some(match model {
        "claude-opus-5-5" => (4.0, 20.0, 0.2),
        "claude-sonnet-5-5" => (2.0, 10.0, 0.1),
        "claude-haiku-5-5" => (0.1, 0.5, 0.01),
        "claude-fable-5-2" => (8.0, 40.0, 0.2),
        "claude-opus-5" | "claude-opus-4-8" | "claude-opus-4-7" | "claude-opus-4-6" => {
            (5.0, 25.0, 0.5)
        }
        "claude-sonnet-5" => (2.0, 10.0, 0.2),
        "claude-sonnet-4-6" => (3.0, 15.0, 0.3),
        _ => return None,
    })
}

/// Estimated cost in USD of `usage` on the model `label`, if its price is known.
pub fn cost(label: &str, usage: &pigeon_core::Usage) -> Option<f64> {
    let (i, o, c) = price(label)?;
    Some(
        (usage.input as f64 * i
            + usage.output as f64 * o
            + usage.cache_read as f64 * c
            + usage.cache_write as f64 * i * 1.25)
            / 1e6,
    )
}

static WINDOWS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, (u64, bool)>>,
> = std::sync::OnceLock::new();

/// Remember a model's context window once it's been looked up, and whether
/// it's only the default for unknown models.
pub fn remember_window(label: &str, tokens: u64, guessed: bool) {
    WINDOWS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(label.to_string(), (tokens, guessed));
}

/// Whether the remembered window is only the default for unknown models.
pub fn window_guessed(label: &str) -> bool {
    WINDOWS
        .get()
        .and_then(|m| m.lock().unwrap().get(label).copied())
        .is_some_and(|(_, guessed)| guessed)
}

/// Context window in tokens, if known (looked up earlier, or from the table).
pub fn context_window(label: &str) -> Option<u64> {
    if let Some((w, _)) = WINDOWS
        .get()
        .and_then(|m| m.lock().unwrap().get(label).copied())
    {
        return Some(w);
    }
    let (prov, model) = label.split_once(':')?;
    let kind = if prov == "anthropic" {
        pigeon_providers::Kind::Anthropic
    } else if prov == "gemini" {
        pigeon_providers::Kind::Gemini
    } else {
        pigeon_providers::Kind::OpenAiCompat
    };
    pigeon_providers::limits::known_window(kind, model)
}
