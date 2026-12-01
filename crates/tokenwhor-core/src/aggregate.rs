//! Ported 1:1 from the TS repo's `packages/core/src/aggregate.ts` (the 812-line
//! heart). Grand-total conservation, `% of all = / grandTotal`, and the
//! disjoint-bucket contract are law; see the module tests for the invariants.

use crate::format::{day_key, js_round};
use crate::types::{
    AccountRef, CostSource, DaySlice, HarnessId, HarnessResult, ModelUsage, SessionUsage,
    TokenBreakdown, add_tokens, empty_tokens, is_valid_day_key, total_tokens,
};
use chrono::TimeZone;
use indexmap::{IndexMap, IndexSet};

/// One day of the rollup (TS `DayBucket`, aggregate.ts:17).
#[derive(Debug, Clone, PartialEq)]
pub struct DayBucket {
    /// YYYY-MM-DD
    pub day: String,
    pub tokens: TokenBreakdown,
    pub total: i64,
    pub cost_usd: Option<f64>,
    pub sessions: i64,
    pub by_harness: IndexMap<HarnessId, i64>,
    /// true when this day's total came from a per-request split, not a whole session
    pub exact: bool,
}

/// Model rollup row (TS `ModelTotal`, aggregate.ts:28).
#[derive(Debug, Clone, PartialEq)]
pub struct ModelTotal {
    /// display label, e.g. "fireworks-ai/glm-5p3-flash-us" or bare model when no provider
    pub key: String,
    pub model: String,
    pub provider: Option<String>,
    pub harnesses: IndexSet<HarnessId>,
    pub tokens: TokenBreakdown,
    pub total: i64,
    pub cost_usd: Option<f64>,
    pub cost_source: CostSource,
    /// true when some usage had no known price — costUsd is then a known floor
    pub cost_has_unknown: bool,
}

/// Upstream rollup row (TS `ProviderTotal`, aggregate.ts:42).
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderTotal {
    pub provider: String,
    pub harnesses: IndexSet<HarnessId>,
    pub models: IndexSet<String>,
    pub tokens: TokenBreakdown,
    pub total: i64,
    pub cost_usd: Option<f64>,
    pub cost_has_unknown: bool,
}

/// Project rollup row (TS `ProjectTotal`, aggregate.ts:52).
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectTotal {
    pub project: String,
    pub tokens: i64,
    pub cost_usd: Option<f64>,
    pub sessions: i64,
}

/// Exact harness/provider/account/model cross-tab row (TS `AttributionTotal`,
/// aggregate.ts:59). Unknowns are explicit rows.
#[derive(Debug, Clone, PartialEq)]
pub struct AttributionTotal {
    pub key: String,
    pub harness: HarnessId,
    pub provider: Option<String>,
    pub account: Option<AccountRef>,
    pub model: String,
    pub tokens: TokenBreakdown,
    pub total: i64,
    pub cost_usd: Option<f64>,
    pub cost_has_unknown: bool,
}

/// Per-harness rollup entry (TS inline type, aggregate.ts:81).
#[derive(Debug, Clone, PartialEq)]
pub struct HarnessTotal {
    pub tokens: TokenBreakdown,
    pub total: i64,
    pub cost_usd: Option<f64>,
    pub cost_has_unknown: bool,
    pub sessions: i64,
}

