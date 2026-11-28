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

/// Context window in tokens, if known.
pub fn context_window(label: &str) -> Option<u64> {
    let (prov, model) = label.split_once(':')?;
    (prov == "anthropic" && model.starts_with("claude-") && model != "claude-haiku-4-5")
        .then_some(1_000_000)
}
