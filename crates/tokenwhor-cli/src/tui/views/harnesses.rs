//! The harnesses view — the ratatui redesign of `HarnessCards.tsx` (five rows
//! per card and no box), plus the detection-status list the README describes
//! this view by ("detection status + data paths"): a harness that FAILED to
//! read has no card, and this view is where its status must be visible.

use ratatui::text::{Line, Span};

use tokenwhor_core::aggregate::Aggregate;
use tokenwhor_core::format::{fit, fmt_cost, fmt_tokens, pad_end_to};
use tokenwhor_core::types::HarnessResult;

use super::{display_w, failed_line, section_title};
use crate::tui::identity::{
    harness_abbr, harness_glyph, harness_role, harness_steps, provider_label, provider_mark,
    short_model, spark_string,
};
use crate::tui::theme::{Role, Theme};

/// how many cards fit per row at this width (TS `cardsPerRow(width, 40)`)
fn cards_per_row(width: usize, min_card: usize) -> usize {
    ((width + 1) / (min_card + 1)).max(1)
}

fn card_width_for(width: usize, per_row: usize) -> usize {
    (width.saturating_sub(per_row.saturating_sub(1))) / per_row.max(1)
}

/// a card line guaranteed to fit `card_w`: content, then padding, all measured
fn fixed_row(spans: Vec<Span<'static>>, card_w: usize) -> Line<'static> {
    let mut spans = spans;
    let used: usize = spans.iter().map(|s| display_w(s.content.as_ref())).sum();
    if used > card_w && !spans.is_empty() {
        // safety net: hard-fit the last span so the row can never overflow
        let last = spans.pop().unwrap();
        let head: usize = spans.iter().map(|s| display_w(s.content.as_ref())).sum();
        let room = card_w.saturating_sub(head);
        spans.push(Span::styled(fit(last.content.as_ref(), room), last.style));
    }
    let used2: usize = spans.iter().map(|s| display_w(s.content.as_ref())).sum();
    if used2 < card_w {
        spans.push(Span::raw(" ".repeat(card_w - used2)));
    }
    Line::from(spans)
}

/// upstream split as ONE line: top three `mark name share%` joined, rest as a
/// count (HarnessCards.tsx:34)
fn upstream_line(
    upstreams: &[tokenwhor_core::aggregate::ProviderTotal],
    total: i64,
    card_w: usize,
    theme: &Theme,
) -> Line<'static> {
    let mut sorted: Vec<&tokenwhor_core::aggregate::ProviderTotal> = upstreams.iter().collect();
    sorted.sort_by_key(|u| std::cmp::Reverse(u.total));
    if sorted.is_empty() {
        return Line::from(Span::styled(
            "upstream unattributed",
            theme.style(Role::Dim),
        ));
    }
    let shown: Vec<&&tokenwhor_core::aggregate::ProviderTotal> = sorted.iter().take(3).collect();
    let rest = sorted.len() - shown.len();
    let mut spans: Vec<Span> = Vec::new();
    for (ui, u) in shown.iter().enumerate() {
        let share = if total > 0 {
            (u.total as f64 / total as f64 * 100.0).round() as i64
        } else {
            0
        };
        // rank over the SLICES DRAWN (top 3, biggest first)
        let role = crate::tui::theme::Role::Rank(ui, shown.len());
        if ui > 0 {
            spans.push(Span::styled(" \u{b7} ", theme.style(Role::Dim)));
        }
        spans.push(Span::styled(provider_mark(&u.provider), theme.style(role)));
        spans.push(Span::styled(
            format!(" {} {}%", provider_label(&u.provider), share),
            theme.style(Role::Muted),
        ));
    }
    if rest > 0 {
        spans.push(Span::styled(
            format!(" \u{b7} +{rest}"),
            theme.style(Role::Dim),
        ));
    }
    // fitRuns: hard-fit to the card body
    let body = card_w.saturating_sub(2);
    let used: usize = spans.iter().map(|s| display_w(s.content.as_ref())).sum();
    if used > body {
        spans = vec![Span::styled(
            fit(
                &spans.iter().map(|s| s.content.clone()).collect::<String>(),
                body,
            ),
            theme.style(Role::Dim),
        )];
    }
    Line::from(spans)
}