/// The full rollup (TS `Aggregate`, aggregate.ts:71).
#[derive(Debug, Clone, PartialEq)]
pub struct Aggregate {
    pub total_tokens: TokenBreakdown,
    pub grand_total: i64,
    pub total_cost_usd: Option<f64>,
    /// true when any part of the total had no known price — costUsd is then a floor
    pub total_cost_has_unknown: bool,
    /// tokens that could not be priced at all, and their share of grandTotal
    pub unpriced_tokens: i64,
    pub unpriced_share: f64,
    pub session_count: usize,
    pub by_harness: IndexMap<HarnessId, HarnessTotal>,
    /// ascending by day
    pub by_day: Vec<DayBucket>,
    pub by_model: Vec<ModelTotal>,
    pub by_provider: Vec<ProviderTotal>,
    pub by_project: Vec<ProjectTotal>,
    /// Exact harness/provider/account/model cross-tab. Unknowns are explicit rows.
    pub by_attribution: Vec<AttributionTotal>,
    /// per harness: which models it actually used, biggest first (favorite = [0])
    pub by_harness_model: IndexMap<HarnessId, Vec<ModelTotal>>,
    /// per upstream: which models it served, biggest first (favorite = [0])
    pub by_provider_model: IndexMap<String, Vec<ModelTotal>>,
    /// Per harness, the upstreams it used, biggest first. The same model is
    /// often served by several upstreams; this is the dimension that answers
    /// "which account/provider is my spend actually going through".
    pub by_harness_provider: IndexMap<HarnessId, Vec<ProviderTotal>>,
    /// Share of daily attribution that came from per-request timestamps rather
    /// than collapsing a session onto its last-active day.
    pub day_exactness: DayExactness,
    /// Tokens belonging to sessions with no usable timestamp at all. They are
    /// excluded from `by_day` rather than filed under a fake date, so the day
    /// rollup plus this figure still equals the grand total.
    pub undated_tokens: i64,
    /// Sessions contributing to `undated_tokens`
    pub undated_sessions: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayExactness {
    pub exact_tokens: i64,
    pub inexact_tokens: i64,
}

/// The dominant model of a bucket, with its share of the bucket's tokens
/// (TS `Favorite`, aggregate.ts:117).
#[derive(Debug, Clone, PartialEq)]
pub struct Favorite {
    pub model: String,
    pub provider: Option<String>,
    pub key: String,
    pub tokens: i64,
    pub share: f64,
    pub cost_usd: Option<f64>,
}

/// "Favorite model" = highest token share for that harness/provider,
/// tie-broken by cost then name. Deterministic: sorted input + explicit
/// tiebreak, so the dashboard never flickers between renders.
pub fn favorite_of(models: &[ModelTotal]) -> Option<Favorite> {
    if models.is_empty() {
        return None;
    }
    let total: i64 = models.iter().map(|m| m.total).sum();
    let mut sorted: Vec<&ModelTotal> = models.iter().collect();
    sorted.sort_by(|a, b| {
        b.total
            .cmp(&a.total)
            .then_with(|| {
                let bc = b.cost_usd.unwrap_or(0.0);
                let ac = a.cost_usd.unwrap_or(0.0);
                bc.partial_cmp(&ac).unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.model.cmp(&b.model))
    });
    let top = sorted[0];
    Some(Favorite {
        model: top.model.clone(),
        provider: top.provider.clone(),
        key: top.key.clone(),
        tokens: top.total,
        share: if total > 0 {
            top.total as f64 / total as f64
        } else {
            0.0
        },
        cost_usd: top.cost_usd,
    })
}

/// Canonical rollup key: "provider/model" when provider known, else bare model.
fn model_key(model: &str, provider: Option<&str>) -> String {
    match provider {
        Some(p) => format!("{p}/{model}"),
        None => model.to_string(),
    }
}

/// Cost accumulator (TS `CostAcc`, aggregate.ts:160): sums the known-priced
/// portion and remembers whether any part had unknown pricing, so one unpriced
/// model doesn't blank the bucket. `value()` returns the known floor, or None
/// only when everything seen was unknown.
#[derive(Debug, Clone, Default)]
struct CostAcc {
    known: f64,
    has_unknown: bool,
    known_count: usize,
}

impl CostAcc {
    fn new() -> Self {
        Self::default()
    }

    fn add(&mut self, value: Option<f64>) {
        match value {
            Some(c) if c.is_finite() => {
                self.known += c;
                self.known_count += 1;
            }
            _ => self.has_unknown = true,
        }
    }

    fn value(&self) -> Option<f64> {
        if self.known_count == 0 && self.has_unknown {
            None
        } else {
            Some(self.known)
        }
    }
}

/// Every bucket coerced to a finite, non-negative integer (TS `num` +
/// `finite`, aggregate.ts:223). A single malformed value from a provider must
/// not poison every rollup it touches. Rust's i64 is always integral and
/// finite, so only the non-negativity clamp remains.
fn finite(t: &TokenBreakdown) -> TokenBreakdown {
    TokenBreakdown {
        input: t.input.max(0),
        output: t.output.max(0),
        cache_read: t.cache_read.max(0),
        cache_write: t.cache_write.max(0),
        reasoning: t.reasoning.max(0),
    }
}

/// A cost we can actually add up (TS `cost`, aggregate.ts:248): non-finite
/// values (the Rust analogue of the TS string/NaN coercion hazards) are
/// unknown, not zero.
fn cost(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite())
}

/// Absorb rounding drift into the parts so the rollup still reconciles
/// (TS `absorbDrift`, aggregate.ts:194).
///
/// Proportional scaling rounds each part, so the parts can miss the session
/// total by a few tokens. For a shortfall, just credit the largest part. For
/// an excess, walk parts largest-first and debit buckets that have something
/// to give — a fixed target bucket would clamp at 0 and silently drop the
/// token.
fn absorb_drift(parts: &mut [TokenBreakdown], drift: i64) {
    if drift == 0 || parts.is_empty() {
        return;
    }
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(total_tokens(&parts[i])));
    if drift > 0 {
        parts[order[0]].input += drift;
        return;
    }
    let mut left = -drift;
    for &i in &order {
        for t in [
            &mut parts[i].input,
            &mut parts[i].output,
            &mut parts[i].cache_read,
            &mut parts[i].cache_write,
            &mut parts[i].reasoning,
        ] {
            if left == 0 {
                break;
            }
            let take = left.min(*t);
            *t -= take;
            left -= take;
        }
        if left == 0 {
            break;
        }
    }
    // every bucket was already zero: the excess is unrepresentable without
    // inventing a negative, so leave the parts short rather than go negative
}

/// `at = s.lastActiveAt || s.startedAt` — JS truthiness: 0 falls through.
fn active_at(s: &SessionUsage) -> i64 {
    if s.last_active_at != 0 {
        s.last_active_at
    } else {
        s.started_at
    }
}

