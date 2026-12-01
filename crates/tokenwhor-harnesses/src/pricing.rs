//! Ported 1:1 from the TS repo's `packages/harnesses/src/pricing.ts`.
//!
//! Approximate public API list prices (per 1M tokens). Only used when a
//! harness doesn't report cost itself — this is an *API-equivalent* estimate,
//! like ccusage/tokenmaxxing, not what you actually paid.

use tokenwhor_core::types::{CostSource, TokenBreakdown};

/// USD per 1M tokens (TS `Price`, pricing.ts:4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    /// Absent entries fall back to `input` at estimation time.
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
    /// Absent entries fall back to `output` at estimation time.
    pub reasoning: Option<f64>,
}

const fn price(input: f64, output: f64) -> Price {
    Price {
        input,
        output,
        cache_read: None,
        cache_write: None,
        reasoning: None,
    }
}

const fn price_cache(input: f64, output: f64, cache_read: f64) -> Price {
    Price {
        cache_read: Some(cache_read),
        ..price(input, output)
    }
}

const fn price_full(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Price {
    Price {
        cache_read: Some(cache_read),
        cache_write: Some(cache_write),
        ..price(input, output)
    }
}

const FREE: Price = Price {
    input: 0.0,
    output: 0.0,
    cache_read: Some(0.0),
    cache_write: Some(0.0),
    reasoning: Some(0.0),
};

/// The pattern table. Matching is by lowercase substring, except for the
/// literal `:free` suffix. First match wins —
/// keep specific entries above generic family entries (TS `PRICING`,
/// pricing.ts:20). The GENERIC ':free' suffix has to come first (it is the
/// broadest of the free entries) or it would shadow the model-specific entries
/// below and price them at list.
pub const PRICING: &[(&str, Price)] = &[
    // Explicitly free tiers.
    (":free", FREE),
    // e.g. meta/muse-spark-1.3-contributor
    ("contributor", FREE),
    ("minimax-m3-free", FREE),
    ("minimax-m3", price(0.3, 1.2)),
    // Anthropic
    ("claude-opus-4", price_full(15.0, 75.0, 1.5, 18.75)),
    ("claude-sonnet-5", price_full(3.0, 15.0, 0.3, 3.75)),
    ("claude-opus-5", price_full(15.0, 75.0, 1.5, 18.75)),
    ("claude-haiku-5", price_full(1.0, 5.0, 0.1, 1.25)),
    ("claude-sonnet-4", price_full(3.0, 15.0, 0.3, 3.75)),
    ("claude-3.5-sonnet", price_full(3.0, 15.0, 0.3, 3.75)),
    ("claude-3.5-haiku", price_full(0.8, 4.0, 0.08, 1.0)),
    ("claude-haiku-4", price_full(1.0, 5.0, 0.1, 1.25)),
    // OpenAI
    ("gpt-5-pro", price(15.0, 120.0)),
    ("gpt-5.1", price_cache(1.25, 10.0, 0.125)),
    ("gpt-5-codex", price_cache(1.25, 10.0, 0.125)),
    ("gpt-5", price_cache(1.25, 10.0, 0.125)),
    ("codex-mini", price_cache(1.5, 6.0, 0.375)),
    ("gpt-4.1-mini", price_cache(0.4, 1.6, 0.1)),
    ("gpt-4.1", price_cache(2.0, 8.0, 0.5)),
    ("gpt-4o-mini", price_cache(0.15, 0.6, 0.075)),
    ("gpt-4o", price_cache(2.5, 10.0, 1.25)),
    ("o4-mini", price_cache(1.1, 4.4, 0.275)),
    ("o3-mini", price_cache(1.1, 4.4, 0.55)),
    ("o3", price_cache(2.0, 8.0, 0.5)),
    ("o1", price_cache(15.0, 60.0, 7.5)),
    // Google
    ("gemini-2.5-pro", price_cache(1.25, 10.0, 0.31)),
    ("gemini-2.5-flash", price_cache(0.3, 2.5, 0.075)),
    ("gemini-2.0-flash", price_cache(0.1, 0.4, 0.025)),
    // x.ai
    ("grok-code-fast", price_cache(0.2, 1.5, 0.02)),
    ("grok-4-fast", price_cache(0.2, 0.5, 0.05)),
    ("grok-4", price_cache(3.0, 15.0, 0.75)),
    ("grok-3-mini", price(0.3, 0.5)),
    ("grok-3", price(3.0, 15.0)),
    // Moonshot Kimi
    ("kimi-k3", price_cache(0.6, 2.5, 0.15)),
    ("kimi", price_cache(0.6, 2.5, 0.15)),
    // DeepSeek (v3/v4 flash + pro naming variants)
    ("deepseek-v4.1-flash", price_cache(0.14, 0.28, 0.028)),
    ("deepseek-v4-flash", price_cache(0.14, 0.28, 0.028)),
    ("deepseek-v4-pro", price_cache(0.55, 2.19, 0.14)),
    // Zhipu GLM (z.ai / fireworks hosted)
    // fireworks path-style: glm-5p3-flash
    ("glm-5p3-flash", price_cache(0.3, 1.5, 0.075)),
    // glm-5.3-flash / GLM-5.3-Flash
    ("glm-5.3-flash", price_cache(0.3, 1.5, 0.075)),
    ("glm-4.5-air", price_cache(0.2, 1.1, 0.05)),
    ("glm-4.5", price_cache(0.6, 2.2, 0.15)),
    // glm-flash-latest / glm-5p3-flash family
    ("glm-flash", price_cache(0.3, 1.5, 0.075)),
    // approx, newest gen
    ("glm-5", price_cache(1.0, 4.0, 0.25)),
    // DeepSeek
    ("deepseek-chat", price_cache(0.27, 1.1, 0.07)),
    ("deepseek-reasoner", price_cache(0.55, 2.19, 0.14)),
    // Qwen
    ("qwen3-coder", price_cache(0.3, 1.2, 0.075)),
    ("qwen", price(0.4, 1.6)),
];

/// First-match-wins lookup over lowercased model names.
/// `None`/empty model is falsy in TS and resolves to no price.
pub fn price_for(model: Option<&str>) -> Option<&'static Price> {
    matched_price(model?).map(|(_, price)| price)
}

