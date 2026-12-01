//! The web payload, ported 1:1 from `apps/cli/src/web/payload.ts`: the same
//! numbers the TUI shows, made safe to put in a file you might share.
//!
//! WHAT CHANGES AND WHY. The `--json` output is a local debugging tool, so it
//! keeps absolute paths. This one is embedded in a single HTML file that gets
//! screenshotted, emailed or committed, so project and harness paths reduce
//! to base names and session titles are scrubbed. NOTHING ELSE IS REDACTED:
//! token and cost figures stay exact, because a rounded number in a shareable
//! report is just a wrong number.
//!
//! Colours in the payload are CSS VARIABLE INDICES (`var(--share-N)`), never
//! hex: one file has to be correct in both themes, and hex baked for dark
//! left every ramp step dark under `prefers-color-scheme: light`.

use indexmap::IndexMap;
use serde::Serialize;
use tokenwhor_core::aggregate::Aggregate;
use tokenwhor_core::format::{js_round, to_fixed};
use tokenwhor_core::harnesses::{HARNESS_ORDER, harness_meta};
use tokenwhor_core::types::{CostSource, HarnessId, HarnessResult, SessionUsage, total_tokens};

use crate::stats::FlexStats;
use crate::web::identity::{provider_label, provider_mark};
use crate::web::scrub::{redact_path, scrub_text};

/// `RAMP_STEPS` (theme.ts:167): the calendar ramp has 6 steps.
pub const RAMP_STEPS: usize = 6;
/// `SHARE_RAMP` (theme.ts:204): the share ramp is `p.ramp[4..=0]` — 5 steps.
pub const SHARE_RAMP_STEPS: usize = 5;

// ---------------------------------------------------------------------------
// The payload shape (TS `WebPayload` & friends, payload.ts:31-132). Field
// order is the TS object-literal order; serde writes declaration order.
// ---------------------------------------------------------------------------

/// CSS reference to a step on the share ramp; resolved per theme at paint
/// time (TS `shareVar`, payload.ts:20).
fn share_var(rank: i64, of: i64) -> String {
    let n = of.max(1);
    let i = if n == 1 {
        0
    } else {
        js_round(rank.max(0) as f64 / (n - 1) as f64 * (SHARE_RAMP_STEPS - 1) as f64)
    };
    format!("var(--share-{})", i.min(SHARE_RAMP_STEPS as i64 - 1))
}

/// The web's own human format (TS `fmt`, payload.ts:134) — NOT core's
/// `fmt_tokens`: the report pins 2 decimals for B/M and 1 for K.
fn fmt_human(n: f64) -> String {
    let a = n.abs();
    if a >= 1e9 {
        format!("{}B", to_fixed(n / 1e9, 2))
    } else if a >= 1e6 {
        format!("{}M", to_fixed(n / 1e6, 2))
    } else if a >= 1e3 {
        format!("{}K", to_fixed(n / 1e3, 1))
    } else {
        format!("{}", js_round(n))
    }
}

/// The web's own cost format (TS `fmtCost`, payload.ts:145). Note: no
/// negative branch — like the TS original, a negative reads as `<$0.01`.
fn fmt_cost(n: Option<f64>) -> String {
    let Some(n) = n else {
        return "\u{2014}".to_string();
    };
    if n == 0.0 {
        return "$0.00".to_string();
    }
    if n < 0.01 {
        return "<$0.01".to_string();
    }
    format!("${}", to_fixed(n, 2))
}

