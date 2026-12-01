//! Terminal formatting for computed usage statistics.
pub use tokenwhor_app::stats::{FlexStats, LongestSession, PeakDay, SessionBasis, compute_stats};
use tokenwhor_core::format::{fmt_cost, fmt_tokens};
use tokenwhor_core::types::CostSource;

/// "1d 12h 14m" / "4h 09m" / "38m" — the flex-friendly duration format.
pub fn fmt_duration(ms: f64) -> String {
    if !ms.is_finite() || ms <= 0.0 {
        return "\u{2014}".to_string();
    }
    let mins = (ms / 60_000.0).floor() as i64;
    let d = mins / 1440;
    let h = (mins % 1440) / 60;
    let m = mins % 60;
    let pad2 = |n: i64| format!("{n:02}");
    if d > 0 {
        if h == 0 && m == 0 {
            format!("{d}d")
        } else {
            format!("{d}d {h}h {}m", pad2(m))
        }
    } else if h > 0 {
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h {}m", pad2(m))
        }
    } else {
        format!("{m}m")
    }
}

pub(crate) fn cost_text(cost: Option<f64>, floor: bool) -> String {
    match cost {
        Some(value) if value.is_finite() => {
            let suffix = if floor { "+" } else { "" };
            format!("{}{suffix}", fmt_cost(Some(value)))
        }
        _ => "unpriced".into(),
    }
}

pub(crate) fn cost_basis(source: CostSource, cost: Option<f64>) -> &'static str {
    if cost.is_none() {
        return "—";
    }
    match source {
        CostSource::Reported => "Reported",
        CostSource::Estimated => "Estimated",
        CostSource::Assumed => "Assumed",
        CostSource::Unknown => "Unknown",
    }
}

/// One-line card caption with the token total, streak and usage cost.
pub fn flex_caption(s: &FlexStats, cost_is_floor: bool) -> String {
    let mut bits = vec![format!("{} tokens", fmt_tokens(s.total_tokens as f64))];
    bits.push(if s.current_streak > 0 {
        format!("{}d streak", s.current_streak)
    } else {
        "streak broken".to_string()
    });
    let cost = cost_text(s.total_cost_usd, cost_is_floor);
    bits.push(format!("{cost} usage cost"));
    bits.join(" \u{b7} ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_history_caption_includes_zero_cost() {
        let agg = tokenwhor_core::aggregate::aggregate(&[]);
        let stats = compute_stats(&agg, &[], 0);
        // `accVal` of a pristine cost accumulator is 0, not null (TS
        // aggregate.ts:173) — so even an empty history captions "$0.00"
        assert_eq!(
            flex_caption(&stats, false),
            "0 tokens · streak broken · $0.00 usage cost"
        );
    }

    #[test]
    fn duration_formatting_matches_the_ts_shapes() {
        assert_eq!(fmt_duration(0.0), "\u{2014}");
        assert_eq!(fmt_duration(38.0 * 60_000.0), "38m");
        assert_eq!(fmt_duration((4 * 60 + 9) as f64 * 60_000.0), "4h 09m");
        assert_eq!(fmt_duration(4.0 * 3_600_000.0), "4h");
        assert_eq!(
            fmt_duration((36_i64 * 60 + 14) as f64 * 60_000.0),
            "1d 12h 14m"
        );
        assert_eq!(fmt_duration(2.0 * 86_400_000.0), "2d");
    }
}