/// The matching table entry, including the family pattern used for the lookup.
pub fn matched_price(model: &str) -> Option<(&'static str, &'static Price)> {
    let m = model.to_lowercase();
    PRICING
        .iter()
        .find(|(pattern, _)| {
            if *pattern == ":free" {
                m.ends_with(pattern)
            } else {
                m.contains(pattern)
            }
        })
        .map(|(pattern, price)| (*pattern, price))
}

/// Per-provider price multipliers applied on top of model list prices, for
/// upstreams known to deviate from public list pricing. Multiplier 0 = served
/// free/included (subscription, contributor program). Absent = 1.0.
///
/// Keys are lowercased provider ids. Keep subscription aliases together: a
/// harness may report the same plan under several prefixes (`builtin:` vs
/// `account:`), and a missing alias silently bills list price for something
/// the user is actually paying a flat subscription for.
/// Order matters: `known_provider_ids()` reports it, mirroring TS
/// `Object.keys` insertion order.
pub const PROVIDER_MULTIPLIER: &[(&str, f64)] = &[
    // z.ai official API list price is well below Anthropic/OpenAI-style list; GLM flash tiers ~0.3x
    ("fireworks", 0.3),
    ("fireworks-ai", 0.3),
    ("gmi", 0.3),
    // Both prefixes identify the same z.ai GLM coding-plan subscription.
    ("builtin:zai-start-plan", 0.0),
    ("account:zai-start-plan", 0.0),
    ("zai", 0.0),
    ("z.ai", 0.0),
    ("zai-coding-plan", 0.0),
    // subscription / free gateway accounts
    ("opencode", 0.0),
    ("cline", 0.0),
    ("cline-free", 0.0),
    ("commandcode", 0.0),
    ("command-code", 0.0),
    // OpenRouter passes the underlying model's price through, so 1.0 is correct —
    // listed explicitly so it is a decision rather than a fallthrough, and so it
    // shows up in the "known multiplier" audit instead of the unknown bucket.
    ("openrouter", 1.0),
    // Nebius and other pass-through gateways
    ("nebius", 1.0),
    ("new-provider", 1.0),
    ("anthropic", 1.0),
    ("openai", 1.0),
    ("google", 1.0),
    ("zed.dev", 1.0),
];

fn multiplier_for(key: &str) -> Option<f64> {
    PROVIDER_MULTIPLIER
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| *v)
}

/// Provider ids with an explicit multiplier decision (TS `knownProviderIds`,
/// pricing.ts:143).
pub fn known_provider_ids() -> Vec<&'static str> {
    PROVIDER_MULTIPLIER.iter().map(|(k, _)| *k).collect()
}

/// The knowledge classification of one cost figure (TS
/// `estimateCostClassified` return shape, pricing.ts:175).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CostEstimate {
    pub cost_usd: Option<f64>,
    pub cost_source: CostSource,
}