/// Per-session day split (TS `daySlicesFor`, aggregate.ts:254). Takes the
/// already-normalized pieces the TS function reads off the boundary session.
fn day_slices_for(
    tokens: &TokenBreakdown,
    daily: Option<&[DaySlice]>,
    last_active_at: i64,
    started_at: i64,
) -> Option<(Vec<DaySlice>, bool)> {
    let s_total = total_tokens(tokens);
    if s_total <= 0 {
        return None;
    }
    let active = || {
        if last_active_at != 0 {
            last_active_at
        } else {
            started_at
        }
    };

    // TS `(s.daily ?? []).filter(...)`: a session with NO per-request slices
    // is the common case, and it falls through to the last-active-day branch
    // below — an accidental `daily?` here made every such session "undated"
    // instead (port bug caught by the P4 stats tests).
    let usable: Vec<&DaySlice> = daily
        .unwrap_or(&[])
        .iter()
        .filter(|d| is_valid_day_key(&d.day))
        .collect();
    if usable.is_empty() {
        let at = active();
        if at == 0 {
            return None;
        }
        return Some((
            vec![DaySlice {
                day: day_key(at),
                tokens: *tokens,
                cost_usd: None,
                exact: None,
            }],
            false,
        ));
    }

    let mut merged: IndexMap<String, (TokenBreakdown, bool)> = IndexMap::new();
    let mut sum = 0i64;
    for d in &usable {
        let t = &d.tokens;
        if total_tokens(t) <= 0 {
            continue;
        }
        let (tokens, exact) = merged
            .entry(d.day.clone())
            .or_insert((empty_tokens(), true));
        *tokens = add_tokens(tokens, t);
        *exact &= d.exact != Some(false);
        sum += total_tokens(t);
    }
    if sum <= 0 {
        let at = active();
        return if at != 0 {
            Some((
                vec![DaySlice {
                    day: day_key(at),
                    tokens: *tokens,
                    cost_usd: None,
                    exact: None,
                }],
                false,
            ))
        } else {
            None
        };
    }

    // Provider's day slices may not add up to the session total (rounding,
    // dropped rows). Put the remainder on the session's last-active day so
    // nothing is lost and the day totals reconcile with the session total.
    let mut slices: Vec<DaySlice> = merged
        .into_iter()
        .map(|(day, (tokens, exact))| DaySlice {
            day,
            tokens,
            cost_usd: None,
            exact: Some(exact),
        })
        .collect();

    if sum != s_total {
        let scale = s_total as f64 / sum as f64;
        for sl in &mut slices {
            sl.tokens = TokenBreakdown {
                input: js_round(sl.tokens.input as f64 * scale),
                output: js_round(sl.tokens.output as f64 * scale),
                cache_read: js_round(sl.tokens.cache_read as f64 * scale),
                cache_write: js_round(sl.tokens.cache_write as f64 * scale),
                reasoning: js_round(sl.tokens.reasoning as f64 * scale),
            };
        }
        let drift = s_total
            - slices
                .iter()
                .map(|sl| total_tokens(&sl.tokens))
                .sum::<i64>();
        let mut parts: Vec<TokenBreakdown> = slices.iter().map(|sl| sl.tokens).collect();
        absorb_drift(&mut parts, drift);
        for (sl, t) in slices.iter_mut().zip(parts.iter()) {
            sl.tokens = *t;
        }
        let at = active();
        let fallback_day = if at != 0 {
            day_key(at)
        } else {
            slices[slices.len() - 1].day.clone()
        };
        let target_idx = slices
            .iter()
            .position(|sl| sl.day == fallback_day)
            .unwrap_or(slices.len() - 1);
        slices[target_idx].exact = Some(false);
    }

    let exact = slices.iter().all(|sl| sl.exact != Some(false));
    Some((slices, exact))
}

/// The attribution row key: `JSON.stringify([harness, provider, account, model])`.
fn attribution_key(
    harness: &HarnessId,
    provider: Option<&str>,
    account: Option<&str>,
    model: &str,
) -> String {
    let tuple = (harness.as_str(), provider, account, model);
    serde_json::to_string(&tuple).unwrap_or_default()
}

