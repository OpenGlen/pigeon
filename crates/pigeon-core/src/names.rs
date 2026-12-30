//! Names people read, shared by the desktop app and the TUI.

/// A model id as people write it: `qwen3.8-omni-flash` → "Qwen3.8 Omni Flash",
/// `claude-opus-5-5` → "Claude Opus 5.5", `gemma4:e2b` → "Gemma4 E2B",
/// `hf.co/x/Spark-X2.6-4B-GGUF:Q4_K_M` → "Spark X2.6 4B (Q4_K_M)".
pub fn model_title(id: &str) -> String {
    let name = id.rsplit('/').next().unwrap_or(id);
    let (base, tag) = match name.split_once(':') {
        Some((b, t)) => (b, Some(t)),
        None => (name, None),
    };
    // "4B", "E2B", "1.5B", "30B"
    let size = |s: &str| {
        s.strip_suffix('B')
            .map(|n| n.strip_prefix('E').unwrap_or(n))
            .is_some_and(|n| {
                n.chars().next().is_some_and(|c| c.is_ascii_digit())
                    && n.chars().all(|c| c.is_ascii_digit() || c == '.')
            })
    };
    let number = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    let parts: Vec<&str> = base
        .split(['-', '_'])
        .filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("gguf"))
        .collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        let p = parts[i];
        let small = |k: usize| parts.get(k).is_some_and(|s| number(s) && s.len() <= 2);
        if number(p) && p.len() == 4 && small(i + 1) && small(i + 2) {
            out.push(format!("({p}-{}-{})", parts[i + 1], parts[i + 2]));
            i += 3;
            continue;
        }
        if number(p) && p.len() == 1 && parts.get(i + 1).is_some_and(|s| number(s) && s.len() == 1)
        {
            out.push(format!("{p}.{}", parts[i + 1]));
            i += 2;
            continue;
        }
        out.push(match p.to_lowercase().as_str() {
            l @ ("gpt" | "vl" | "tts" | "asr" | "ocr" | "mt" | "glm" | "oss") => l.to_uppercase(),
            "deepseek" => "DeepSeek".into(),
            l if size(&l.to_uppercase()) => l.to_uppercase(),
            _ => {
                let mut c = p.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            }
        });
        i += 1;
    }
    if let Some(t) = tag.filter(|t| *t != "latest") {
        let up = t.to_uppercase();
        out.push(if size(&up) { up } else { format!("({up})") });
    }
    out.join(" ")
}

/// The readable name of a `provider:model` setting.
pub fn model_name(full: &str) -> String {
    model_title(full.split_once(':').map_or(full, |(_, m)| m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_titles() {
        for (id, want) in [
            ("qwen3.8-omni-flash", "Qwen3.8 Omni Flash"),
            ("claude-opus-5-5", "Claude Opus 5.5"),
            ("claude-sonnet-5", "Claude Sonnet 5"),
            ("gpt-4o-mini", "GPT 4o Mini"),
            ("gemma4:e2b", "Gemma4 E2B"),
            (
                "spark-x2.6-4b-abliterated:q4_k_m",
                "Spark X2.6 4B Abliterated (Q4_K_M)",
            ),
            (
                "hf.co/a/Spark-X2.6-4B-abliterated-GGUF:Q4_K_M",
                "Spark X2.6 4B Abliterated (Q4_K_M)",
            ),
            ("huihui_ai/qwen3.5-abliterated:2b", "Qwen3.5 Abliterated 2B"),
            ("glm-ocr:latest", "GLM OCR"),
            ("llava:latest", "Llava"),
            ("anthropic/claude-sonnet-5", "Claude Sonnet 5"),
            ("qwen3-vl-plus-2025-12-19", "Qwen3 VL Plus (2025-12-19)"),
            ("qwen-plus", "Qwen Plus"),
        ] {
            assert_eq!(model_title(id), want, "{id}");
        }
    }
}
