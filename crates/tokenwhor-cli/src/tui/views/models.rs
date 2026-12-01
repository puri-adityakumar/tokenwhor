//! Model usage by upstream, with cost basis and reference rates.

use ratatui::text::{Line, Span};

use tokenwhor_app::matched_price;
use tokenwhor_core::aggregate::Aggregate;
use tokenwhor_core::format::{fit, pad_end_to};
use tokenwhor_core::types::CostSource;

use super::charts::{fmt_short, share_meter};
use super::{FLOOR_NOTE, Sort, display_w, failed_line, pricing_note, section_title};
use crate::stats::{cost_basis, cost_text};
use crate::tui::identity::{provider_label, short_model};
use crate::tui::theme::{Role, Theme};

/// rows per page (TS `PAGE`)
pub const PAGE: usize = 18;

fn table_for(width: usize) -> Vec<(&'static str, usize)> {
    let mut cols = vec![("model", 0), ("provider", 16), ("tokens", 8)];
    if width >= 88 {
        cols.extend([("input", 7), ("output", 7), ("cacheR", 7), ("reason", 7)]);
    }
    if width >= 120 {
        cols.insert(5, ("cacheW", 7));
    }
    cols.extend([("cost", 10), ("basis", 10)]);
    let used: usize = cols.iter().map(|(_, w)| w).sum();
    let show_meter = width >= 68 && width >= used + 12 + 10;
    let model = width
        .saturating_sub(used + usize::from(show_meter) * 10)
        .clamp(12, 30);
    cols[0].1 = model;
    if show_meter {
        cols.push(("vs top", width - used - model));
    }
    cols
}