/// The full rollup over every session (TS `aggregate`, aggregate.ts:311).
pub fn aggregate(all_sessions: &[SessionUsage]) -> Aggregate {
    let mut total_t = empty_tokens();
    let mut total_acc = CostAcc::new();
    let mut total_src: IndexMap<String, CostSource> = IndexMap::new();
    let mut exact_tokens = 0i64;
    let mut inexact_tokens = 0i64;
    let mut unpriced_tokens = 0i64;
    let mut undated_tokens = 0i64;
    let mut undated_sessions = 0i64;
    let mut by_harness: IndexMap<HarnessId, HarnessTotal> = IndexMap::new();
    let mut acc_harness: IndexMap<HarnessId, CostAcc> = IndexMap::new();
    let mut days: IndexMap<String, DayBucket> = IndexMap::new();
    let mut acc_day: IndexMap<String, CostAcc> = IndexMap::new();
    let mut models: IndexMap<String, ModelTotal> = IndexMap::new();
    let mut acc_model: IndexMap<String, CostAcc> = IndexMap::new();
    let mut providers: IndexMap<String, ProviderTotal> = IndexMap::new();
    let mut acc_provider: IndexMap<String, CostAcc> = IndexMap::new();
    let mut projects: IndexMap<String, ProjectTotal> = IndexMap::new();
    let mut acc_project: IndexMap<String, CostAcc> = IndexMap::new();
    // favorites: same model split per harness and per upstream
    let mut harness_models: IndexMap<HarnessId, IndexMap<String, ModelTotal>> = IndexMap::new();
    let mut acc_harness_model: IndexMap<String, CostAcc> = IndexMap::new();
    let mut provider_models: IndexMap<String, IndexMap<String, ModelTotal>> = IndexMap::new();
    let mut acc_provider_model: IndexMap<String, CostAcc> = IndexMap::new();
    // harness x upstream cross-tab
    let mut harness_providers: IndexMap<HarnessId, IndexMap<String, ProviderTotal>> =
        IndexMap::new();
    let mut acc_harness_provider: IndexMap<String, CostAcc> = IndexMap::new();
    let mut attribution: IndexMap<String, AttributionTotal> = IndexMap::new();
    let mut acc_attribution: IndexMap<String, CostAcc> = IndexMap::new();

    for entry in all_sessions {
        // Normalize the whole session at the boundary (TS aggregate.ts:342):
        // nothing past this line may assume the shape came from a well-behaved
        // provider. Rust's types already rule out null/shape-mismatch cases;
        // the numeric coercion survives as the clamp + cost finiteness pass.
        let tokens = finite(&entry.tokens);
        let session_models: Vec<ModelUsage> = entry
            .models
            .iter()
            .map(|m| {
                let mut m = m.clone();
                m.tokens = finite(&m.tokens);
                m.cost_usd = cost(m.cost_usd);
                m
            })
            .collect();
        let daily = entry.daily.as_ref().map(|daily| {
            daily
                .iter()
                .map(|d| {
                    let mut d = d.clone();
                    d.tokens = finite(&d.tokens);
                    // TS maps an absent cost to explicit null at this boundary
                    // (`cost(d.costUsd)` with undefined -> null).
                    d.cost_usd = Some(d.cost_usd.flatten().filter(|x| x.is_finite()));
                    d
                })
                .collect::<Vec<_>>()
        });
        let session_cost = cost(entry.cost_usd);

        // harness rollup
        let h = by_harness
            .entry(entry.harness.clone())
            .or_insert(HarnessTotal {
                tokens: empty_tokens(),
                total: 0,
                cost_usd: Some(0.0),
                cost_has_unknown: false,
                sessions: 0,
            });
        h.tokens = add_tokens(&h.tokens, &tokens);
        h.total += total_tokens(&tokens);
        h.sessions += 1;
        acc_harness
            .entry(entry.harness.clone())
            .or_default()
            .add(session_cost);

        // day rollup — prefer per-request slices so a long-lived session's
        // tokens land on the days they were actually spent
        let s_total = total_tokens(&tokens);
        let slices = day_slices_for(
            &tokens,
            daily.as_deref(),
            entry.last_active_at,
            entry.started_at,
        );
        match &slices {
            None => {
                // no usable timestamp anywhere: count it, but never invent a date
                undated_tokens += s_total;
                undated_sessions += 1;
            }
            Some((slice_list, exact)) => {
                if *exact {
                    exact_tokens += s_total;
                } else {
                    inexact_tokens += s_total;
                }
                for sl in slice_list {
                    let d = days.entry(sl.day.clone()).or_insert_with(|| DayBucket {
                        day: sl.day.clone(),
                        tokens: empty_tokens(),
                        total: 0,
                        cost_usd: Some(0.0),
                        sessions: 0,
                        by_harness: IndexMap::new(),
                        exact: true,
                    });
                    let sl_total = total_tokens(&sl.tokens);
                    d.tokens = add_tokens(&d.tokens, &sl.tokens);
                    d.total += sl_total;
                    *d.by_harness.entry(entry.harness.clone()).or_insert(0) += sl_total;
                    if !*exact {
                        d.exact = false;
                    }
                    // a session active on N days counts as active on each of
                    // them, so sum(day.sessions) counts session-DAYS
                    d.sessions += 1;
                    if let Some(Some(c)) = sl.cost_usd {
                        acc_day.entry(sl.day.clone()).or_default().add(Some(c));
                    }
                }
                // Day cost: use per-slice costs when the provider gave them,
                // otherwise attribute the whole session cost to its
                // last-active day so day totals still reconcile.
                // (`day_slices_for` never carries per-slice costs, exactly
                // like the TS version, so the fallback is the live path.)
                if !slice_list.iter().any(|sl| sl.cost_usd.flatten().is_some())
                    && session_cost.is_some()
                {
                    let at = active_at(entry);
                    let last = slice_list.last();
                    let target = if at != 0 {
                        Some(day_key(at))
                    } else {
                        last.map(|l| l.day.clone())
                    };
                    if let Some(target) = target {
                        acc_day.entry(target).or_default().add(session_cost);
                    }
                }
            }
        }

        // per-model parts. A session with tokens MUST contribute to byModel,
        // even if every declared part is zero-token — otherwise the model
        // rollup silently loses tokens the grand total still counts.
        let declared: Vec<ModelUsage> = if !session_models.is_empty() {
            session_models
        } else {
            vec![ModelUsage {
                model: entry.model.clone(),
                provider: None,
                account: None,
                tokens,
                cost_usd: session_cost,
                cost_source: entry.cost_source,
                api_calls: None,
            }]
        };
        let mut parts: Vec<ModelUsage> = declared
            .into_iter()
            .filter(|m| total_tokens(&m.tokens) > 0)
            .collect();
        if parts.is_empty() && s_total > 0 {
            // fall back to the session's own totals so the rollup stays whole
            parts = vec![ModelUsage {
                model: entry.model.clone(),
                provider: None,
                account: None,
                tokens,
                cost_usd: session_cost,
                cost_source: entry.cost_source,
                api_calls: None,
            }];
        }
        let parts_total: i64 = parts.iter().map(|m| total_tokens(&m.tokens)).sum();
        let scale = if parts_total > 0 && s_total > 0 {
            s_total as f64 / parts_total as f64
        } else {
            1.0
        };
        let mut scaled: Vec<(ModelUsage, TokenBreakdown, Option<f64>)> = parts
            .into_iter()
            .map(|m| {
                let t = if scale == 1.0 {
                    m.tokens
                } else {
                    TokenBreakdown {
                        input: js_round(m.tokens.input as f64 * scale),
                        output: js_round(m.tokens.output as f64 * scale),
                        cache_read: js_round(m.tokens.cache_read as f64 * scale),
                        cache_write: js_round(m.tokens.cache_write as f64 * scale),
                        reasoning: js_round(m.tokens.reasoning as f64 * scale),
                    }
                };
                let m_cost = if scale == 1.0 {
                    m.cost_usd
                } else {
                    m.cost_usd.map(|c| c * scale)
                };
                (m, t, m_cost)
            })
            .collect();
        // absorb integer-rounding drift so rollups conserve exactly
        if scale != 1.0 && !scaled.is_empty() {
            let drift = s_total - scaled.iter().map(|(_, t, _)| total_tokens(t)).sum::<i64>();
            if drift != 0 {
                let mut tb: Vec<TokenBreakdown> = scaled.iter().map(|(_, t, _)| *t).collect();
                absorb_drift(&mut tb, drift);
                for (row, t) in scaled.iter_mut().zip(tb.iter()) {
                    row.1 = *t;
                }
            }
        }
        for (m, t, m_cost) in scaled {
            if m_cost.is_none() {
                unpriced_tokens += total_tokens(&t);
                if entry.cost_source != CostSource::Reported {
                    total_acc.has_unknown = true;
                    acc_harness
                        .get_mut(&entry.harness)
                        .expect("harness acc exists")
                        .has_unknown = true;
                }
            }
            let provider = m.provider.clone();
            let key = model_key(&m.model, provider.as_deref());
            let account = m.account.clone().or_else(|| entry.account.clone());
            let a_key = attribution_key(
                &entry.harness,
                provider.as_deref(),
                account.as_ref().map(|a| a.id.as_str()),
                &m.model,
            );
            let at = attribution
                .entry(a_key.clone())
                .or_insert_with(|| AttributionTotal {
                    key: a_key.clone(),
                    harness: entry.harness.clone(),
                    provider: provider.clone(),
                    account: account.clone(),
                    model: m.model.clone(),
                    tokens: empty_tokens(),
                    total: 0,
                    cost_usd: None,
                    cost_has_unknown: false,
                });
            at.tokens = add_tokens(&at.tokens, &t);
            at.total += total_tokens(&t);
            acc_attribution
                .entry(a_key.clone())
                .or_default()
                .add(m_cost);

            // model rollup, split by provider/model so the same model on
            // different upstreams stays distinct
            let mt = models.entry(key.clone()).or_insert_with(|| ModelTotal {
                key: key.clone(),
                model: m.model.clone(),
                provider: provider.clone(),
                harnesses: IndexSet::new(),
                tokens: empty_tokens(),
                total: 0,
                cost_usd: Some(0.0),
                cost_source: CostSource::Reported,
                cost_has_unknown: false,
            });
            mt.harnesses.insert(entry.harness.clone());
            mt.tokens = add_tokens(&mt.tokens, &t);
            mt.total += total_tokens(&t);
            {
                let a = acc_model.entry(key.clone()).or_default();
                a.add(m_cost);
                let cur = total_src.get(&key).copied();
                total_src.insert(
                    key.clone(),
                    match cur {
                        Some(c) => c.weakest(m.cost_source),
                        None => m.cost_source,
                    },
                );
            }

            // favorite-model rollups: per harness and (for the same model) per upstream
            {
                let hm = harness_models.entry(entry.harness.clone()).or_default();
                let hmt = hm.entry(key.clone()).or_insert_with(|| ModelTotal {
                    key: key.clone(),
                    model: m.model.clone(),
                    provider: provider.clone(),
                    harnesses: IndexSet::from([entry.harness.clone()]),
                    tokens: empty_tokens(),
                    total: 0,
                    cost_usd: Some(0.0),
                    cost_source: CostSource::Reported,
                    cost_has_unknown: false,
                });
                hmt.tokens = add_tokens(&hmt.tokens, &t);
                hmt.total += total_tokens(&t);
                let hm_key = format!("{}\u{0}{}", entry.harness, key);
                acc_harness_model.entry(hm_key).or_default().add(m_cost);
            }

            // provider rollup
            if let Some(provider) = &provider {
                let pt2 = providers
                    .entry(provider.clone())
                    .or_insert_with(|| ProviderTotal {
                        provider: provider.clone(),
                        harnesses: IndexSet::new(),
                        models: IndexSet::new(),
                        tokens: empty_tokens(),
                        total: 0,
                        cost_usd: Some(0.0),
                        cost_has_unknown: false,
                    });
                pt2.harnesses.insert(entry.harness.clone());
                pt2.models.insert(m.model.clone());
                pt2.tokens = add_tokens(&pt2.tokens, &t);
                pt2.total += total_tokens(&t);
                acc_provider
                    .entry(provider.clone())
                    .or_default()
                    .add(m_cost);

                // harness x upstream cross-tab: which upstreams this harness used
                {
                    let hp = harness_providers.entry(entry.harness.clone()).or_default();
                    let hpe = hp.entry(provider.clone()).or_insert_with(|| ProviderTotal {
                        provider: provider.clone(),
                        harnesses: IndexSet::from([entry.harness.clone()]),
                        models: IndexSet::new(),
                        tokens: empty_tokens(),
                        total: 0,
                        cost_usd: Some(0.0),
                        cost_has_unknown: false,
                    });
                    hpe.harnesses.insert(entry.harness.clone());
                    hpe.models.insert(m.model.clone());
                    hpe.tokens = add_tokens(&hpe.tokens, &t);
                    hpe.total += total_tokens(&t);
                    let hpk = format!("{}\u{0}{}", entry.harness, provider);
                    acc_harness_provider.entry(hpk).or_default().add(m_cost);
                }

                // provider favorites
                {
                    let pm = provider_models.entry(provider.clone()).or_default();
                    let pmt = pm.entry(m.model.clone()).or_insert_with(|| ModelTotal {
                        key: m.model.clone(),
                        model: m.model.clone(),
                        provider: Some(provider.clone()),
                        harnesses: IndexSet::from([entry.harness.clone()]),
                        tokens: empty_tokens(),
                        total: 0,
                        cost_usd: Some(0.0),
                        cost_source: CostSource::Reported,
                        cost_has_unknown: false,
                    });
                    pmt.harnesses.insert(entry.harness.clone());
                    pmt.tokens = add_tokens(&pmt.tokens, &t);
                    pmt.total += total_tokens(&t);
                    let pm_key = format!("{provider}\u{0}{}", m.model);
                    acc_provider_model.entry(pm_key).or_default().add(m_cost);
                }
            }
        }

        // project rollup
        let pkey = if entry.project.is_empty() {
            format!("({})", entry.harness)
        } else {
            entry.project.clone()
        };
        let pt = projects
            .entry(pkey.clone())
            .or_insert_with(|| ProjectTotal {
                project: pkey.clone(),
                tokens: 0,
                cost_usd: Some(0.0),
                sessions: 0,
            });
        pt.tokens += s_total;
        pt.sessions += 1;
        acc_project.entry(pkey).or_default().add(session_cost);

        // grand totals
        total_t = add_tokens(&total_t, &tokens);
        total_acc.add(session_cost);
        // tokens with no price at all, so the headline cost can say it is a
        // floor. Counted from the normalized session: a second pass over the
        // raw input re-introduced every shape assumption the boundary removed.
    }

    // undated tokens are the least exact of all, so they count as inexact —
    // this keeps exactTokens + inexactTokens === grandTotal
    inexact_tokens += undated_tokens;

    // finalize costs: known floor per bucket, null only when fully unknown
    for (id, a) in &acc_harness {
        if let Some(b) = by_harness.get_mut(id) {
            b.cost_usd = a.value();
            b.cost_has_unknown = a.has_unknown;
        }
    }
    for (day, a) in &acc_day {
        if let Some(b) = days.get_mut(day) {
            b.cost_usd = a.value();
        }
    }
    for (k, a) in &acc_model {
        if let Some(b) = models.get_mut(k) {
            b.cost_usd = a.value();
            b.cost_has_unknown = a.has_unknown;
        }
    }
    for (k, a) in &acc_provider {
        if let Some(b) = providers.get_mut(k) {
            b.cost_usd = a.value();
            b.cost_has_unknown = a.has_unknown;
        }
    }
    for (k, a) in &acc_project {
        if let Some(b) = projects.get_mut(k) {
            b.cost_usd = a.value();
        }
    }
    for (k, a) in &acc_harness_model {
        if let Some((hid, mk)) = k.split_once('\u{0}')
            && let Some(b) = harness_models
                .get_mut(&HarnessId::new(hid))
                .and_then(|m| m.get_mut(mk))
        {
            b.cost_usd = a.value();
            b.cost_has_unknown = a.has_unknown;
        }
    }
    for (k, a) in &acc_provider_model {
        if let Some((pid, mk)) = k.split_once('\u{0}')
            && let Some(b) = provider_models.get_mut(pid).and_then(|m| m.get_mut(mk))
        {
            b.cost_usd = a.value();
            b.cost_has_unknown = a.has_unknown;
        }
    }
    for (k, a) in &acc_harness_provider {
        if let Some((hid, pid)) = k.split_once('\u{0}')
            && let Some(b) = harness_providers
                .get_mut(&HarnessId::new(hid))
                .and_then(|m| m.get_mut(pid))
        {
            b.cost_usd = a.value();
            b.cost_has_unknown = a.has_unknown;
        }
    }
    let total_cost = total_acc.value();
    for (key, a) in &acc_attribution {
        if let Some(row) = attribution.get_mut(key) {
            row.cost_usd = a.value();
            row.cost_has_unknown = a.has_unknown;
        }
    }

    // A model's costSource is the weakest source that fed it, so the UI can
    // tell a harness-reported figure from one resting on an assumed 1.0
    // multiplier.
    for (k, src) in &total_src {
        if let Some(b) = models.get_mut(k) {
            b.cost_source = *src;
        }
    }

    let sort_models = |m: &IndexMap<String, ModelTotal>| -> Vec<ModelTotal> {
        let mut v: Vec<ModelTotal> = m.values().cloned().collect();
        v.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.model.cmp(&b.model)));
        v
    };

    let mut by_day: Vec<DayBucket> = days.into_values().collect();
    by_day.sort_by(|a, b| a.day.cmp(&b.day));
    let mut by_model: Vec<ModelTotal> = models.into_values().collect();
    by_model.sort_by_key(|m| std::cmp::Reverse(m.total));
    let mut by_provider: Vec<ProviderTotal> = providers.into_values().collect();
    by_provider.sort_by_key(|p| std::cmp::Reverse(p.total));
    let mut by_project: Vec<ProjectTotal> = projects.into_values().collect();
    by_project.sort_by_key(|p| std::cmp::Reverse(p.tokens));
    let mut by_attribution: Vec<AttributionTotal> = attribution.into_values().collect();
    by_attribution.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.key.cmp(&b.key)));

    let grand_total = total_tokens(&total_t);

    Aggregate {
        total_tokens: total_t,
        grand_total,
        total_cost_usd: total_cost,
        total_cost_has_unknown: total_acc.has_unknown,
        unpriced_tokens,
        unpriced_share: if grand_total > 0 {
            unpriced_tokens as f64 / grand_total as f64
        } else {
            0.0
        },
        session_count: all_sessions.len(),
        by_harness,
        by_day,
        by_model,
        by_provider,
        by_project,
        by_attribution,
        by_harness_model: harness_models
            .into_iter()
            .map(|(h, m)| (h, sort_models(&m)))
            .collect(),
        by_provider_model: provider_models
            .into_iter()
            .map(|(p, m)| (p, sort_models(&m)))
            .collect(),
        by_harness_provider: harness_providers
            .into_iter()
            .map(|(h, m)| {
                let mut v: Vec<ProviderTotal> = m.into_values().collect();
                v.sort_by(|a, b| {
                    b.total
                        .cmp(&a.total)
                        .then_with(|| a.provider.cmp(&b.provider))
                });
                (h, v)
            })
            .collect(),
        day_exactness: DayExactness {
            exact_tokens,
            inexact_tokens,
        },
        undated_tokens,
        undated_sessions,
    }
}