/// API-equivalent cost in USD for a specific (provider, model), or `None`
/// when unknown (TS `estimateCostFor`, pricing.ts:154).
///
/// `assumed_multiplier` reports whether the provider had NO table entry, in
/// which case 1.0 was assumed. Callers surface that as its own costSource so
/// a guess is never displayed with the same confidence as a known discount.
///
/// An empty provider string is falsy in TS (`provider ? … : undefined`) and
/// therefore treated exactly like an absent one: no lookup, not "assumed".
pub fn estimate_cost_for(
    provider: Option<&str>,
    model: &str,
    tokens: &TokenBreakdown,
    assumed_multiplier: Option<&mut bool>,
) -> Option<f64> {
    let base = estimate_cost(model, tokens)?;
    let key = provider.filter(|p| !p.is_empty()).map(str::to_lowercase);
    let mult = key.as_deref().and_then(multiplier_for);
    if let Some(flag) = assumed_multiplier {
        *flag = key.is_some() && mult.is_none();
    }
    Some(base * mult.unwrap_or(1.0))
}

/// Estimate cost and classify how much we actually know (TS
/// `estimateCostClassified`, pricing.ts:175).
///
/// Distinguishes "we know this price and this provider's discount" from "we
/// guessed 1.0 because there was no table entry" — both produce a number, but
/// only one deserves to be shown without a caveat.
pub fn estimate_cost_classified(
    provider: Option<&str>,
    model: &str,
    tokens: &TokenBreakdown,
) -> CostEstimate {
    let mut assumed = false;
    let cost_usd = estimate_cost_for(provider, model, tokens, Some(&mut assumed));
    if cost_usd.is_none() {
        return CostEstimate {
            cost_usd: None,
            cost_source: CostSource::Unknown,
        };
    }
    CostEstimate {
        cost_usd,
        cost_source: if assumed {
            CostSource::Assumed
        } else {
            CostSource::Estimated
        },
    }
}