/// build the models view for `width` display columns. `scroll` is the page
/// offset (clamped against the FILTERED rows), `filter` the applied `/`
/// filter (substring on the `provider/model` key), `sort` the cycle state.
pub fn models_lines(
    theme: &Theme,
    agg: &Aggregate,
    failed: usize,
    viewport: (usize, usize),
    scroll: usize,
    filter: &str,
    sort: Sort,
) -> Vec<Line<'static>> {
    let (width, height) = viewport;
    let mut out: Vec<Line> = Vec::new();

    // models that are the favorite of at least one harness get a star
    let fav_keys: std::collections::HashSet<&str> = agg
        .by_harness_model
        .values()
        .filter_map(|models| models.first())
        .map(|m| m.key.as_str())
        .collect();

    let needle = filter.to_lowercase();
    let mut rows: Vec<&tokenwhor_core::aggregate::ModelTotal> = agg
        .by_model
        .iter()
        .filter(|m| needle.is_empty() || m.key.to_lowercase().contains(&needle))
        .collect();
    rows.sort_by(|a, b| match sort {
        Sort::Cost => {
            let bc = b.cost_usd.filter(|c| c.is_finite());
            let ac = a.cost_usd.filter(|c| c.is_finite());
            bc.partial_cmp(&ac).unwrap_or(std::cmp::Ordering::Equal)
        }
        Sort::Name => a.key.cmp(&b.key),
        // 'recent' folds onto 'tokens' for models (App.tsx:264), and tokens is
        // the rollup's own order
        Sort::Tokens | Sort::Recent => b.total.cmp(&a.total).then_with(|| a.model.cmp(&b.model)),
    });

    let sort_label = match sort {
        Sort::Recent | Sort::Tokens => "tokens",
        Sort::Cost => "cost",
        Sort::Name => "name",
    };
    let mut right = format!("sorted by {sort_label} \u{b7} j/k scroll");
    if !filter.is_empty() {
        right.push_str(&format!(" \u{b7} filter \u{201c}{filter}\u{201d}"));
    }
    out.push(section_title(
        &format!("models ({})", rows.len()),
        Some(&right),
        width,
        Role::Accent,
        theme,
    ));
    if failed > 0 {
        out.push(failed_line(failed, theme));
    }
    if rows.is_empty() {
        out.push(Line::from(Span::styled(
            fit(
                if agg.by_model.is_empty() {
                    "no model usage recorded in this range"
                } else {
                    "no models match the filter \u{b7} esc clears"
                },
                width,
            ),
            theme.style(Role::Dim),
        )));
        return out;
    }

    out.push(pricing_note(theme, width));
    out.push(Line::styled(FLOOR_NOTE, theme.style(Role::Dim)));
    out.push(Line::styled(
        "Assumed = provider rate missing, using 1×",
        theme.style(Role::Dim),
    ));
    let cols = table_for(width);
    let cell = |text: &str, w: usize, role| {
        Span::styled(
            pad_end_to(&fit(text, w.saturating_sub(1)), w),
            theme.style(role),
        )
    };
    out.push(Line::from(
        cols.iter()
            .map(|(name, w)| cell(name, *w, Role::Muted))
            .collect::<Vec<_>>(),
    ));

    let page_size = (height.saturating_sub(out.len() + 1) / 2).clamp(1, PAGE);
    let top = scroll.min(rows.len().saturating_sub(page_size));
    let max = rows.iter().map(|m| m.total).max().unwrap_or(1).max(1);
    for (rank, m) in rows.iter().enumerate().skip(top).take(page_size) {
        let color = Role::Rank(rank, rows.len());
        let name = format!(
            "{}{}",
            if fav_keys.contains(m.key.as_str()) {
                "★ "
            } else {
                ""
            },
            short_model(&m.model)
        );
        let provider = m
            .provider
            .as_deref()
            .filter(|p| !p.is_empty())
            .map_or_else(|| "Missing".into(), provider_label);
        let cost = cost_text(m.cost_usd, m.cost_has_unknown);
        let basis = cost_basis(m.cost_source, m.cost_usd);
        let mut spans = Vec::new();
        for &(column, w) in &cols {
            let (value, role) = match column {
                "model" => (name.clone(), color),
                "provider" => (provider.clone(), Role::Fg),
                "tokens" => (fmt_short(m.total), Role::Fg),
                "input" => (fmt_short(m.tokens.input), Role::Dim),
                "output" => (fmt_short(m.tokens.output), Role::Dim),
                "cacheW" => (fmt_short(m.tokens.cache_write), Role::Dim),
                "cacheR" => (fmt_short(m.tokens.cache_read), Role::Dim),
                "reason" => (fmt_short(m.tokens.reasoning), Role::Dim),
                "cost" => (cost.clone(), Role::Fg),
                "basis" => (basis.into(), Role::Fg),
                _ => {
                    spans.extend(share_meter("", m.total, max, w, color, None, 0, 5, theme).spans);
                    continue;
                }
            };
            spans.push(cell(&value, w, role));
        }
        out.push(Line::from(spans));
        if m.cost_usd.is_some()
            && matches!(m.cost_source, CostSource::Estimated | CostSource::Assumed)
            && let Some((pattern, rate)) = matched_price(&m.model)
        {
            let amounts = format!("  ${} in / ${} out per 1M", rate.input, rate.output);
            let budget = width.saturating_sub(display_w("  List match ") + display_w(&amounts));
            let matched = fit(pattern, budget);
            out.push(Line::styled(
                format!("  List match {matched}{amounts}"),
                theme.style(Role::Muted),
            ));
        }
    }
    if rows.len() > page_size {
        out.push(Line::styled(
            format!(
                "showing {}–{} of {}",
                top + 1,
                (top + page_size).min(rows.len()),
                rows.len()
            ),
            theme.style(Role::Dim),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::views::Sort;
    use tokenwhor_core::aggregate::aggregate;
    use tokenwhor_core::testing::s;
    use tokenwhor_core::types::{HarnessId, ModelUsage};

    fn theme() -> Theme {
        Theme::new("champagne-dark", 3)
    }

    /// two models on two upstreams, one unpriced; the shared model appears on
    /// both providers as separate rows
    fn agg_fixture() -> Aggregate {
        let mut a = s(1_000_000);
        a.model = "zai-org/GLM-5.3-Flash".into();
        a.models = vec![ModelUsage {
            model: "zai-org/GLM-5.3-Flash".into(),
            provider: Some("z.ai".into()),
            account: None,
            tokens: tokenwhor_core::testing::t(1_000_000),
            cost_usd: Some(1.5),
            cost_source: CostSource::Estimated,
            api_calls: None,
        }];
        let mut b = s(500_000);
        b.id = "b".into();
        b.harness = HarnessId::new("claude");
        b.model = "zai-org/GLM-5.3-Flash".into();
        b.models = vec![ModelUsage {
            model: "zai-org/GLM-5.3-Flash".into(),
            provider: Some("fireworks-ai".into()),
            account: None,
            tokens: tokenwhor_core::testing::t(500_000),
            cost_usd: None,
            cost_source: CostSource::Unknown,
            api_calls: None,
        }];
        let mut c = s(250_000);
        c.id = "c".into();
        c.harness = HarnessId::new("claude");
        c.model = "openai/gpt-5".into();
        c.models = vec![ModelUsage {
            model: "openai/gpt-5".into(),
            provider: Some("openai".into()),
            account: None,
            tokens: tokenwhor_core::testing::t(250_000),
            cost_usd: Some(0.4),
            cost_source: CostSource::Assumed,
            api_calls: None,
        }];
        aggregate(&[a, b, c])
    }

    #[test]
    fn rows_are_ranked_tokens_desc_and_split_per_upstream() {
        let theme = theme();
        let agg = agg_fixture();
        let lines = models_lines(&theme, &agg, 0, (120, 45), 0, "", Sort::Tokens);
        let text = |l: &Line| -> String { l.spans.iter().map(|x| x.content.clone()).collect() };
        // the GLM model appears twice: once per upstream
        let glm: Vec<String> = lines
            .iter()
            .map(&text)
            .filter(|t| t.contains("GLM"))
            .collect();
        assert_eq!(glm.len(), 2, "{glm:?}");
        // Z.ai row first (bigger share), Fireworks second — the labels are the
        // human provider labels, not the raw ids
        let zi = lines.iter().position(|l| text(l).contains("Z.ai")).unwrap();
        let fi = lines
            .iter()
            .position(|l| text(l).contains("Fireworks"))
            .unwrap();
        assert!(zi < fi);
        // gpt-5 last
        let gi = lines
            .iter()
            .position(|l| text(l).contains("gpt-5"))
            .unwrap();
        assert!(fi < gi);
    }

    #[test]
    fn model_rows_show_the_cost_basis_and_reference_rate() {
        let theme = theme();
        let agg = agg_fixture();
        let lines = models_lines(&theme, &agg, 0, (120, 45), 0, "", Sort::Tokens);
        let text = |l: &Line| -> String { l.spans.iter().map(|x| x.content.clone()).collect() };
        // The estimated row carries its pricing basis.
        let zi = text(&lines[lines.iter().position(|l| text(l).contains("Z.ai")).unwrap()]);
        assert!(zi.contains("Estimated"), "{zi}");
        assert!(!zi.ends_with('+'), "{zi}");
        // The unpriced row has no cost basis.
        let fi = text(
            &lines[lines
                .iter()
                .position(|l| text(l).contains("Fireworks"))
                .unwrap()],
        );
        assert!(fi.contains("unpriced"), "{fi}");
        assert!(fi.contains('\u{2014}'), "{fi}");
        let gi = text(
            &lines[lines
                .iter()
                .position(|l| text(l).contains("gpt-5"))
                .unwrap()],
        );
        assert!(gi.contains("Assumed"), "{gi}");
        // and the legend says what the marks mean
        let all = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(
            all.contains("Assumed = provider rate missing, using 1×"),
            "{all}"
        );
        assert!(all.contains("List match glm-5.3-flash"), "{all}");
    }

    #[test]
    fn cost_sort_puts_the_priced_rows_first() {
        let theme = theme();
        let agg = agg_fixture();
        let lines = models_lines(&theme, &agg, 0, (120, 45), 0, "", Sort::Cost);
        let text = |l: &Line| -> String { l.spans.iter().map(|x| x.content.clone()).collect() };
        let zi = lines.iter().position(|l| text(l).contains("Z.ai")).unwrap();
        let fi = lines
            .iter()
            .position(|l| text(l).contains("Fireworks"))
            .unwrap();
        assert!(zi < fi, "the $1.50 row outranks the unpriced one");
    }

    #[test]
    fn name_sort_is_lexicographic() {
        let theme = theme();
        let agg = agg_fixture();
        let lines = models_lines(&theme, &agg, 0, (120, 45), 0, "", Sort::Name);
        let text = |l: &Line| -> String { l.spans.iter().map(|x| x.content.clone()).collect() };
        let order: Vec<usize> = ["Fireworks", "gpt-5", "Z.ai"]
            .iter()
            .map(|k| lines.iter().position(|l| text(l).contains(k)).unwrap())
            .collect();
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(order, sorted, "name sort is ascending by key");
    }

    #[test]
    fn filter_narrows_and_the_title_counts_the_matches() {
        let theme = theme();
        let agg = agg_fixture();
        let lines = models_lines(&theme, &agg, 0, (120, 45), 0, "gpt", Sort::Tokens);
        let title: String = lines[0].spans.iter().map(|s| s.content.clone()).collect();
        assert!(title.contains("models (1)"), "{title}");
        assert!(title.contains("filter"), "{title}");
    }

    #[test]
    fn a_scroll_past_the_end_clamps_against_the_filtered_rows() {
        let theme = theme();
        let agg = agg_fixture();
        // three rows, page 18: any scroll renders the same single page
        for scroll in [0usize, 5, 100, usize::MAX / 2] {
            let lines = models_lines(&theme, &agg, 0, (120, 45), scroll, "", Sort::Tokens);
            let rows = lines
                .iter()
                .filter(|l| {
                    let t: String = l.spans.iter().map(|s| s.content.clone()).collect();
                    !t.contains("List match") && (t.contains("GLM") || t.contains("gpt-5"))
                })
                .count();
            assert_eq!(rows, 3, "scroll {scroll}");
        }
    }

    #[test]
    fn columns_degrade_with_width() {
        let theme = theme();
        let agg = agg_fixture();
        // the header row is line 1 (the failed caveat would shift it, and is
        // absent with failed=0)
        let has_hdr = |lines: &[Line], h: &str| -> bool {
            lines[4].spans.iter().any(|s| s.content.starts_with(h))
        };
        // 60: tokens + cost only
        let narrow = models_lines(&theme, &agg, 0, (60, 45), 0, "", Sort::Tokens);
        assert!(!has_hdr(&narrow, "input"), "no detail below 88");
        assert!(!has_hdr(&narrow, "vs top"), "no meter below 64");
        // 80: meter appears
        let mid = models_lines(&theme, &agg, 0, (80, 45), 0, "", Sort::Tokens);
        assert!(has_hdr(&mid, "vs top"));
        assert!(!has_hdr(&mid, "input"));
        // 120: everything
        let wide = models_lines(&theme, &agg, 0, (120, 45), 0, "", Sort::Tokens);
        assert!(has_hdr(&wide, "input"));
        assert!(has_hdr(&wide, "cacheW"));
        assert!(has_hdr(&wide, "basis"));
        // Provider and cost basis stay visible as the detail columns change.
        let w104 = models_lines(&theme, &agg, 0, (104, 45), 0, "", Sort::Tokens);
        assert!(has_hdr(&w104, "provider"));
        let w88 = models_lines(&theme, &agg, 0, (88, 45), 0, "", Sort::Tokens);
        assert!(has_hdr(&w88, "provider"));
        assert!(has_hdr(&w88, "basis"));
    }

    #[test]
    fn the_favorite_of_a_harness_gets_the_star() {
        let theme = theme();
        let agg = agg_fixture();
        // z.ai/GLM is the favorite of codex (its only model)
        let lines = models_lines(&theme, &agg, 0, (120, 45), 0, "z.ai", Sort::Tokens);
        let row: String = lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.clone())
                    .collect::<String>()
            })
            .find(|t| t.contains("GLM"))
            .expect("a GLM row");
        assert!(row.contains('\u{2605}'), "{row}");
    }

    #[test]
    fn every_line_fits_at_every_audit_width() {
        let theme = theme();
        let agg = agg_fixture();
        for width in [60usize, 72, 88, 104, 120, 160, 200] {
            for sort in [Sort::Tokens, Sort::Cost, Sort::Name] {
                for filter in ["", "glm", "\u{4eca}"] {
                    let lines = models_lines(&theme, &agg, 0, (width, 45), 3, filter, sort);
                    for (i, line) in lines.iter().enumerate() {
                        let w: usize = line
                            .spans
                            .iter()
                            .map(|s| display_w(s.content.as_ref()))
                            .sum();
                        assert!(w <= width, "width {width} sort {sort:?} line {i}: {w} cols");
                    }
                }
            }
        }
    }

    #[test]
    fn the_failed_caveat_rides_on_this_view() {
        let theme = theme();
        let agg = agg_fixture();
        let lines = models_lines(&theme, &agg, 2, (120, 45), 0, "", Sort::Tokens);
        let all = lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.clone())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("totals are LOW"));
    }
}
