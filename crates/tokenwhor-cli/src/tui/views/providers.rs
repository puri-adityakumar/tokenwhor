//! Provider totals and account attribution coverage.

use std::collections::{HashMap, HashSet};

use ratatui::text::Line;

use tokenwhor_core::aggregate::{Aggregate, favorite_of};
use tokenwhor_core::format::{fit, fmt_tokens, pad_end_to};

use super::{FLOOR_NOTE, failed_line, pct, pricing_note, section_title};
use crate::stats::cost_text;
use crate::tui::identity::{provider_label, short_model};
use crate::tui::theme::{Role, Theme};

#[derive(Default)]
struct Accounts<'a> {
    ids: HashSet<&'a str>,
    missing: bool,
}

impl Accounts<'_> {
    fn label(&self) -> String {
        match (self.ids.len(), self.missing) {
            (0, _) => "Missing".into(),
            (n, true) => format!("{n} + missing"),
            (n, false) => n.to_string(),
        }
    }
}

pub fn providers_lines(
    theme: &Theme,
    agg: &Aggregate,
    failed: usize,
    width: usize,
    filter: &str,
) -> Vec<Line<'static>> {
    let needle = filter.to_lowercase();
    let seen = agg
        .by_provider
        .iter()
        .filter(|p| !p.provider.is_empty())
        .count();
    let mut accounts: HashMap<Option<&str>, Accounts<'_>> = HashMap::new();
    let mut missing_tokens = 0;
    let mut missing_cost = None;
    let mut missing_floor = false;
    for row in agg.by_attribution.iter().filter(|row| row.total > 0) {
        let provider = row.provider.as_deref().filter(|p| !p.is_empty());
        let coverage = accounts.entry(provider).or_default();
        match row
            .account
            .as_ref()
            .map(|a| a.id.as_str())
            .filter(|id| !id.is_empty())
        {
            Some(id) => {
                coverage.ids.insert(id);
            }
            None => coverage.missing = true,
        }
        if provider.is_none() {
            missing_tokens += row.total;
            if let Some(cost) = row.cost_usd {
                missing_cost = Some(missing_cost.unwrap_or(0.0) + cost);
            }
            missing_floor |= row.cost_has_unknown;
        }
    }
    let mut out = vec![section_title(
        "upstream providers",
        Some(&format!("{seen} recorded")),
        width,
        Role::Accent,
        theme,
    )];
    if failed > 0 {
        out.push(failed_line(failed, theme));
    }
    out.push(pricing_note(theme, width));
    out.push(Line::styled(FLOOR_NOTE, theme.style(Role::Dim)));

    let via_w = if width >= 72 { 16 } else { 0 };
    let favorite_w = if width >= 96 { 21 } else { 0 };
    let provider_w = width.saturating_sub(40 + via_w + favorite_w).min(32);
    let row_text = |fields: [&str; 7]| {
        fields
            .into_iter()
            .zip([provider_w, 10, 7, 10, 13, via_w, favorite_w])
            .filter(|(_, w)| *w > 0)
            .map(|(value, w)| pad_end_to(&fit(value, w.saturating_sub(1)), w))
            .collect::<String>()
    };
    out.push(Line::styled(
        row_text([
            "provider",
            "tokens",
            "share",
            "cost",
            "accounts",
            "via",
            "favorite model",
        ]),
        theme.style(Role::Muted),
    ));
    let first_row = out.len();

    for p in agg.by_provider.iter().filter(|p| !p.provider.is_empty()) {
        let label = provider_label(&p.provider);
        if !p.provider.to_lowercase().contains(&needle) && !label.to_lowercase().contains(&needle) {
            continue;
        }
        let coverage = accounts.get(&Some(p.provider.as_str()));
        let harnesses = p
            .harnesses
            .iter()
            .map(|h| h.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let favorite = agg
            .by_provider_model
            .get(&p.provider)
            .and_then(|models| favorite_of(models))
            .map_or_else(|| "—".into(), |model| short_model(&model.model));
        out.push(Line::styled(
            row_text([
                &label,
                &fmt_tokens(p.total as f64),
                &pct(p.total, agg.grand_total, 0),
                &cost_text(p.cost_usd, p.cost_has_unknown),
                &coverage
                    .map(Accounts::label)
                    .unwrap_or_else(|| "Missing".into()),
                &harnesses,
                &favorite,
            ]),
            theme.style(Role::Fg),
        ));
    }
    if missing_tokens > 0 && ("missing".contains(&needle) || "unattributed".contains(&needle)) {
        let coverage = accounts.get(&None);
        out.push(Line::styled(
            row_text([
                "Missing",
                &fmt_tokens(missing_tokens as f64),
                &pct(missing_tokens, agg.grand_total, 0),
                &cost_text(missing_cost, missing_floor),
                &coverage
                    .map(Accounts::label)
                    .unwrap_or_else(|| "Missing".into()),
                "—",
                "—",
            ]),
            theme.style(Role::Muted),
        ));
    }
    if out.len() == first_row {
        out.push(Line::styled(
            if filter.is_empty() {
                "No provider usage in this range"
            } else {
                "No providers match the filter · esc clears"
            },
            theme.style(Role::Dim),
        ));
    }
    out
}