/// the per-harness card: five rows, no box (HarnessCards.tsx:22)
fn card_lines(
    theme: &Theme,
    agg: &Aggregate,
    h: &HarnessResult,
    total: i64,
    card_w: usize,
    color: Role,
) -> Vec<Line<'static>> {
    let models = agg.by_harness_model.get(&h.id);
    let upstreams = agg
        .by_harness_provider
        .get(&h.id)
        .map(|v| v.as_slice())
        .unwrap_or(&[]);
    let favorite = models.and_then(|ms| tokenwhor_core::aggregate::favorite_of(ms));
    let indent = Span::raw("  ");

    // 1 · identity rail + meta — exact-width padding, same contract as the
    // panel engine: every width comes from displayWidth of the text emitted
    let rail_text = format!("\u{258d} {} {}", harness_glyph(&h.id), h.name);
    let session_count = agg.by_harness.get(&h.id).map(|b| b.sessions).unwrap_or(0);
    let meta_right = format!(
        "{} \u{b7} {} sess{}",
        harness_abbr(&h.id),
        session_count,
        if upstreams.len() > 1 {
            format!(" \u{b7} {} up", upstreams.len())
        } else {
            String::new()
        }
    );
    let right_w = display_w(&meta_right);
    let rail_fit = fit(&rail_text, 8.max(card_w.saturating_sub(2 + right_w + 1)));
    let line1 = vec![
        indent.clone(),
        Span::styled(rail_fit.clone(), theme.style(color)),
        Span::raw(
            " ".repeat(
                card_w
                    .saturating_sub(2 + display_w(&rail_fit) + right_w)
                    .max(1),
            ),
        ),
        Span::styled(meta_right, theme.style(Role::Dim)),
    ];

    // 2 · tokens, cost, models, share of all — one fact line
    let share = (total as f64 / agg.grand_total.max(1) as f64 * 100.0).round() as i64;
    let cost_plus = agg
        .by_harness
        .get(&h.id)
        .map(|b| b.cost_has_unknown && b.cost_usd.is_some())
        .unwrap_or(false);
    let line2 = vec![
        indent.clone(),
        Span::styled(fmt_tokens(total as f64), theme.style(color)),
        Span::styled(" \u{b7} ", theme.style(Role::Dim)),
        Span::styled(
            fmt_cost(agg.by_harness.get(&h.id).and_then(|b| b.cost_usd)),
            theme.style(Role::Fg),
        ),
        Span::styled(if cost_plus { "+" } else { "" }, theme.style(Role::Warn)),
        Span::styled(
            format!(
                " \u{b7} {} models \u{b7} {}% of all",
                models.map(|ms| ms.len()).unwrap_or(0),
                share
            ),
            theme.style(Role::Dim),
        ),
    ];

    // 3 · sparkline, last 24 active days (TS `harnessSeries`: one value per
    // calendar day in the rollup, zero where this harness was quiet)
    let day_w = card_w.saturating_sub(4).max(1);
    let values: Vec<i64> = agg
        .by_day
        .iter()
        .rev()
        .take(day_w)
        .rev()
        .map(|d| d.by_harness.get(&h.id).copied().unwrap_or(0))
        .collect();
    let spark = spark_string(&values);
    let max = values.iter().copied().max().unwrap_or(0).max(1);
    let mut line3 = vec![indent.clone()];
    for (i, ch) in spark.chars().enumerate() {
        // per-column intensity colour, like `sparkLine` with an intensity ramp
        let v = values.get(i).copied().unwrap_or(0);
        let step =
            tokenwhor_core::format::js_round(v as f64 / max as f64 * 5.0).clamp(0, 5) as usize;
        line3.push(Span::styled(ch.to_string(), theme.style(Role::Ramp(step))));
    }
    if spark.is_empty() {
        line3.push(Span::styled("\u{2014}", theme.style(Role::Dim)));
    }

    // 4 · favorite model — the headline: WHICH model ate this harness's tokens
    let line4 = match &favorite {
        Some(f) => vec![
            indent.clone(),
            Span::styled("\u{2605} ", theme.style(Role::Accent)),
            Span::styled(short_model(&f.model), theme.style(Role::Fg)),
            Span::styled(
                format!(" {}%", (f.share * 100.0).round() as i64),
                theme.style(Role::Warn),
            ),
        ],
        None => vec![
            indent.clone(),
            Span::styled("no per-model breakdown", theme.style(Role::Dim)),
        ],
    };

    // 5 · upstream split, one line
    let mut line5 = vec![indent];
    line5.extend(upstream_line(upstreams, total, card_w, theme).spans);

    vec![
        fixed_row(line1, card_w),
        fixed_row(line2, card_w),
        fixed_row(line3, card_w),
        fixed_row(line4, card_w),
        fixed_row(line5, card_w),
    ]
}

