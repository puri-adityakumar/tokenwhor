//! Range totals, the top harnesses, and recent daily usage.

use ratatui::text::Line;

use tokenwhor_core::aggregate::Aggregate;
use tokenwhor_core::format::{fit, fmt_number, fmt_tokens, pad_end_to};
use tokenwhor_core::types::HarnessResult;

use super::{day_row, failed_line, pct, pricing_note, section_title};
use crate::stats::cost_text;
use crate::tui::theme::{Role, Theme};

const OVERVIEW_ROWS: usize = 5;

pub fn overview_lines(
    theme: &Theme,
    agg: &Aggregate,
    harnesses: &[HarnessResult],
    failed: usize,
    width: usize,
    height: usize,
    selected: usize,
) -> Vec<Line<'static>> {
    let mut out = vec![section_title("Overview", None, width, Role::Accent, theme)];
    let line = |text: String, role| Line::styled(fit(&text, width), theme.style(role));
    if failed > 0 {
        out.push(failed_line(failed, theme));
    }
    out.push(line(
        format!(
            "{} tokens · {} sessions",
            fmt_tokens(agg.grand_total as f64),
            fmt_number(agg.session_count as f64)
        ),
        Role::Fg,
    ));
    let t = &agg.total_tokens;
    out.push(line(
        format!(
            "In {} · Out {} · Cache R {} / W {} · Reasoning {}",
            fmt_tokens(t.input as f64),
            fmt_tokens(t.output as f64),
            fmt_tokens(t.cache_read as f64),
            fmt_tokens(t.cache_write as f64),
            fmt_tokens(t.reasoning as f64)
        ),
        Role::Muted,
    ));
    let cost = cost_text(agg.total_cost_usd, agg.total_cost_has_unknown);
    let qualifier = if agg.total_cost_usd.is_some() && agg.total_cost_has_unknown {
        " (known floor)"
    } else {
        ""
    };
    out.push(line(format!("Usage cost  {cost}{qualifier}"), Role::Fg));
    out.push(pricing_note(theme, width));
    if agg.unpriced_tokens > 0 {
        out.push(line(
            format!(
                "{} tokens unpriced ({})",
                fmt_tokens(agg.unpriced_tokens as f64),
                pct(agg.unpriced_tokens, agg.grand_total, 1)
            ),
            Role::Warn,
        ));
    }

    let mut active: Vec<_> = harnesses
        .iter()
        .filter_map(|h| {
            agg.by_harness
                .get(&h.id)
                .filter(|b| b.sessions > 0)
                .map(|b| (h, b))
        })
        .collect();
    active.sort_by_key(|(_, b)| std::cmp::Reverse(b.total));
    active.truncate(OVERVIEW_ROWS);
    if active.is_empty() {
        out.push(line("No usage in this range".into(), Role::Muted));
        return out;
    }

    out.push(Line::default());
    out.push(section_title(
        "Top harnesses",
        Some("j/k select · ⏎ open"),
        width,
        Role::Accent,
        theme,
    ));
    let selected = selected % active.len();
    for (i, (h, b)) in active.iter().enumerate() {
        let marker = if i == selected { "▸" } else { " " };
        out.push(line(
            format!(
                "{marker} {} {:>8} tokens  {:>6}",
                pad_end_to(&fit(&h.name, 18), 18),
                fmt_tokens(b.total as f64),
                pct(b.total, agg.grand_total, 1)
            ),
            if i == selected {
                Role::Accent
            } else {
                Role::Fg
            },
        ));
    }
    let (h, b) = active[selected];
    out.push(line(
        format!(
            "{} · {} sessions · {}",
            h.name,
            b.sessions,
            cost_text(b.cost_usd, b.cost_has_unknown)
        ),
        Role::Muted,
    ));

    let days = height
        .saturating_sub(out.len() + 2)
        .min(7)
        .min(agg.by_day.len());
    if days > 0 {
        out.push(Line::default());
        out.push(section_title(
            "Daily tokens",
            Some("2 Graphs"),
            width,
            Role::Accent,
            theme,
        ));
        let recent = &agg.by_day[agg.by_day.len() - days..];
        let peak = recent.iter().map(|d| d.total).max().unwrap_or(0);
        for d in recent {
            out.push(day_row(d, peak, width.saturating_sub(15), theme));
        }
    }
    out
}
