//! Ported 1:1 from the TS repo's `packages/harnesses/src/usage-buckets.ts`.

use indexmap::IndexMap;
use tokenwhor_core::types::{
    AccountRef, CostSource, DayBuckets, DaySlice, ModelUsage, TokenBreakdown, add_tokens,
    empty_tokens, total_tokens,
};

use crate::attribution::attribution_key;
use crate::pricing::estimate_cost_classified;

/// Per-request accumulator. All three attribution dimensions form the key
/// (TS `UsageBuckets`, usage-buckets.ts:8). Insertion order is preserved
/// (TS Map) so tie-broken sorts stay deterministic.
pub struct UsageBuckets {
    parts: IndexMap<String, ModelUsage>,
    days: DayBuckets,
}

/// The `summary` getter shape (TS usage-buckets.ts:33).
#[derive(Debug, Clone, PartialEq)]
pub struct UsageSummary {
    pub models: Vec<ModelUsage>,
    pub tokens: TokenBreakdown,
    pub cost_usd: Option<f64>,
    pub cost_source: CostSource,
    pub daily: Option<Vec<DaySlice>>,
}

/// A reported cost counts only when finite and non-negative; anything else
/// falls through to estimation (TS usage-buckets.ts:16).
fn reported_cost(reported: Option<f64>) -> Option<f64> {
    reported.filter(|c| c.is_finite() && *c >= 0.0)
}

impl UsageBuckets {
    pub fn new() -> Self {
        UsageBuckets {
            parts: IndexMap::new(),
            days: DayBuckets::new(),
        }
    }

    /// Add one request's tokens under its (provider, model, account) key.
    /// `ts` defaults to 0 in TS, which `DayBuckets` drops — `None` here.
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        model: &str,
        provider: Option<&str>,
        account: Option<AccountRef>,
        delta: TokenBreakdown,
        ts: Option<i64>,
        reported_cost_usd: Option<f64>,
    ) {
        if total_tokens(&delta) <= 0 {
            return;
        }
        let key = attribution_key(provider, model, account.as_ref());
        // Estimation prices output EXCLUDING reasoning — the breakdown is
        // disjoint, but vendors that fold reasoning into output bill it at
        // the output price, so subtract it before pricing (usage-buckets.ts:15).
        let priced = TokenBreakdown {
            output: (delta.output - delta.reasoning).max(0),
            ..delta
        };
        let (cost_usd, cost_source) = match reported_cost(reported_cost_usd) {
            Some(c) => (Some(c), CostSource::Reported),
            None => {
                let e = estimate_cost_classified(provider, model, &priced);
                (e.cost_usd, e.cost_source)
            }
        };
        match self.parts.get_mut(&key) {
            None => {
                self.parts.insert(
                    key,
                    ModelUsage {
                        model: model.to_string(),
                        provider: provider.map(str::to_string),
                        account,
                        tokens: delta,
                        cost_usd,
                        cost_source,
                        api_calls: None,
                    },
                );
            }
            Some(old) => {
                old.tokens = add_tokens(&old.tokens, &delta);
                old.cost_usd = match (old.cost_usd, cost_usd) {
                    (None, None) => None,
                    (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
                };
                // keep the WEAKER source across adds
                old.cost_source = old.cost_source.weakest(cost_source);
            }
        }
        self.days.add(ts, delta);
    }

    /// Model usages sorted by total tokens, descending (TS `models` getter).
    pub fn models(&self) -> Vec<ModelUsage> {
        let mut models: Vec<ModelUsage> = self.parts.values().cloned().collect();
        models.sort_by_key(|m| std::cmp::Reverse(total_tokens(&m.tokens)));
        models
    }

    /// Roll up models, tokens, cost and the daily split (TS `summary` getter).
    pub fn summary(&self) -> UsageSummary {
        let models = self.models();
        let known: Vec<f64> = models.iter().filter_map(|m| m.cost_usd).collect();
        let cost_source = models
            .iter()
            .fold(CostSource::Reported, |acc, m| acc.weakest(m.cost_source));
        let tokens = models
            .iter()
            .fold(empty_tokens(), |t, m| add_tokens(&t, &m.tokens));
        UsageSummary {
            models,
            tokens,
            cost_usd: if known.is_empty() {
                None
            } else {
                Some(known.iter().sum())
            },
            cost_source,
            daily: if self.days.size() > 0 {
                Some(self.days.slices())
            } else {
                None
            },
        }
    }
}

impl Default for UsageBuckets {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attribution::account_from_metadata;
    use serde_json::json;

    fn account(name: &str) -> AccountRef {
        account_from_metadata("codex", &json!({ "account_id": name })).unwrap()
    }

    #[test]
    fn respects_zero_reported_cost_and_provider_discounts() {
        // Ported from the TS backend test (backend.test.ts:613).
        let mut buckets = UsageBuckets::new();
        let now = Some(1_700_000_000_000i64);
        buckets.add(
            "gpt-5",
            Some("openai"),
            Some(account("a")),
            TokenBreakdown {
                input: 1_000_000,
                ..TokenBreakdown::default()
            },
            now,
            Some(0.0),
        );
        buckets.add(
            "gpt-5",
            Some("gmi"),
            Some(account("b")),
            TokenBreakdown {
                input: 1_000_000,
                ..TokenBreakdown::default()
            },
            now,
            None,
        );
        let models = buckets.models();
        let openai = models
            .iter()
            .find(|m| m.provider.as_deref() == Some("openai"))
            .unwrap();
        assert_eq!(openai.cost_usd, Some(0.0));
        assert_eq!(openai.cost_source, CostSource::Reported);
        let gmi = models
            .iter()
            .find(|m| m.provider.as_deref() == Some("gmi"))
            .unwrap();
        assert!((gmi.cost_usd.unwrap() - 0.375).abs() < 1e-9);
        assert_eq!(gmi.cost_source, CostSource::Estimated);
    }

