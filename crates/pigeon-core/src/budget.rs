//! Token budgets and the usage log.

use crate::provider::Usage;

/// Tokens counted against budgets: input, output and cache writes in full,
/// cache reads at a tenth (they are cheap and fast).
pub fn weighted(u: &Usage) -> u64 {
    u.input + u.output + u.cache_write + u.cache_read / 10
}

/// `2M`, `500k`, `20000` → tokens.
pub fn parse_tokens(s: &str) -> Option<u64> {
    let s = s.trim().to_lowercase().replace(['_', ','], "");
    let (num, mul) = match s.chars().last()? {
        'k' => (&s[..s.len() - 1], 1_000.0),
        'm' => (&s[..s.len() - 1], 1_000_000.0),
        'g' | 'b' => (&s[..s.len() - 1], 1_000_000_000.0),
        _ => (s.as_str(), 1.0),
    };
    let n: f64 = num.trim().parse().ok()?;
    (n >= 0.0).then(|| (n * mul).round() as u64)
}

/// `1.2M`, `350k`, `900`.
pub fn human(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{}k", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Budget {
    /// Tokens one agent (one session) may use.
    pub per_agent: Option<u64>,
    /// Tokens all agents together may use per day.
    pub daily: Option<u64>,
}

/// Where usage is recorded (shared by every Pigeon process on the machine).
pub trait UsageSink: Send + Sync {
    /// Record one model call; returns today's weighted total (all processes).
    fn record(&self, model: &str, session: &str, usage: &Usage) -> u64;
    /// Today's weighted total without recording anything.
    fn today(&self) -> u64;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_weight() {
        assert_eq!(parse_tokens("2M"), Some(2_000_000));
        assert_eq!(parse_tokens("500k"), Some(500_000));
        assert_eq!(parse_tokens("1.5m"), Some(1_500_000));
        assert_eq!(parse_tokens("20_000"), Some(20_000));
        assert_eq!(parse_tokens("lots"), None);
        let u = Usage {
            input: 100,
            output: 50,
            cache_read: 1000,
            cache_write: 10,
        };
        assert_eq!(weighted(&u), 260);
        assert_eq!(human(1_234_567), "1.2M");
    }
}
