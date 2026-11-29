//! Text and levels for the session stats (the context meter and its popover). The code has no
//! GPUI types.

/// How full the context is. The meter takes its color from the level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterLevel {
    Ok,
    Warn,
    Full,
}

/// The level of a context use in percent. 70 % warns and 90 % is full.
pub fn meter_level(percent: f64) -> MeterLevel {
    if percent >= 90.0 {
        MeterLevel::Full
    } else if percent >= 70.0 {
        MeterLevel::Warn
    } else {
        MeterLevel::Ok
    }
}

/// "42%" or "unknown" (pi does not know the use, for example after a compaction).
pub fn percent_label(percent: Option<f64>) -> String {
    match percent {
        Some(p) => format!("{:.0}%", p.clamp(0.0, 100.0)),
        None => "unknown".to_owned(),
    }
}

/// A token count: `950`, `12.3k`, `1.2M`.
pub fn tokens_label(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1_000.0),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

/// A cost in US dollars. Small costs keep four digits.
pub fn cost_label(cost: f64) -> String {
    if cost < 1.0 {
        format!("${cost:.4}")
    } else {
        format!("${cost:.2}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_the_percent() {
        assert_eq!(meter_level(0.0), MeterLevel::Ok);
        assert_eq!(meter_level(69.9), MeterLevel::Ok);
        assert_eq!(meter_level(70.0), MeterLevel::Warn);
        assert_eq!(meter_level(90.0), MeterLevel::Full);
    }

    #[test]
    fn labels_are_short() {
        assert_eq!(percent_label(Some(41.6)), "42%");
        assert_eq!(percent_label(Some(140.0)), "100%");
        assert_eq!(percent_label(None), "unknown");
        assert_eq!(tokens_label(950), "950");
        assert_eq!(tokens_label(12_345), "12.3k");
        assert_eq!(tokens_label(1_200_000), "1.2M");
        assert_eq!(cost_label(0.0123), "$0.0123");
        assert_eq!(cost_label(12.5), "$12.50");
    }
}