/// API-equivalent cost in USD, or `None` when the model has no known price
/// (TS `estimateCost`, pricing.ts:187). Cache buckets default to the input
/// price and reasoning to the output price, exactly like the TS `??` chain.
pub fn estimate_cost(model: &str, tokens: &TokenBreakdown) -> Option<f64> {
    let p = price_for(Some(model))?;
    let per = 1_000_000.0;
    Some(
        (tokens.input as f64 * p.input
            + tokens.output as f64 * p.output
            + tokens.cache_read as f64 * p.cache_read.unwrap_or(p.input)
            + tokens.cache_write as f64 * p.cache_write.unwrap_or(p.input)
            + tokens.reasoning as f64 * p.reasoning.unwrap_or(p.output))
            / per,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::types::TokenBreakdown;

    fn t(input: i64, output: i64) -> TokenBreakdown {
        TokenBreakdown {
            input,
            output,
            ..TokenBreakdown::default()
        }
    }

    #[test]
    fn matched_price_exposes_the_pattern_and_the_same_lookup_rate() {
        let (pattern, rate) = matched_price("vendor/GLM-5.3-FLASH").unwrap();
        assert_eq!(pattern, "glm-5.3-flash");
        assert_eq!(rate.input, 0.3);
        assert_eq!(price_for(Some("vendor/GLM-5.3-FLASH")), Some(rate));
        assert_eq!(matched_price("openai/gpt-5:free").unwrap().0, ":free");
        assert!(matched_price("unlisted-model").is_none());
    }

    #[test]
    fn free_tier_patterns_are_not_shadowed_by_the_generic_free_suffix() {
        // Ported from the TS invariants test (invariants.test.ts:546).
        assert!(price_for(Some("minimax/minimax-m3")).unwrap().output > 0.0);
        assert!(price_for(Some("gpt-5:free-preview")).unwrap().output > 0.0);
        assert_eq!(
            price_for(Some("minimax/minimax-m3-free")).unwrap().output,
            0.0
        );
        assert_eq!(
            price_for(Some("meta/muse-spark-1.3-contributor"))
                .unwrap()
                .input,
            0.0
        );
        assert_eq!(
            price_for(Some("meituan/longcat-2.0:free")).unwrap().output,
            0.0
        );
    }

    #[test]
    fn the_same_model_resolves_on_every_namespacing_a_harness_emits() {
        // Ported from the TS invariants test (invariants.test.ts:553).
        let p = price_for(Some("glm-5.3-flash")).unwrap();
        for m in [
            "GLM-5.3-Flash",
            "zai-org/GLM-5.3-Flash",
            "z-ai/glm-5.3-flash",
        ] {
            assert_eq!(price_for(Some(m)).unwrap(), p, "{m}");
        }
    }

    #[test]
    fn subscription_aliases_all_resolve_to_free() {
        // Ported from the TS invariants test (invariants.test.ts:561).
        // Apply the subscription multiplier to both aliases.
        let tokens = t(1_000_000, 1_000_000);
        assert_eq!(
            estimate_cost_for(
                Some("builtin:zai-start-plan"),
                "GLM-5.3-Flash",
                &tokens,
                None
            ),
            Some(0.0)
        );
        assert_eq!(
            estimate_cost_for(
                Some("account:zai-start-plan"),
                "GLM-5.3-Flash",
                &tokens,
                None
            ),
            Some(0.0)
        );
        // ...and every other z.ai alias agrees (pricing.ts:118-122).
        for p in ["zai", "z.ai", "zai-coding-plan"] {
            assert_eq!(
                estimate_cost_for(Some(p), "glm-4.5", &tokens, None),
                Some(0.0)
            );
        }
        let ids = known_provider_ids();
        assert!(ids.contains(&"builtin:zai-start-plan"));
        assert!(ids.contains(&"account:zai-start-plan"));
    }

    #[test]
    fn a_missing_multiplier_entry_is_distinguishable_from_a_known_one() {
        // Ported from the TS invariants test (invariants.test.ts:567).
        let tokens = t(1_000_000, 0);
        let known = estimate_cost_classified(Some("gmi"), "glm-5.3-flash", &tokens);
        let unknown = estimate_cost_classified(Some("some-new-gateway"), "glm-5.3-flash", &tokens);
        assert_eq!(known.cost_source, CostSource::Estimated);
        assert_eq!(unknown.cost_source, CostSource::Assumed);
        assert!(unknown.cost_usd.unwrap() > known.cost_usd.unwrap());
        // An absent/empty provider is not "assumed" either (TS falsy provider).
        assert_eq!(
            estimate_cost_classified(None, "glm-5.3-flash", &tokens).cost_source,
            CostSource::Estimated
        );
    }

    #[test]
    fn the_same_model_on_different_upstreams_stays_distinct() {
        // Ported from the TS invariants test (invariants.test.ts:576).
        let tokens = t(1_000_000, 0);
        assert!(
            estimate_cost_for(Some("gmi"), "GLM-5.3-Flash", &tokens, None).unwrap()
                > estimate_cost_for(
                    Some("account:zai-start-plan"),
                    "GLM-5.3-Flash",
                    &tokens,
                    None
                )
                .unwrap()
        );
    }

    #[test]
    fn unknown_models_and_missing_inputs_have_no_price() {
        assert_eq!(price_for(None), None);
        assert_eq!(price_for(Some("")), None);
        assert_eq!(price_for(Some("brand-new-model")), None);
        assert_eq!(estimate_cost("brand-new-model", &t(1, 0)), None);
    }

    #[test]
    fn cache_and_reasoning_buckets_fall_back_to_their_family_price() {
        // grok-3 has no cacheRead price: cache read bills at the input price.
        let cache_read = TokenBreakdown {
            cache_read: 1_000_000,
            ..TokenBreakdown::default()
        };
        assert_eq!(estimate_cost("grok-3", &cache_read), Some(3.0));
        // kimi has no reasoning price: reasoning bills at the output price.
        let reasoning = TokenBreakdown {
            reasoning: 1_000_000,
            ..TokenBreakdown::default()
        };
        assert_eq!(estimate_cost("kimi", &reasoning), Some(2.5));
        // claude-opus-4 prices all five buckets explicitly.
        let full = TokenBreakdown {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 1_000_000,
            cache_write: 1_000_000,
            ..TokenBreakdown::default()
        };
        assert_eq!(
            estimate_cost("claude-opus-4", &full),
            Some(15.0 + 75.0 + 1.5 + 18.75)
        );
    }

    #[test]
    fn first_match_wins_between_overlapping_patterns() {
        // 'gpt-5-pro' must beat the later 'gpt-5' entry; 'codex-mini' keeps
        // its own price despite containing no earlier pattern.
        assert_eq!(price_for(Some("gpt-5-pro-2027")).unwrap().output, 120.0);
        assert_eq!(price_for(Some("gpt-5.1-preview")).unwrap().input, 1.25);
        assert_eq!(price_for(Some("codex-mini-latest")).unwrap().output, 6.0);
        // 'minimax-m3-free' sits above 'minimax-m3' — order is load-bearing.
        let ids: Vec<&str> = PRICING.iter().map(|(p, _)| *p).collect();
        assert!(
            ids.iter().position(|p| *p == ":free").unwrap()
                < ids.iter().position(|p| *p == "minimax-m3").unwrap()
        );
        assert!(
            ids.iter().position(|p| *p == "minimax-m3-free").unwrap()
                < ids.iter().position(|p| *p == "minimax-m3").unwrap()
        );
    }

    #[test]
    fn known_provider_ids_keeps_the_table_order() {
        let ids = known_provider_ids();
        assert_eq!(ids.len(), PROVIDER_MULTIPLIER.len());
        assert_eq!(ids[0], "fireworks");
        assert_eq!(ids[ids.len() - 1], "zed.dev");
    }
}