/// `String.prototype.slice(0, n)`: n is UTF-16 code units. A surrogate pair
/// straddling the boundary would leave a lone surrogate in JS; that is not
/// representable here, so the cut lands on the last whole character inside
/// the budget (titles and errors are ASCII-dominated anyway).
fn slice_utf16(s: &str, n: usize) -> String {
    let mut out = String::new();
    let mut units = 0;
    for ch in s.chars() {
        let w = ch.len_utf16();
        if units + w > n {
            break;
        }
        out.push(ch);
        units += w;
    }
    out
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebHarness {
    pub id: String,
    pub name: String,
    pub glyph: String,
    pub abbr: String,
    pub installed: bool,
    pub sessions: i64,
    pub tokens: i64,
    /// null = not all usage could be priced; the total is then a floor
    pub cost_usd: Option<f64>,
    /// CSS colour: a `var(--share-N)` reference, NOT a hex
    pub color: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebModel {
    pub key: String,
    pub model: String,
    pub provider: String,
    pub provider_label: String,
    pub mark: String,
    pub harnesses: Vec<String>,
    pub total: i64,
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub reasoning: i64,
    /// null = no known price. NOT 0: a $0.00 bar reads as "free".
    pub cost_usd: Option<f64>,
    pub cost_has_unknown: bool,
    pub cost_source: CostSource,
    pub share: f64,
    /// CSS colour: a `var(--share-N)` reference, NOT a hex
    pub color: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebProvider {
    pub provider: String,
    pub label: String,
    pub mark: String,
    pub harnesses: Vec<String>,
    pub models: usize,
    pub total: i64,
    pub cost_usd: Option<f64>,
    pub cost_has_unknown: bool,
    pub share: f64,
    pub favorite: Option<String>,
    pub favorite_share: f64,
    pub color: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebDay {
    pub day: String,
    pub tokens: i64,
    pub cost_usd: f64,
    pub sessions: i64,
    pub exact: bool,
    pub by_harness: IndexMap<HarnessId, i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSession {
    pub harness: String,
    pub title: String,
    pub tokens: i64,
    pub cost_usd: Option<f64>,
    pub models: Vec<String>,
    pub started: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPayload {
    pub generated_at: String,
    /// Colour INDICES, not hex — see the module docs.
    pub theme: ThemeSteps,
    pub totals: WebTotals,
    pub stats: WebStats,
    /// The full probe result for every registered harness, not just the ones
    /// with data: a health view that can only show successes cannot tell a
    /// clean read from a failed one.
    pub probed: WebProbed,
    pub harnesses: Vec<WebHarness>,
    pub daily: Vec<WebDay>,
    pub models: Vec<WebModel>,
    pub providers: Vec<WebProvider>,
    pub projects: Vec<WebProject>,
    pub sessions: Vec<WebSession>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeSteps {
    pub ramp_steps: usize,
    pub share_steps: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebTotals {
    pub tokens: i64,
    pub tokens_human: String,
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub reasoning: i64,
    pub cost_usd: Option<f64>,
    pub cost_human: String,
    pub sessions: usize,
    pub cost_has_unknown: bool,
    pub unpriced_tokens: i64,
    pub unpriced_share: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPeakDay {
    pub day: String,
    pub tokens: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebLongestSession {
    pub name: String,
    pub harness: String,
    pub days: usize,
    pub span_days: i64,
    pub tokens: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebStats {
    pub harnesses: usize,
    pub models: usize,
    pub upstreams: usize,
    pub projects: usize,
    pub active_days: usize,
    pub first_day: Option<String>,
    pub last_day: Option<String>,
    pub current_streak: i64,
    pub longest_streak: i64,
    pub peak_day: Option<WebPeakDay>,
    pub longest_session: Option<WebLongestSession>,
    pub day_accuracy: f64,
    pub last7: i64,
    pub prev7: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebProbed {
    pub total: usize,
    pub failed: usize,
    pub errors: Vec<WebProbeError>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebProbeError {
    pub id: String,
    pub name: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebProject {
    pub project: String,
    pub tokens: i64,
    pub cost_usd: f64,
    pub sessions: i64,
    pub share: f64,
}

/// `new Date(s.startedAt).toISOString().slice(0, 10)` — the UTC day of the
/// session start, `null` when there is no start (0 is falsy in TS).
fn started_day(s: &SessionUsage) -> Option<String> {
    if s.started_at == 0 {
        return None;
    }
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(s.started_at)
        .map(|d| d.format("%Y-%m-%d").to_string())
}

/// `s.tokens.input + … + s.tokens.reasoning` (TS `tokenTotal`).
fn token_total(s: &SessionUsage) -> i64 {
    total_tokens(&s.tokens)
}

/// Build the shareable payload (TS `buildWebPayload`, payload.ts:201).
pub fn build_web_payload(
    agg: &Aggregate,
    harnesses: &[HarnessResult],
    sessions: &[SessionUsage],
    flex: &FlexStats,
    generated_at: &str,
) -> WebPayload {
    // `const total = agg.grandTotal || 1` — shares divide by this.
    let total = if agg.grand_total != 0 {
        agg.grand_total
    } else {
        1
    };

    // The favorite model per upstream: biggest by tokens, with its share of
    // that upstream (TS providerFav, payload.ts:211).
    let mut provider_fav: IndexMap<&str, (String, f64)> = IndexMap::new();
    for (prov, models) in &agg.by_provider_model {
        let mut sorted: Vec<&tokenwhor_core::aggregate::ModelTotal> = models.iter().collect();
        sorted.sort_by_key(|m| std::cmp::Reverse(m.total)); // stable, like JS sort
        if let Some(top) = sorted.first()
            && top.total > 0
        {
            let prov_total = agg
                .by_provider
                .iter()
                .find(|p| p.provider == *prov)
                .map(|p| p.total)
                .unwrap_or(top.total);
            provider_fav.insert(
                prov.as_str(),
                (top.model.clone(), top.total as f64 / prov_total as f64),
            );
        }
    }

    // Rank by TOKENS DESCENDING, not by registry order. Keying the ramp to
    // HARNESS_ORDER gave the biggest harness the darkest step and a small one
    // the brightest, which inverts the encoding: the TUI's registry order is
    // fine because a legend lists harnesses in that order, but a donut and a
    // share bar are read biggest-first.
    let harness_total = |id: &str| {
        agg.by_harness
            .get(&HarnessId::new(id))
            .map(|t| t.total)
            .unwrap_or(0)
    };
    let mut harness_ids: Vec<&str> = HARNESS_ORDER
        .iter()
        .copied()
        .filter(|id| agg.by_harness.contains_key(&HarnessId::new(id)))
        .collect();
    harness_ids.sort_by_key(|id| std::cmp::Reverse(harness_total(id))); // stable
    let harness_rank: IndexMap<&str, usize> = harness_ids
        .iter()
        .enumerate()
        .map(|(i, h)| (*h, i))
        .collect();
    let mut provider_order: Vec<usize> = (0..agg.by_provider.len()).collect();
    provider_order.sort_by(|&a, &b| agg.by_provider[b].total.cmp(&agg.by_provider[a].total));
    let prov_rank: IndexMap<&str, usize> = provider_order
        .into_iter()
        .enumerate()
        .map(|(i, idx)| (agg.by_provider[idx].provider.as_str(), i))
        .collect();

    // last7 / prev7 = the trailing 7 days and the 7 before them, clamped at
    // the start of the data (TS `slice(-7)` / `slice(-14, -7)`).
    let totals7: Vec<i64> = agg.by_day.iter().map(|d| d.total).collect();
    let last7: i64 = totals7[totals7.len().saturating_sub(7)..].iter().sum();
    let prev7: i64 = {
        let s = totals7.len().saturating_sub(14);
        let e = totals7.len().saturating_sub(7);
        totals7[s..e].iter().sum()
    };

    let day_accuracy = if agg.grand_total > 0 {
        agg.day_exactness.exact_tokens as f64 / agg.grand_total as f64
    } else {
        0.0
    };

    // Every registered harness in the probe, ordered by tokens (payload.ts:287).
    let mut all_ids: Vec<&str> = {
        let mut ids = harness_ids.clone();
        ids.extend(
            HARNESS_ORDER
                .iter()
                .copied()
                .filter(|id| !harness_ids.contains(id)),
        );
        ids
    };
    all_ids.sort_by_key(|id| std::cmp::Reverse(harness_total(id))); // stable
    let web_harnesses: Vec<WebHarness> = all_ids
        .iter()
        .map(|&id| {
            let h = harnesses.iter().find(|x| x.id.0 == id);
            let b = agg.by_harness.get(&HarnessId::new(id));
            let meta = harness_meta(id);
            WebHarness {
                id: id.to_string(),
                name: h.map(|h| h.name.clone()).unwrap_or_else(|| id.to_string()),
                glyph: meta
                    .map(|m| m.glyph.to_string())
                    .unwrap_or_else(|| "\u{25ab}".to_string()),
                abbr: meta
                    .map(|m| m.abbr.to_string())
                    .unwrap_or_else(|| id.chars().take(3).collect::<String>().to_uppercase()),
                installed: h.map(|h| h.installed).unwrap_or(false),
                sessions: b.map(|b| b.sessions).unwrap_or(0),
                tokens: b.map(|b| b.total).unwrap_or(0),
                cost_usd: b.and_then(|b| b.cost_usd),
                color: share_var(
                    harness_rank.get(id).copied().unwrap_or(0) as i64,
                    harness_ids.len().saturating_sub(1).max(1) as i64,
                ),
            }
        })
        .collect();

    let daily: Vec<WebDay> = agg
        .by_day
        .iter()
        .map(|d| WebDay {
            day: d.day.clone(),
            tokens: d.total,
            cost_usd: d.cost_usd.unwrap_or(0.0),
            sessions: d.sessions,
            exact: d.exact,
            by_harness: d.by_harness.clone(),
        })
        .collect();

    let models: Vec<WebModel> = agg
        .by_model
        .iter()
        .enumerate()
        .map(|(index, m)| {
            let provider = m.provider.clone().unwrap_or_else(|| "unknown".to_string());
            let mut harnesses: Vec<String> = m.harnesses.iter().map(|h| h.0.clone()).collect();
            harnesses.sort();
            WebModel {
                key: m.key.clone(),
                model: m.model.clone(),
                provider_label: provider_label(&provider),
                mark: provider_mark(&provider),
                provider,
                harnesses,
                total: m.total,
                input: m.tokens.input,
                output: m.tokens.output,
                cache_read: m.tokens.cache_read,
                reasoning: m.tokens.reasoning,
                cost_usd: m.cost_usd,
                cost_has_unknown: m.cost_has_unknown,
                cost_source: m.cost_source,
                share: m.total as f64 / total as f64,
                // only the top few rows get a distinct step; below that they
                // share the darkest step, because a 5-step ramp cannot
                // honestly rank 50 rows
                color: share_var(index.min(7) as i64, 8),
            }
        })
        .collect();

    let providers: Vec<WebProvider> = agg
        .by_provider
        .iter()
        .map(|p| {
            let fav = provider_fav.get(p.provider.as_str());
            let mut harnesses: Vec<String> = p.harnesses.iter().map(|h| h.0.clone()).collect();
            harnesses.sort();
            WebProvider {
                provider: p.provider.clone(),
                label: provider_label(&p.provider),
                mark: provider_mark(&p.provider),
                harnesses,
                models: p.models.len(),
                total: p.total,
                cost_usd: p.cost_usd,
                cost_has_unknown: p.cost_has_unknown,
                share: p.total as f64 / total as f64,
                favorite: fav.map(|f| f.0.clone()),
                favorite_share: fav.map(|f| f.1).unwrap_or(0.0),
                color: share_var(
                    prov_rank.get(p.provider.as_str()).copied().unwrap_or(0) as i64,
                    agg.by_provider.len().saturating_sub(1).max(1) as i64,
                ),
            }
        })
        .collect();

    let projects: Vec<WebProject> = agg
        .by_project
        .iter()
        .map(|p| WebProject {
            project: scrub_text(&redact_path(&p.project)),
            tokens: p.tokens,
            cost_usd: p.cost_usd.unwrap_or(0.0),
            sessions: p.sessions,
            share: p.tokens as f64 / total as f64,
        })
        .collect();

    // The 200 biggest sessions, titles scrubbed, ids never shipped.
    let mut ordered: Vec<&SessionUsage> = sessions.iter().collect();
    ordered.sort_by_key(|s| std::cmp::Reverse(token_total(s))); // stable
    ordered.truncate(200);
    let web_sessions: Vec<WebSession> = ordered
        .iter()
        .map(|&s| {
            let title_source = if s.name.is_empty() {
                "untitled session"
            } else {
                s.name.as_str()
            };
            let mut seen: Vec<&str> = Vec::new(); // [...new Set(models)]
            for m in &s.models {
                if !seen.contains(&m.model.as_str()) {
                    seen.push(m.model.as_str());
                }
            }
            WebSession {
                harness: s.harness.0.clone(),
                title: slice_utf16(&scrub_text(title_source), 120),
                tokens: token_total(s),
                cost_usd: s.cost_usd,
                models: seen.iter().take(4).map(|m| m.to_string()).collect(),
                started: started_day(s),
            }
        })
        .collect();

    WebPayload {
        generated_at: generated_at.to_string(),
        theme: ThemeSteps {
            ramp_steps: RAMP_STEPS,
            share_steps: SHARE_RAMP_STEPS,
        },
        totals: WebTotals {
            tokens: agg.grand_total,
            tokens_human: fmt_human(agg.grand_total as f64),
            input: agg.total_tokens.input,
            output: agg.total_tokens.output,
            cache_read: agg.total_tokens.cache_read,
            cache_write: agg.total_tokens.cache_write,
            reasoning: agg.total_tokens.reasoning,
            cost_usd: agg.total_cost_usd,
            cost_human: fmt_cost(agg.total_cost_usd),
            sessions: agg.session_count,
            cost_has_unknown: agg.total_cost_has_unknown,
            unpriced_tokens: agg.unpriced_tokens,
            unpriced_share: agg.unpriced_share,
        },
        stats: WebStats {
            harnesses: harness_ids.len(),
            models: agg.by_model.len(),
            upstreams: agg.by_provider.len(),
            projects: agg.by_project.len(),
            active_days: flex.active_days,
            first_day: flex.first_day.clone(),
            last_day: flex.last_day.clone(),
            current_streak: flex.current_streak,
            longest_streak: flex.longest_streak,
            peak_day: flex.peak_day.as_ref().map(|d| WebPeakDay {
                day: d.day.clone(),
                tokens: d.tokens,
            }),
            longest_session: flex.longest_session.as_ref().map(|ls| {
                WebLongestSession {
                    name: scrub_text(&ls.name),
                    harness: ls.harness.0.clone(),
                    days: ls.active_days,
                    // the TUI card headlines the session SPAN; the web used to
                    // promote the active-day count, so the same statistic read
                    // 22d here and 30d there
                    span_days: (ls.ms as f64 / 86_400_000.0).round().max(1.0) as i64,
                    tokens: ls.tokens,
                }
            }),
            day_accuracy,
            last7,
            prev7,
        },
        probed: WebProbed {
            total: harnesses.len(),
            failed: harnesses.iter().filter(|h| h.error.is_some()).count(),
            errors: harnesses
                .iter()
                .filter_map(|h| {
                    h.error.as_ref().map(|e| WebProbeError {
                        id: h.id.0.clone(),
                        name: h.name.clone(),
                        error: slice_utf16(&scrub_text(e), 160),
                    })
                })
                .collect(),
        },
        harnesses: web_harnesses,
        daily,
        models,
        providers,
        projects,
        sessions: web_sessions,
    }
}

/// Test support shared with the renderer tests (crate-internal only).
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// An empty but structurally complete payload, for renderer tests.
    pub fn empty_payload() -> WebPayload {
        let agg = tokenwhor_core::aggregate::aggregate(&[]);
        build_web_payload(
            &agg,
            &[],
            &[],
            &crate::stats::compute_stats(&agg, &[], 0),
            "2026-01-01T00:00:00.000Z",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::payload::test_support::empty_payload;

    #[test]
    fn an_empty_scan_yields_zeroes_and_no_leaks() {
        let p = empty_payload();
        assert_eq!(p.totals.tokens, 0);
        assert_eq!(p.totals.tokens_human, "0");
        assert_eq!(p.totals.cost_human, "$0.00");
        assert_eq!(p.theme.ramp_steps, 6);
        assert_eq!(p.theme.share_steps, 5);
        assert!(p.stats.first_day.is_none());
        assert!(p.stats.longest_session.is_none());
        assert_eq!(p.stats.day_accuracy, 0.0);
        assert_eq!(p.probed.total, 0);
        // all 18 registered harnesses are listed even with no data
        assert_eq!(p.harnesses.len(), 18);
        assert_eq!(p.harnesses[0].glyph, "\u{25c8}"); // codex keeps its glyph
    }

    #[test]
    fn the_web_human_format_pins_its_decimals() {
        // NOT core fmt_tokens (which trims): 123.4M stays 123.40M here
        assert_eq!(fmt_human(123_456_789.0), "123.46M");
        assert_eq!(fmt_human(8_340_000_000.0), "8.34B");
        assert_eq!(fmt_human(1_234.0), "1.2K");
        assert_eq!(fmt_human(999.0), "999");
        assert_eq!(fmt_cost(None), "\u{2014}");
        assert_eq!(fmt_cost(Some(0.0)), "$0.00");
        assert_eq!(fmt_cost(Some(0.005)), "<$0.01");
        assert_eq!(fmt_cost(Some(123.456)), "$123.46");
    }

    #[test]
    fn share_var_addresses_css_steps_never_hex() {
        assert_eq!(share_var(0, 1), "var(--share-0)");
        assert_eq!(share_var(0, 8), "var(--share-0)");
        assert_eq!(share_var(7, 8), "var(--share-4)");
        // rank clamps at 0 and the step clamps at the last index
        assert_eq!(share_var(-3, 4), "var(--share-0)");
        assert_eq!(share_var(99, 4), "var(--share-4)");
        // a single-row chart never divides by zero
        assert_eq!(share_var(0, 0), "var(--share-0)");
    }

    #[test]
    fn utf16_slices_stop_on_char_boundaries() {
        assert_eq!(slice_utf16("abcdef", 3), "abc");
        // an astral char is 2 UTF-16 units and will not be split
        assert_eq!(slice_utf16("a\u{1f600}b", 2), "a");
        assert_eq!(slice_utf16("a\u{1f600}b", 3), "a\u{1f600}");
    }
}
