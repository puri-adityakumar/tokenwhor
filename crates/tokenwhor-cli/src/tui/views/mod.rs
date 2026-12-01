//! The view line builders: pure `width -> Vec<Line<'static>>` functions the
//! renderer paints verbatim, so the "no line overflows" guarantee is testable
//! without a terminal (the ratatui shape of the TS `audit:width` harness).
//!
//! Redesign in ratatui, not a port of the Ink tree — but every number, every
//! caveat line and every identity decision comes from the same sources as the
//! TS views: the [`Aggregate`], the harness results, and `lib/identity.ts`.

pub mod charts;
pub mod chrome;
pub(super) mod dashboard;
pub mod flex;
pub mod graphs;
pub mod harnesses;
pub mod health;
pub mod models;
pub mod overview;
pub mod projects;
pub mod providers;
pub mod sessions;

use ratatui::text::{Line, Span};

use tokenwhor_core::aggregate::DayBucket;
use tokenwhor_core::format::{fit, fmt_tokens};

use super::theme::{Role, Theme};

/// the sort cycle (App.tsx `SORTS`). `recent` is the sessions view's default
/// and folds onto `tokens` for models, which has no time column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Recent,
    Tokens,
    Cost,
    Name,
}

pub(crate) const PRICING_NOTE: &str = "Harness-reported costs and API-equivalent estimates";
pub(crate) const FLOOR_NOTE: &str = "+ known floor · unpriced = cost unavailable";

pub(crate) fn pricing_note(theme: &Theme, width: usize) -> Line<'static> {
    Line::styled(fit(PRICING_NOTE, width), theme.style(Role::Muted))
}

/// `82.4%`; with `digits` 0, `87%` and `<1%` (OverviewView.tsx:29)
pub fn pct(part: i64, whole: i64, digits: u32) -> String {
    if !(whole > 0) || part <= 0 {
        return "0%".to_string();
    }
    let p = part as f64 / whole as f64 * 100.0;
    if digits == 0 {
        if p < 1.0 {
            "<1%".to_string()
        } else {
            format!("{}%", tokenwhor_core::format::js_round(p))
        }
    } else if p < 0.1 {
        "<0.1%".to_string()
    } else {
        format!("{:.*}%", digits as usize, p)
    }
}

/// a thin bar: filled `━` over a dotted track, never empty so a small share
/// still shows (OverviewView.tsx:39)
pub fn bar(frac: f64, width: usize, role: Role, theme: &Theme) -> Vec<Span<'static>> {
    if width == 0 {
        return vec![];
    }
    let filled = (frac.clamp(0.0, 1.0) * width as f64).round() as usize;
    let filled = filled.clamp(1, width);
    vec![
        Span::styled("\u{2501}".repeat(filled), theme.style(role)),
        Span::styled(
            "\u{254c}".repeat(width - filled),
            theme.style_of(theme.track_color()),
        ),
    ]
}

/// a horizontal rule (TS `Rail`)
pub fn rail(width: usize, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        "\u{2500}".repeat(width),
        theme.style(Role::Border),
    ))
}

/// section title: colored rail + bold label, dim metric on the right
/// (TS `SectionTitle`)
pub fn section_title(
    title: &str,
    right: Option<&str>,
    width: usize,
    role: Role,
    theme: &Theme,
) -> Line<'static> {
    let mut spans = vec![Span::styled(
        format!("\u{258d} {title}"),
        theme
            .style(role)
            .add_modifier(ratatui::style::Modifier::BOLD),
    )];
    if let Some(right) = right {
        // left + 1 space + right, fitted
        let budget = width.saturating_sub(display_w(title) + 3);
        if budget > 0 {
            let right = tokenwhor_core::format::fit(right, budget);
            let gap = width.saturating_sub(display_w(title) + 2 + display_w(&right));
            spans.push(Span::raw(" ".repeat(gap)));
            spans.push(Span::styled(right, theme.style(Role::Dim)));
        }
    }
    Line::from(spans)
}

/// the caveat every view carries when a reader failed (the ask's law: every
/// surface that shows a total says when it is LOW)
pub fn failed_line(failed: usize, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        format!(
            "\u{26a0} {failed} harness{} failed \u{b7} totals are LOW",
            if failed > 1 { "es" } else { "" }
        ),
        theme.style(Role::Warn),
    ))
}

pub fn display_w(s: &str) -> usize {
    tokenwhor_core::format::display_width(s)
}