    #[test]
    fn all_three_attribution_dimensions_form_the_key() {
        let mut buckets = UsageBuckets::new();
        let a = account("a");
        let b = account("b");
        buckets.add(
            "m",
            Some("gmi"),
            Some(a.clone()),
            TokenBreakdown {
                input: 100,
                ..Default::default()
            },
            None,
            None,
        );
        buckets.add(
            "m",
            Some("gmi"),
            Some(b),
            TokenBreakdown {
                input: 200,
                ..Default::default()
            },
            None,
            None,
        );
        buckets.add(
            "m",
            Some("openai"),
            Some(a.clone()),
            TokenBreakdown {
                input: 300,
                ..Default::default()
            },
            None,
            None,
        );
        buckets.add(
            "m2",
            Some("gmi"),
            Some(a),
            TokenBreakdown {
                input: 400,
                ..Default::default()
            },
            None,
            None,
        );
        assert_eq!(buckets.models().len(), 4);
    }

    #[test]
    fn zero_total_deltas_are_dropped_and_days_need_timestamps() {
        let mut buckets = UsageBuckets::new();
        buckets.add("m", None, None, TokenBreakdown::default(), Some(1), None);
        assert!(buckets.models().is_empty());
        buckets.add(
            "m",
            None,
            None,
            TokenBreakdown {
                input: 5,
                ..Default::default()
            },
            None,
            None,
        );
        let summary = buckets.summary();
        assert_eq!(summary.tokens.input, 5);
        assert!(
            summary.daily.is_none(),
            "no timestamped rows, no daily split"
        );
        buckets.add(
            "m",
            None,
            None,
            TokenBreakdown {
                input: 6,
                ..Default::default()
            },
            Some(1_700_000_000_000),
            None,
        );
        let daily = buckets.summary().daily.expect("timestamped row");
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].tokens.input, 6);
    }

    #[test]
    fn unknown_prices_stay_null_and_merge_as_zero_against_known() {
        // Same key, both adds unpriceable: null + null stays null (TS
        // usage-buckets.ts:23), and a later reported figure merges null as 0.
        let mut buckets = UsageBuckets::new();
        buckets.add(
            "mystery-model",
            None,
            None,
            TokenBreakdown {
                input: 100,
                ..Default::default()
            },
            None,
            None,
        );
        buckets.add(
            "mystery-model",
            None,
            None,
            TokenBreakdown {
                input: 100,
                ..Default::default()
            },
            None,
            None,
        );
        assert_eq!(buckets.models()[0].cost_usd, None);
        assert_eq!(buckets.models()[0].tokens.input, 200);

        let mut merged = UsageBuckets::new();
        merged.add(
            "mystery-model",
            None,
            None,
            TokenBreakdown {
                input: 100,
                ..Default::default()
            },
            None,
            None,
        );
        merged.add(
            "mystery-model",
            None,
            None,
            TokenBreakdown {
                input: 100,
                ..Default::default()
            },
            None,
            Some(2.0),
        );
        let m = &merged.models()[0];
        assert_eq!(m.cost_usd, Some(2.0));
        // an earlier unknown still poisons the source: rank[reported] > rank[unknown]
        // is false, so the key keeps the weaker label despite the known figure
        assert_eq!(m.cost_source, CostSource::Unknown);
    }

    #[test]
    fn summary_sums_known_costs_only_and_takes_the_weakest_source() {
        let mut buckets = UsageBuckets::new();
        let a = account("a");
        buckets.add(
            "gpt-5",
            Some("openai"),
            Some(a.clone()),
            TokenBreakdown {
                input: 1_000_000,
                ..Default::default()
            },
            None,
            Some(2.0),
        );
        buckets.add(
            "glm-5.3-flash",
            Some("some-new-gateway"),
            Some(a),
            TokenBreakdown {
                input: 1_000_000,
                ..Default::default()
            },
            None,
            None,
        );
        buckets.add(
            "mystery",
            None,
            None,
            TokenBreakdown {
                input: 10,
                ..Default::default()
            },
            None,
            None,
        );
        let summary = buckets.summary();
        // reported 2.0 + assumed 1.0x list on 1M input of glm-5.3-flash (0.3)
        // = 2.3; the unknown-priced model adds no cost but poisons the source
        assert!((summary.cost_usd.unwrap() - 2.3).abs() < 1e-9);
        assert_eq!(summary.cost_source, CostSource::Unknown);
        assert_eq!(summary.tokens.input, 1_000_000 + 1_000_000 + 10);
        // sorted by total tokens descending
        let totals: Vec<i64> = summary
            .models
            .iter()
            .map(|m| total_tokens(&m.tokens))
            .collect();
        let mut sorted = totals.clone();
        sorted.sort_by(|x, y| y.cmp(x));
        assert_eq!(totals, sorted);
    }

    #[test]
    fn negative_reported_costs_fall_back_to_estimation() {
        let mut buckets = UsageBuckets::new();
        buckets.add(
            "gpt-5",
            None,
            None,
            TokenBreakdown {
                input: 1_000_000,
                ..Default::default()
            },
            None,
            Some(-5.0),
        );
        let m = &buckets.models()[0];
        assert_eq!(m.cost_source, CostSource::Estimated);
        assert!((m.cost_usd.unwrap() - 1.25).abs() < 1e-9);
    }
}