/// Local midnight of `now_ms` minus `(days_back - 1)` days, as epoch ms
/// (TS `sessionsSince`/`clipSessionsToRange` cutoffs: setHours(0,0,0,0) then
/// setDate(getDate() - (days-1))).
fn cutoff_ms(now_ms: i64, days_back: i64) -> i64 {
    let now = chrono::Local
        .timestamp_millis_opt(now_ms)
        .single()
        .expect("representable now");
    let date = now.date_naive() - chrono::Duration::days(days_back - 1);
    chrono::Local
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).expect("midnight"))
        .earliest()
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

/// Local midnight of a "YYYY-MM-DD" key, as epoch ms (TS
/// `new Date(\`${day}T00:00:00\`).getTime()`). Invalid keys yield None.
fn day_key_to_ms(day: &str) -> Option<i64> {
    if !is_valid_day_key(day) {
        return None;
    }
    let date = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    chrono::Local
        .from_local_datetime(&date.and_hms_opt(0, 0, 0)?)
        .earliest()
        .map(|d| d.timestamp_millis())
}

/// Filter sessions to the last N calendar days (including today) (TS
/// `sessionsSince`, aggregate.ts:688).
///
/// Uses per-request day slices when present, so a long-lived session that is
/// still within range on its last day is kept even when it started long before
/// the cutoff. Falls back to lastActiveAt/startedAt.
pub fn sessions_since(sessions: &[SessionUsage], days_back: i64, now_ms: i64) -> Vec<SessionUsage> {
    let cutoff = cutoff_ms(now_ms, days_back);
    sessions
        .iter()
        .filter(|s| {
            let recent = if s.last_active_at != 0 {
                s.last_active_at
            } else {
                s.started_at
            };
            if recent >= cutoff {
                return true;
            }
            let Some(daily) = &s.daily else {
                return false;
            };
            daily
                .iter()
                .any(|d| day_key_to_ms(&d.day).is_some_and(|t| t >= cutoff))
        })
        .cloned()
        .collect()
}