/// recent pace: last-7 vs previous-7 (TS `computePace`, Velocity.tsx:23)
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    pub last7: i64,
    pub prev7: i64,
    /// mean tokens per day over the recent window (min(7, days) denominator)
    pub avg7: f64,
    pub peak: i64,
}

pub fn compute_pace(days: &[DayBucket]) -> Pace {
    let totals: Vec<i64> = days.iter().map(|d| d.total).collect();
    let len = totals.len();
    let last7: i64 = totals[len.saturating_sub(7)..].iter().sum();
    let prev7: i64 = totals[len.saturating_sub(14)..len.saturating_sub(7)]
        .iter()
        .sum();
    let avg7 = last7 as f64 / 7.min(len.max(1)).max(1) as f64;
    let peak = totals.iter().copied().max().unwrap_or(0);
    Pace {
        last7,
        prev7,
        avg7,
        peak,
    }
}

/// a day's label + bar + total, one row (the ratatui take on the daily-burn
/// chart: a ledger, not a stacked plot — the stacked plot is the graphs view's
/// job once it lands)
pub fn day_row(day: &DayBucket, max: i64, bar_w: usize, theme: &Theme) -> Line<'static> {
    let intensity = if max > 0 {
        day.total as f64 / max as f64
    } else {
        0.0
    };
    let step = tokenwhor_core::format::js_round(intensity * 5.0).clamp(0, 5) as usize;
    let label = tokenwhor_core::format::day_label(&day.day, 6);
    let mut spans = vec![
        Span::styled(label, theme.style(Role::Muted)),
        Span::raw(" "),
    ];
    spans.extend(bar(intensity, bar_w, Role::Ramp(step), theme));
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        tokenwhor_core::format::pad_start_to(&fmt_tokens(day.total as f64), 6),
        theme.style(Role::Fg),
    ));
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::theme::Theme;

    fn t() -> Theme {
        Theme::new("champagne-dark", 3)
    }

    #[test]
    fn pct_matches_the_ts_helper() {
        assert_eq!(pct(0, 100, 1), "0%");
        assert_eq!(pct(10, 0, 1), "0%");
        assert_eq!(pct(50, 100, 1), "50.0%");
        assert_eq!(pct(50, 100, 0), "50%");
        assert_eq!(pct(1, 1000, 0), "<1%");
        assert_eq!(pct(1, 10000, 1), "<0.1%");
    }

    #[test]
    fn bar_is_never_empty_and_never_overflows() {
        let theme = t();
        for width in 1..=40 {
            for frac in [0.0f64, 0.001, 0.5, 0.999, 1.0] {
                let spans = bar(frac, width, Role::Accent, &theme);
                let total: usize = spans.iter().map(|s| display_w(s.content.as_ref())).sum();
                assert_eq!(total, width, "frac {frac} width {width}");
            }
        }
        assert!(bar(0.5, 0, Role::Accent, &theme).is_empty());
        // a small share still shows one filled column
        assert_eq!(bar(0.001, 10, Role::Accent, &theme)[0].content, "\u{2501}");
    }

    #[test]
    fn compute_pace_matches_the_ts_math() {
        let day = |total: i64| DayBucket {
            day: "2026-01-01".into(),
            tokens: tokenwhor_core::types::empty_tokens(),
            total,
            cost_usd: None,
            sessions: 1,
            by_harness: Default::default(),
            exact: true,
        };
        let days: Vec<DayBucket> = (1..=14).map(|i| day(i * 100)).collect();
        let pace = compute_pace(&days);
        assert_eq!(
            pace.last7,
            8 * 100 + 9 * 100 + 1000 + 1100 + 1200 + 1300 + 1400
        );
        assert_eq!(pace.prev7, 100 + 200 + 300 + 400 + 500 + 600 + 700);
        assert_eq!(pace.peak, 1400);
        assert!((pace.avg7 - pace.last7 as f64 / 7.0).abs() < 1e-9);
        // a short series divides by its own length, like `min(7, totals.length)`
        let short: Vec<DayBucket> = vec![day(300), day(100)];
        let pace = compute_pace(&short);
        assert_eq!(pace.last7, 400);
        assert_eq!(pace.prev7, 0);
        assert!((pace.avg7 - 200.0).abs() < 1e-9);
    }

    #[test]
    fn the_failed_line_says_totals_are_low() {
        let theme = t();
        assert_eq!(
            failed_line(2, &theme).spans[0].content,
            "\u{26a0} 2 harnesses failed \u{b7} totals are LOW"
        );
        assert_eq!(
            failed_line(1, &theme).spans[0].content,
            "\u{26a0} 1 harness failed \u{b7} totals are LOW"
        );
    }
}