/// detection status for a harness that has no card (the README's "detection
/// status + data paths" — a failed reader must be visible somewhere honest)
fn detection_line(
    h: &HarnessResult,
    agg: &Aggregate,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    let status = if let Some(err) = &h.error {
        (format!("failed: {}", fit(err, 40)), Role::Warn)
    } else if h.installed {
        (String::from("installed, no usage yet"), Role::Muted)
    } else {
        (String::from("not installed"), Role::Dim)
    };
    let tokens = agg
        .by_harness
        .get(&h.id)
        .map(|b| fmt_tokens(b.total as f64))
        .unwrap_or_else(|| "\u{2014}".to_string());
    let status_w = (width / 3).clamp(12, 44);
    let detail_w = width.saturating_sub(23 + status_w + 1);
    let spans: Vec<Span<'static>> = vec![
        Span::styled(harness_glyph(&h.id), theme.style(Role::Dim)),
        Span::styled(
            pad_end_to(&format!(" {}", h.name), 22),
            theme.style(Role::Fg),
        ),
        Span::styled(pad_end_to(&status.0, status_w), theme.style(status.1)),
        Span::styled(
            fit(&format!("{} \u{b7} {}", tokens, h.data_path), detail_w),
            theme.style(Role::Dim),
        ),
    ];
    Line::from(spans)
}

/// build the harnesses view for `width` display columns
pub fn harnesses_lines(
    theme: &Theme,
    agg: &Aggregate,
    harnesses: &[HarnessResult],
    failed: usize,
    width: usize,
) -> Vec<Line<'static>> {
    let mut out: Vec<Line> = Vec::new();
    let mut active: Vec<&HarnessResult> = harnesses
        .iter()
        .filter(|h| agg.by_harness.get(&h.id).map(|b| b.sessions).unwrap_or(0) > 0)
        .collect();
    active.sort_by_key(|h| {
        std::cmp::Reverse(agg.by_harness.get(&h.id).map(|x| x.total).unwrap_or(0))
    });

    out.push(section_title(
        "harnesses",
        Some(&format!(
            "{} active \u{b7} favorite model shown per harness",
            active.len()
        )),
        width,
        Role::Accent,
        theme,
    ));
    let failed = failed.max(harnesses.iter().filter(|h| h.error.is_some()).count());
    if failed > 0 {
        out.push(failed_line(failed, theme));
    }

    if !active.is_empty() && width >= 24 {
        let per_row = cards_per_row(width, 40);
        let card_w = card_width_for(width, per_row);
        let ids: Vec<tokenwhor_core::types::HarnessId> =
            active.iter().map(|h| h.id.clone()).collect();
        let weights: Vec<i64> = active
            .iter()
            .map(|h| agg.by_harness.get(&h.id).map(|x| x.total).unwrap_or(0))
            .collect();
        let steps = harness_steps(&ids, &weights);

        let cards: Vec<Vec<Line>> = active
            .iter()
            .map(|h| {
                let total = agg.by_harness.get(&h.id).map(|x| x.total).unwrap_or(0);
                let color = harness_role(steps.get(h.id.as_str()).copied());
                card_lines(theme, agg, h, total, card_w, color)
            })
            .collect();

        // zip the card rows side by side; one blank row between card rows, so a
        // card block is 6 rows including air. Card width already accounts for
        // the 1-column gap (cardWidthFor with gap=1), so the spacer is one space.
        let mut idx = 0;
        while idx < cards.len() {
            let group: &[Vec<Line>] = &cards[idx..(idx + per_row).min(cards.len())];
            let height = group.iter().map(|c| c.len()).max().unwrap_or(0);
            for r in 0..height {
                let mut spans: Vec<Span> = Vec::new();
                for (ci, card) in group.iter().enumerate() {
                    match card.get(r) {
                        Some(line) => spans.extend(line.spans.clone()),
                        None => spans.push(Span::raw(" ".repeat(card_w))),
                    }
                    if ci < group.len() - 1 {
                        spans.push(Span::raw(" "));
                    }
                }
                out.push(Line::from(spans));
            }
            idx += per_row;
            if idx < cards.len() {
                out.push(Line::from(""));
            }
        }
        out.push(Line::from(Span::styled(
            fit(
                &format!(
                    "sparkline covers the last 24 active days \u{b7} \u{2605} is each harness's favorite model \u{b7} \u{25cf} marks an upstream \u{b7} {} models tracked",
                    agg.by_model.len()
                ),
                width,
            ),
            theme.style(Role::Dim),
        )));
    } else if active.is_empty() {
        out.push(Line::from(Span::styled(
            "no harness has recorded usage in this range",
            theme.style(Role::Dim),
        )));
    }

    // the non-active harnesses: detection status + data path (README, "Views")
    let inactive: Vec<&HarnessResult> = harnesses
        .iter()
        .filter(|h| agg.by_harness.get(&h.id).map(|b| b.sessions).unwrap_or(0) == 0)
        .collect();
    if !inactive.is_empty() && width >= 24 {
        out.push(Line::from(""));
        out.push(section_title(
            "detection",
            Some("readers with no usage in this range"),
            width,
            Role::Muted,
            theme,
        ));
        for h in &inactive {
            out.push(detection_line(h, agg, width, theme));
        }
    }
    out
}