/// Restrict sessions to a day window, trimming per-request day slices too
/// (TS `clipSessionsToRange`, aggregate.ts:716).
///
/// Without this, a session that spans 60 days but is still active today passes
/// `sessions_since` and then contributes all 60 days of tokens to a "last 30
/// days" view. Sessions with no day slices are returned untouched.
///
/// Session-level `costUsd` is scaled by the retained token share; where that
/// would misreport a harness-reported figure we drop to null rather than print
/// a confidently wrong number.
pub fn clip_sessions_to_range(
    sessions: &[SessionUsage],
    days_back: i64,
    now_ms: i64,
) -> Vec<SessionUsage> {
    let cutoff = cutoff_ms(now_ms, days_back);
    let in_window = |day: &str| day_key_to_ms(day).is_some_and(|t| t >= cutoff);

    let mut out: Vec<SessionUsage> = Vec::new();
    for s in sessions {
        let Some(daily) = &s.daily else {
            out.push(s.clone());
            continue;
        };
        if daily.is_empty() {
            out.push(s.clone());
            continue;
        }
        let kept: Vec<&DaySlice> = daily.iter().filter(|d| in_window(&d.day)).collect();
        if kept.is_empty() {
            continue;
        }
        if kept.len() == daily.len() {
            out.push(s.clone());
            continue;
        }

        let all_mass: i64 = daily.iter().map(|d| total_tokens(&d.tokens)).sum();
        let kept_mass: i64 = kept.iter().map(|d| total_tokens(&d.tokens)).sum();
        let s_total = total_tokens(&s.tokens);
        if all_mass <= 0 || kept_mass <= 0 {
            // no in-window mass: the session contributes nothing to this range
            continue;
        }

        // The share of the SESSION's tokens that fell in the window is the
        // share of the day-slice MASS that fell in the window. Prorating by
        // keptMass/sTotal instead assumes sum(daily) == s.tokens, which
        // providers do not guarantee, and an inflated mass produced a 7d card
        // claiming 4.48B tokens and $717 when the truth was 2.31B / $107.
        let mass_share = (kept_mass as f64 / all_mass as f64).clamp(0.0, 1.0);
        let target = js_round(s_total as f64 * mass_share);
        let mut kept_raw: Vec<DaySlice> = kept
            .iter()
            .map(|d| DaySlice {
                day: d.day.clone(),
                tokens: d.tokens,
                cost_usd: d.cost_usd,
                exact: d.exact,
            })
            .collect();
        if kept_mass > 0 && target > 0 && target != kept_mass {
            let scale = target as f64 / kept_mass as f64;
            for d in &mut kept_raw {
                d.tokens = TokenBreakdown {
                    input: js_round(d.tokens.input as f64 * scale),
                    output: js_round(d.tokens.output as f64 * scale),
                    cache_read: js_round(d.tokens.cache_read as f64 * scale),
                    cache_write: js_round(d.tokens.cache_write as f64 * scale),
                    reasoning: js_round(d.tokens.reasoning as f64 * scale),
                };
            }
            let drift = target
                - kept_raw
                    .iter()
                    .map(|d| total_tokens(&d.tokens))
                    .sum::<i64>();
            let mut parts: Vec<TokenBreakdown> = kept_raw.iter().map(|d| d.tokens).collect();
            absorb_drift(&mut parts, drift);
            for (d, t) in kept_raw.iter_mut().zip(parts.iter()) {
                d.tokens = *t;
            }
        }
        let mut tokens = empty_tokens();
        for d in &kept_raw {
            tokens = add_tokens(&tokens, &d.tokens);
        }
        if total_tokens(&tokens) <= 0 {
            continue;
        }

        // A harness-reported cost is a single all-or-nothing figure for the
        // whole session; prorating it would invent a number the harness never
        // stated, and keeping it unprorated would charge the whole session to
        // a partial window. So: null it, and downgrade the source so nothing
        // downstream presents the prorated models as 'reported'.
        let prorated = s.cost_source != CostSource::Reported;
        out.push(SessionUsage {
            tokens,
            daily: Some(kept_raw),
            cost_usd: match s.cost_usd {
                None => None,
                Some(_) if !prorated => None,
                Some(c) => Some(c * mass_share),
            },
            cost_source: match s.cost_usd {
                None => s.cost_source,
                Some(_) if prorated => s.cost_source,
                Some(_) => CostSource::Unknown,
            },
            models: s
                .models
                .iter()
                .map(|m| {
                    if total_tokens(&m.tokens) <= 0 {
                        return m.clone();
                    }
                    let mut m = m.clone();
                    m.tokens = TokenBreakdown {
                        input: js_round(m.tokens.input as f64 * mass_share),
                        output: js_round(m.tokens.output as f64 * mass_share),
                        cache_read: js_round(m.tokens.cache_read as f64 * mass_share),
                        cache_write: js_round(m.tokens.cache_write as f64 * mass_share),
                        reasoning: js_round(m.tokens.reasoning as f64 * mass_share),
                    };
                    m.cost_usd = m.cost_usd.map(|c| c * mass_share);
                    if m.cost_usd.is_some() && m.cost_source == CostSource::Reported {
                        m.cost_source = CostSource::Estimated;
                    }
                    m
                })
                .collect(),
            ..s.clone()
        });
    }
    out
}

pub fn harness_label(harnesses: &[HarnessResult], id: &HarnessId) -> String {
    harnesses
        .iter()
        .find(|h| h.id == *id)
        .map(|h| h.name.clone())
        .unwrap_or_else(|| id.0.clone())
}
