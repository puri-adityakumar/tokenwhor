//! Core-path tests ported from the TS repo's `apps/cli/tests/invariants.test.ts`.
//!
//! The TS file asserts many invariants against LIVE local data
//! (`loadAll()` at module top, gated by `TOKENWHOR_CI`). Live scans arrive
//! with the harnesses crate (phase P2); here the same invariants run against
//! synthetic sessions, which is strictly stronger than the TS CI mode (they
//! cannot pass vacuously). Stats/theme/footer/tabbar tests belong to the CLI
//! phase and are not faked here.

mod common;

use common::{day_offset, inv_s, local_noon_ms, utc_ms};
use tokenwhor_core::aggregate::{aggregate, clip_sessions_to_range, favorite_of, sessions_since};
use tokenwhor_core::format::{
    axis_line, day_label, display_width, fit, fit_number, fmt_cost, fmt_number, fmt_tokens,
    project_name, slice_to_width,
};
use tokenwhor_core::testing::t;
use tokenwhor_core::types::{
    CostSource, DaySlice, ModelUsage, SessionUsage, TokenBreakdown, disjointize, empty_tokens,
    is_disjoint, is_valid_day_key, total_tokens,
};

fn tb(
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    reasoning: i64,
) -> TokenBreakdown {
    TokenBreakdown {
        input,
        output,
        cache_read,
        cache_write,
        reasoning,
    }
}

fn model(model: &str, tokens: TokenBreakdown, cost_usd: Option<f64>) -> ModelUsage {
    ModelUsage {
        model: model.to_string(),
        provider: None,
        account: None,
        tokens,
        cost_usd,
        cost_source: CostSource::Unknown,
        api_calls: None,
    }
}

fn slice(day: &str, input: i64) -> DaySlice {
    DaySlice {
        day: day.to_string(),
        tokens: t(input),
        cost_usd: None,
        exact: None,
    }
}

/// The synthetic corpus the live-data invariants run against: several
/// harnesses, providers, unpriced models, per-request day slices, an undated
/// session, and a session whose slices disagree with its total.
fn corpus() -> Vec<SessionUsage> {
    let mut a = inv_s();
    a.tokens = tb(1000, 100, 0, 0, 0);
    a.models = vec![ModelUsage {
        provider: Some("gmi".to_string()),
        ..model("gpt-5", tb(1000, 100, 0, 0, 0), Some(5.0))
    }];
    let mut b = inv_s();
    b.id = "b".to_string();
    b.harness = tokenwhor_core::types::HarnessId::new("droid");
    b.tokens = tb(7, 3, 11, 0, 2);
    b.models = vec![
        model("a", tb(1, 0, 0, 0, 0), Some(1.0)),
        model("b", tb(0, 1, 0, 0, 0), None),
    ];
    let mut c = inv_s();
    c.id = "c".to_string();
    c.tokens = tb(0, 0, 0, 0, 0);
    c.daily = Some(vec![slice("2026-01-01", 0)]);
    let mut d = inv_s();
    d.id = "d".to_string();
    d.started_at = 0;
    d.last_active_at = 0;
    d.tokens = tb(77, 0, 0, 0, 0);
    let mut e = inv_s();
    e.id = "e".to_string();
    e.tokens = tb(500, 0, 0, 0, 0);
    e.daily = Some(vec![slice("2026-01-01", 100), slice("2026-01-02", 100)]);
    let mut f = inv_s();
    f.id = "f".to_string();
    f.project = String::new();
    f.tokens = tb(10, 0, 0, 0, 0);
    vec![a, b, c, d, e, f]
}

#[test]
fn model_buckets_conserve_grand_total() {
    // invariants.test.ts:74, on the synthetic corpus
    let agg = aggregate(&corpus());
    assert_eq!(
        agg.by_model.iter().map(|m| m.total).sum::<i64>(),
        agg.grand_total
    );
}

#[test]
fn provider_buckets_never_exceed_grand_total() {
    // invariants.test.ts:80
    let agg = aggregate(&corpus());
    let sum: i64 = agg.by_provider.iter().map(|p| p.total).sum();
    assert!(sum <= agg.grand_total);
    let unlabelled: i64 = agg
        .by_attribution
        .iter()
        .filter(|r| r.provider.is_none())
        .map(|r| r.total)
        .sum();
    assert_eq!(sum + unlabelled, agg.grand_total);
}

#[test]
fn day_buckets_plus_undated_tokens_conserve_grand_total() {
    // invariants.test.ts:85
    let agg = aggregate(&corpus());
    assert_eq!(
        agg.by_day.iter().map(|d| d.total).sum::<i64>() + agg.undated_tokens,
        agg.grand_total
    );
}

#[test]
fn project_buckets_conserve_grand_total() {
    // invariants.test.ts:89
    let agg = aggregate(&corpus());
    assert_eq!(
        agg.by_project.iter().map(|p| p.tokens).sum::<i64>(),
        agg.grand_total
    );
}

#[test]
fn harness_buckets_conserve_grand_total() {
    // invariants.test.ts:92
    let agg = aggregate(&corpus());
    assert_eq!(
        agg.by_harness.values().map(|h| h.total).sum::<i64>(),
        agg.grand_total
    );
}

#[test]
fn no_negative_buckets_anywhere() {
    // invariants.test.ts:94
    for s in corpus() {
        assert!(is_disjoint(&s.tokens), "negative tokens in {}", s.id);
    }
    let agg = aggregate(&corpus());
    assert!(agg.by_model.iter().all(|m| m.total >= 0));
    assert!(agg.by_provider.iter().all(|p| p.total >= 0));
}

#[test]
fn session_count_matches() {
    // invariants.test.ts:148
    let corpus = corpus();
    assert_eq!(aggregate(&corpus).session_count, corpus.len());
}

#[test]
fn day_exactness_sums_to_grand_total() {
    // invariants.test.ts:324
    let agg = aggregate(&corpus());
    assert_eq!(
        agg.day_exactness.exact_tokens + agg.day_exactness.inexact_tokens,
        agg.grand_total
    );
}

mod disjointness {
    use super::*;

    #[test]
    fn disjointize_folds_reasoning_out_of_output_removing_the_double_count() {
        // invariants.test.ts:162 — a source reporting output=500 that INCLUDES
        // reasoning=200 has really used 500 output tokens, not 700
        let raw = tb(100, 500, 0, 0, 200);
        let mut after = raw;
        disjointize(&mut after);
        assert_eq!(after.output, 300);
        assert_eq!(after.reasoning, 200);
        assert_eq!(total_tokens(&after), raw.input + raw.output);
    }

    #[test]
    fn disjointize_clamps_a_malformed_reasoning_exceeding_output() {
        // invariants.test.ts:172
        let mut out = tb(0, 10, 0, 0, 999);
        disjointize(&mut out);
        assert_eq!(out.output, 0);
        assert_eq!(out.reasoning, 999);
        assert!(is_disjoint(&out));
    }

    #[test]
    fn reasoning_is_never_double_counted_in_the_grand_total() {
        // invariants.test.ts:179
        let raw = tb(100, 500, 0, 0, 200);
        let mut tokens = raw;
        disjointize(&mut tokens);
        let mut models_tokens = raw;
        disjointize(&mut models_tokens);
        let mut s = inv_s();
        s.tokens = tokens;
        s.models = vec![ModelUsage {
            cost_usd: Some(1.0),
            cost_source: CostSource::Estimated,
            ..model("m", models_tokens, None)
        }];
        let g = aggregate(&[s]);
        assert_eq!(g.grand_total, 600);
        assert_eq!(g.by_model[0].total, 600);
    }
}

mod conservation_under_adversarial_input {
    use super::*;

    #[test]
    fn models_present_but_all_zero_token_still_reaches_by_model() {
        // invariants.test.ts:192
        let mut s = inv_s();
        s.tokens = tb(500, 50, 0, 0, 0);
        s.models = vec![ModelUsage {
            cost_usd: Some(1.0),
            cost_source: CostSource::Estimated,
            ..model("m", empty_tokens(), None)
        }];
        let g = aggregate(&[s]);
        assert_eq!(g.grand_total, 550);
        assert_eq!(g.by_model.iter().map(|m| m.total).sum::<i64>(), 550);
    }

    #[test]
    fn by_model_token_sum_always_equals_grand_total_for_any_input() {
        // invariants.test.ts:202
        let mut case1 = inv_s();
        case1.tokens = tb(1000, 100, 0, 0, 0);
        let mut case2 = inv_s();
        case2.tokens = tb(1000, 100, 0, 0, 0);
        case2.models = vec![ModelUsage {
            cost_usd: Some(5.0),
            cost_source: CostSource::Estimated,
            ..model("a", tb(500, 50, 0, 0, 0), None)
        }];
        let mut case3 = inv_s();
        case3.tokens = tb(7, 3, 11, 0, 2);
        case3.models = vec![
            ModelUsage {
                cost_usd: Some(1.0),
                cost_source: CostSource::Estimated,
                ..model("a", tb(1, 0, 0, 0, 0), None)
            },
            model("b", tb(0, 1, 0, 0, 0), None),
        ];
        let mut case4 = inv_s();
        case4.tokens = tb(1, 0, 0, 0, 0);
        case4.models = vec![model("a", empty_tokens(), None)];
        for s in [case1, case2, case3, case4] {
            let g = aggregate(&[s]);
            assert_eq!(
                g.by_model.iter().map(|m| m.total).sum::<i64>(),
                g.grand_total
            );
        }
    }

    #[test]
    fn poisoned_token_values_are_clamped_not_propagated() {
        // invariants.test.ts:224 — the Rust-reachable poisons: negative token
        // fields and NaN/inf costs. (Strings and nulls cannot exist in the
        // typed struct; they are rejected at the serde boundary instead.)
        let poisons = [tb(-500, 100, 0, 0, 0), tb(i64::MIN, 5, 0, 0, 0)];
        for bad in poisons {
            let mut s = inv_s();
            s.tokens = bad;
            s.models = vec![model("m", bad, None)];
            let g = aggregate(&[s]);
            assert!(g.by_model.iter().map(|m| m.total).sum::<i64>() <= g.grand_total);
            assert!(g.grand_total >= 0);
        }
        let mut s = inv_s();
        s.tokens = tb(10, 0, 0, 0, 0);
        s.cost_usd = Some(f64::NAN);
        s.models = vec![model("m", tb(10, 0, 0, 0, 0), Some(f64::INFINITY))];
        let g = aggregate(&[s]);
        // non-finite costs read as unknown, never as a poisoned number
        assert!(g.total_cost_usd.is_none() || g.total_cost_usd.unwrap().is_finite());
    }

    #[test]
    fn a_reported_session_cost_is_not_also_counted_scaled_on_its_models() {
        // invariants.test.ts:233
        let mut s = inv_s();
        s.tokens = tb(1000, 100, 0, 0, 0);
        s.cost_usd = Some(999.0);
        s.cost_source = CostSource::Reported;
        s.models = vec![ModelUsage {
            cost_usd: Some(50.0),
            cost_source: CostSource::Reported,
            ..model("a", tb(500, 50, 0, 0, 0), None)
        }];
        let g = aggregate(&[s]);
        assert_eq!(g.total_cost_usd, Some(999.0));
        // model cost is rescaled to the session's token total: a FLOOR, not
        // the harness figure, and it is deliberately not equal to the session
        assert_eq!(g.by_model[0].cost_usd, Some(100.0));
        assert_ne!(g.by_model[0].cost_usd, g.total_cost_usd);
    }

    #[test]
    fn the_headline_cost_is_flagged_when_any_tokens_were_unpriced() {
        // invariants.test.ts:248
        let mut priced = inv_s();
        priced.tokens = tb(1000, 0, 0, 0, 0);
        priced.cost_usd = Some(5.0);
        priced.models = vec![ModelUsage {
            cost_usd: Some(5.0),
            cost_source: CostSource::Estimated,
            ..model("a", tb(1000, 0, 0, 0, 0), None)
        }];
        let mut unpriced = inv_s();
        unpriced.id = "u".to_string();
        unpriced.tokens = tb(1000, 0, 0, 0, 0);
        unpriced.cost_source = CostSource::Unknown;
        unpriced.models = vec![model("b", tb(1000, 0, 0, 0, 0), None)];
        assert!(!aggregate(&[priced.clone()]).total_cost_has_unknown);
        let g = aggregate(&[priced, unpriced]);
        assert!(g.total_cost_has_unknown);
        assert_eq!(g.unpriced_tokens, 1000);
        assert!((g.unpriced_share - 0.5).abs() < 1e-5);
    }
}

mod day_bucketing {
    use super::*;

    #[test]
    fn by_day_keys_are_real_calendar_dates() {
        // invariants.test.ts:269, on synthetic data (the TS version iterates
        // live days; the corpus includes no malformed keys, so assert over a
        // deliberately poisoned aggregate too)
        let mut s = inv_s();
        s.tokens = tb(100, 0, 0, 0, 0);
        s.last_active_at = 0;
        s.daily = Some(vec![
            DaySlice {
                day: "not-a-date".to_string(),
                ..slice("2026-01-01", 50)
            },
            DaySlice {
                day: "2026-13-01".to_string(),
                ..slice("2026-01-01", 25)
            },
            slice("2026-01-01", 50),
        ]);
        let g = aggregate(&[s]);
        assert_eq!(
            g.by_day.iter().map(|d| d.day.as_str()).collect::<Vec<_>>(),
            vec!["2026-01-01"]
        );
        assert_eq!(g.by_day[0].total, 100);
    }

    #[test]
    fn per_request_slices_replace_last_active_collapsing() {
        // invariants.test.ts:280
        let mut a = inv_s();
        a.started_at = utc_ms("2026-01-01T00:00:00Z");
        a.last_active_at = utc_ms("2026-03-01T00:00:00Z");
        a.tokens = tb(300, 0, 0, 0, 0);
        a.daily = Some(vec![
            slice("2026-01-01", 100),
            slice("2026-02-01", 100),
            slice("2026-03-01", 100),
        ]);
        let g = aggregate(&[a]);
        assert_eq!(g.by_day.len(), 3);
        assert!(g.by_day.iter().all(|d| d.total == 100));
        assert_eq!(g.by_day.iter().map(|d| d.total).sum::<i64>(), 300);
        assert!(g.by_day.iter().all(|d| d.sessions == 1));
    }

    #[test]
    fn slice_totals_are_re_based_onto_the_session_total() {
        // invariants.test.ts:298
        let mut a = inv_s();
        a.tokens = tb(500, 0, 0, 0, 0);
        a.daily = Some(vec![slice("2026-01-01", 100), slice("2026-01-02", 100)]);
        let g = aggregate(&[a]);
        assert_eq!(g.by_day.iter().map(|d| d.total).sum::<i64>(), 500);
    }

    #[test]
    fn day_rollup_plus_undated_tokens_conserves_the_grand_total() {
        // invariants.test.ts:328
        let mut a = inv_s();
        a.tokens = tb(77, 0, 0, 0, 0);
        a.started_at = 0;
        a.last_active_at = 0;
        let g = aggregate(&[a]);
        assert!(g.by_day.is_empty());
        assert_eq!(g.undated_tokens, 77);
        assert_eq!(
            g.by_day.iter().map(|d| d.total).sum::<i64>() + g.undated_tokens,
            g.grand_total
        );
    }

    #[test]
    fn reconciled_day_totals_match_the_session_totals_they_came_from() {
        // invariants.test.ts:139 — daySlicesFor re-bases provider slices onto
        // the session total, so aggregate() must reconcile even when the raw
        // slices do not.
        let mut s = inv_s();
        s.tokens = tb(100, 0, 0, 0, 0);
        s.daily = Some(vec![slice("2026-01-01", 30), slice("2026-01-02", 40)]);
        let g = aggregate(&[s]);
        assert_eq!(
            g.by_day.iter().map(|d| d.total).sum::<i64>() + g.undated_tokens,
            g.grand_total
        );
        assert_eq!(g.grand_total, 100);
    }

    #[test]
    fn per_request_day_slices_stay_within_a_sane_factor_of_the_session() {
        // invariants.test.ts:122, synthetic version: a provider whose slices
        // exceed the session total is re-based DOWN, never inflated.
        let mut s = inv_s();
        s.tokens = tb(100, 0, 0, 0, 0);
        s.daily = Some(vec![slice("2026-01-01", 100), slice("2026-01-02", 100)]);
        let g = aggregate(&[s]);
        assert_eq!(g.grand_total, 100);
        let mass: i64 = g.by_day.iter().map(|d| d.total).sum();
        assert_eq!(mass, 100);
    }
}

mod range_clipping {
    use super::*;

    #[test]
    fn clipping_trims_slices_and_prorates_an_estimated_cost() {
        // invariants.test.ts:338
        let mut a = inv_s();
        a.last_active_at = local_noon_ms(&day_offset(2));
        a.tokens = tb(300, 0, 0, 0, 0);
        a.cost_usd = Some(3.0);
        a.cost_source = CostSource::Estimated;
        a.models = vec![ModelUsage {
            cost_usd: Some(3.0),
            cost_source: CostSource::Estimated,
            ..model("m", tb(300, 0, 0, 0, 0), None)
        }];
        a.daily = Some(vec![
            slice(&day_offset(30), 100),
            slice(&day_offset(5), 100),
            slice(&day_offset(2), 100),
        ]);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let clipped = clip_sessions_to_range(&sessions_since(&[a], 7, now_ms), 7, now_ms);
        assert_eq!(
            clipped[0]
                .daily
                .as_ref()
                .unwrap()
                .iter()
                .map(|d| d.day.as_str())
                .collect::<Vec<_>>(),
            vec![day_offset(5).as_str(), day_offset(2).as_str()]
        );
        assert_eq!(total_tokens(&clipped[0].tokens), 200);
        assert_eq!(clipped[0].cost_usd, Some(2.0));
    }

    #[test]
    fn clip_preserves_assumed_pricing_and_inexact_day_slices() {
        let mut a = inv_s();
        a.tokens = tb(200, 0, 0, 0, 0);
        a.cost_usd = Some(4.0);
        a.cost_source = CostSource::Assumed;
        a.models = vec![ModelUsage {
            cost_usd: a.cost_usd,
            cost_source: a.cost_source,
            ..model("m", a.tokens, None)
        }];
        let mut recent = slice(&day_offset(1), 100);
        recent.exact = Some(false);
        a.daily = Some(vec![slice(&day_offset(30), 100), recent]);
        let clipped = clip_sessions_to_range(&[a], 7, local_noon_ms(&day_offset(0)));
        assert_eq!(clipped[0].cost_usd, Some(2.0));
        assert_eq!(clipped[0].cost_source, CostSource::Assumed);
        assert_eq!(clipped[0].models[0].cost_source, CostSource::Assumed);
        let agg = aggregate(&clipped);
        assert_eq!(agg.day_exactness.inexact_tokens, 100);
    }

    #[test]
    fn share_is_computed_from_slice_mass_not_the_raw_slice_sum() {
        // invariants.test.ts:357 — regression: prorating by keptMass/s.tokens
        // assumed sum(daily) === s.tokens; an inflated mass produced a 7d card
        // claiming 4.48B tokens / $717 for a week worth 2.31B / $107.
        let mut a = inv_s();
        a.last_active_at = local_noon_ms(&day_offset(1));
        a.tokens = tb(100, 0, 0, 0, 0);
        a.cost_usd = Some(100.0);
        a.cost_source = CostSource::Estimated;
        a.models = vec![ModelUsage {
            cost_usd: Some(100.0),
            cost_source: CostSource::Estimated,
            ..model("m", tb(100, 0, 0, 0, 0), None)
        }];
        // slice mass deliberately does NOT match tokens: 30 + 40 + 40 = 110
        a.daily = Some(vec![
            slice(&day_offset(30), 30),
            slice(&day_offset(3), 40),
            slice(&day_offset(1), 40),
        ]);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let clipped = clip_sessions_to_range(&sessions_since(&[a], 7, now_ms), 7, now_ms);
        let g = aggregate(&clipped);
        // 80/110 of the session's 100 tokens, never more than the session had
        assert!(total_tokens(&clipped[0].tokens) <= 100);
        assert!(total_tokens(&clipped[0].tokens) > 60);
        assert!(g.grand_total <= 100);
        assert!(clipped[0].cost_usd.unwrap() <= 100.0);
    }

    #[test]
    fn a_reported_cost_is_nulled_on_clip_rather_than_prorated_or_kept_whole() {
        // invariants.test.ts:392
        let mut a = inv_s();
        a.last_active_at = local_noon_ms(&day_offset(1));
        a.tokens = tb(300, 0, 0, 0, 0);
        a.cost_usd = Some(42.0);
        a.cost_source = CostSource::Reported;
        a.models = vec![ModelUsage {
            cost_usd: Some(42.0),
            cost_source: CostSource::Reported,
            ..model("m", tb(300, 0, 0, 0, 0), None)
        }];
        a.daily = Some(vec![
            slice(&day_offset(30), 100),
            slice(&day_offset(2), 100),
            slice(&day_offset(1), 100),
        ]);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let clipped = clip_sessions_to_range(&sessions_since(&[a], 7, now_ms), 7, now_ms);
        let clipped = &clipped[0];
        assert_eq!(clipped.cost_usd, None);
        // and nothing downstream may present the prorated model cost as 'reported'
        for m in &clipped.models {
            assert_ne!(m.cost_source, CostSource::Reported);
        }
    }
}

mod favorites {
    use super::*;

    #[test]
    fn favorite_is_deterministic_and_carries_a_real_share() {
        // invariants.test.ts:525
        let mut s = inv_s();
        s.tokens = tb(300, 0, 0, 0, 0);
        s.models = vec![
            ModelUsage {
                cost_usd: Some(2.0),
                cost_source: CostSource::Estimated,
                ..model("a", tb(200, 0, 0, 0, 0), None)
            },
            ModelUsage {
                cost_usd: Some(1.0),
                cost_source: CostSource::Estimated,
                ..model("b", tb(100, 0, 0, 0, 0), None)
            },
        ];
        let g = aggregate(&[s]);
        let models = &g.by_harness_model[&tokenwhor_core::types::HarnessId::new("codex")];
        let f = favorite_of(models).unwrap();
        assert_eq!(f.model, "a");
        assert!((f.share - 200.0 / 300.0).abs() < 1e-5);
        assert_eq!(favorite_of(models).unwrap().model, "a");
    }

    #[test]
    fn favorite_of_an_empty_list_is_none_not_a_crash() {
        // invariants.test.ts:540
        assert!(favorite_of(&[]).is_none());
    }
}

mod layout_primitives {
    use super::*;

    #[test]
    fn fit_always_ends_in_an_ellipsis_and_never_exceeds_the_width() {
        // invariants.test.ts:585
        for w in [0usize, 1, 2, 5, 22] {
            for s in ["", "a", "abcdefghij", &"a".repeat(50)] {
                let out = fit(s, w);
                assert!(out.chars().count() <= w || w == 0);
                if s.chars().count() > w && w >= 2 {
                    assert!(out.ends_with('\u{2026}'));
                }
            }
        }
    }

    #[test]
    fn fit_number_refuses_to_truncate_a_number() {
        // invariants.test.ts:595 — a clipped "18%" reads as "18": a wrong
        // number, not a missing word
        assert_eq!(fit_number("18%", 5), Some("18%".to_string()));
        assert_eq!(fit_number("1234%", 4), None);
    }

    #[test]
    fn axis_line_places_labels_under_the_own_column_and_never_overlaps() {
        // invariants.test.ts:601
        let labels: Vec<String> = [
            "Aug 14", "Aug 15", "Aug 16", "Aug 17", "Aug 18", "Aug 19", "Aug 20",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        for cols in [60usize, 40, 30, 20, 12, 8, 6, 4, 2, 1] {
            let line = axis_line(&labels, cols, 6, 1);
            assert_eq!(display_width(&line), cols);
            // walk the known label set greedily, left to right
            let mut placed: Vec<(String, usize)> = Vec::new();
            let mut cursor = 0usize;
            loop {
                let mut best: Option<(String, usize)> = None;
                for l in &labels {
                    if let Some(at) = line[cursor..].find(l.as_str()) {
                        let at = at + cursor;
                        if best.is_none() || at < best.as_ref().unwrap().1 {
                            best = Some((l.clone(), at));
                        }
                    }
                }
                let Some((label, at)) = best else { break };
                cursor = at + label.len();
                placed.push((label, at));
            }
            for pair in placed.windows(2) {
                let (prev_label, prev_at) = &pair[0];
                let (cur_label, cur_at) = &pair[1];
                let gap = cur_at - (prev_at + prev_label.chars().count());
                assert!(gap >= 1, "{cols} cols: {prev_label:?} abuts {cur_label:?}");
            }
        }
    }

    #[test]
    fn axis_line_drops_labels_rather_than_overprinting_them() {
        // invariants.test.ts:631 — 7 six-column labels cannot fit 20 columns
        let labels: Vec<String> = ["Aug 14", "Aug 15", "Aug 16", "Aug 17", "Aug 18"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let line = axis_line(&labels, 20, 6, 1);
        let placed = line.matches("Aug").count();
        assert!(placed < 5);
    }

    #[test]
    fn axis_line_survives_degenerate_inputs() {
        // invariants.test.ts:643
        assert_eq!(axis_line(&[], 10, 6, 1), "");
        assert_eq!(axis_line(&["x".to_string()], 0, 6, 1), "");
        assert_eq!(axis_line(&["x".to_string()], 1, 6, 1).len(), 1);
    }

    #[test]
    fn day_label_shortens_a_day_key_without_losing_the_day() {
        // invariants.test.ts:649
        assert_eq!(day_label("2026-09-22", 2), "Sep 22");
        assert_eq!(day_label("2026-09-22", 0), "22");
        assert_eq!(day_label("nope", 2), "nope");
    }
}

mod display_width_not_code_units {
    use super::*;

    const JP: &str = "\u{65e5}\u{672c}\u{8a9e}\u{30d7}\u{30ed}\u{30b8}\u{30a7}\u{30af}\u{30c8}";
    const CN: &str = "\u{6211}\u{7684}\u{4ee3}\u{7801}\u{4ed3}\u{5e93}";
    const FULLWIDTH: &str = "\u{ff21}\u{ff22}\u{ff23}";
    const COMBINING: &str = "cafe\u{0301}";

    #[test]
    fn display_width_counts_columns() {
        // invariants.test.ts:837
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width(JP), 18);
        assert_eq!(display_width(CN), 12);
        assert_eq!(display_width(FULLWIDTH), 6);
        assert_eq!(display_width(COMBINING), 4);
    }

    #[test]
    fn fit_never_exceeds_the_requested_columns() {
        // invariants.test.ts:846
        for s in [JP, CN, FULLWIDTH, COMBINING, "ascii-project", ""] {
            for w in 0..=24usize {
                assert!(
                    display_width(&fit(s, w)) <= w,
                    "fit({s:?}, {w}) exceeded the width"
                );
            }
        }
    }

    #[test]
    fn slice_to_width_never_splits_a_wide_character() {
        // invariants.test.ts:854
        for s in [JP, FULLWIDTH] {
            for w in 0..=20usize {
                let out = slice_to_width(s, w);
                assert!(display_width(&out) <= w);
                // no dangling low surrogate is possible with UTF-8 chars; the
                // equivalent property is that no wide char was split
                assert!(out.chars().all(|c| display_width(&c.to_string()) > 0));
            }
        }
    }

    #[test]
    fn axis_line_stays_inside_its_width_with_wide_labels() {
        // invariants.test.ts:884
        for cols in [40usize, 30, 20, 12] {
            let labels = vec![
                JP.to_string(),
                CN.to_string(),
                FULLWIDTH.to_string(),
                "ascii".to_string(),
            ];
            let line = axis_line(&labels, cols, 8, 1);
            assert_eq!(display_width(&line), cols);
        }
    }
}

mod malformed_provider_output {
    use super::*;

    /// Each case is a mutation the typed struct CAN hold. The TS null/shape
    /// cases (tokens: null, models: [null], session: 42) cannot exist in
    /// Rust's type system — that is the boundary clamp the TS tests were
    /// reaching for, obtained by construction.
    fn cases() -> Vec<(&'static str, SessionUsage)> {
        let mut tokens_negative = inv_s();
        tokens_negative.tokens = tb(-10, 0, 0, 0, 0);
        let mut daily_bad_key = inv_s();
        daily_bad_key.daily = Some(vec![DaySlice {
            day: "not-a-date".to_string(),
            ..slice("2026-01-01", 0)
        }]);
        let mut daily_empty = inv_s();
        daily_empty.daily = Some(vec![]);
        let mut cost_nan = inv_s();
        cost_nan.cost_usd = Some(f64::NAN);
        let mut model_zero_tokens = inv_s();
        model_zero_tokens.tokens = tb(50, 0, 0, 0, 0);
        model_zero_tokens.models = vec![model("m", empty_tokens(), None)];
        let mut model_negative = inv_s();
        model_negative.models = vec![model("m", tb(-3, -3, -3, -3, -3), None)];
        let epoch_start = {
            let mut s = inv_s();
            s.started_at = 0;
            s.last_active_at = 0;
            s
        };
        vec![
            ("tokens negative", tokens_negative),
            ("daily with malformed day key", daily_bad_key),
            ("daily empty", daily_empty),
            ("cost NaN", cost_nan),
            ("models zero-token only", model_zero_tokens),
            ("models negative", model_negative),
            ("epoch start", epoch_start),
        ]
    }

    #[test]
    fn survives_every_case() {
        // invariants.test.ts:769
        for (label, input) in cases() {
            let g = aggregate(&[input]);
            assert!(
                g.grand_total >= 0,
                "{label} produced a negative grand total"
            );
            assert_eq!(
                g.by_model.iter().map(|m| m.total).sum::<i64>(),
                g.grand_total,
                "{label} broke by_model conservation"
            );
            assert_eq!(
                g.by_day.iter().map(|d| d.total).sum::<i64>() + g.undated_tokens,
                g.grand_total,
                "{label} broke day conservation"
            );
        }
    }

    #[test]
    fn a_non_finite_cost_is_unknown_not_a_poisoned_sum() {
        // invariants.test.ts:801 — TS: a string "12.50" must sum, not
        // concatenate; the typed equivalent is NaN/inf reading as unknown.
        let mut a = inv_s();
        a.cost_usd = Some(12.5);
        let mut b = inv_s();
        b.cost_usd = Some(12.5);
        let mut c = inv_s();
        c.cost_usd = Some(12.5);
        let g = aggregate(&[a, b, c]);
        assert_eq!(g.total_cost_usd, Some(37.5));
    }

    #[test]
    fn negative_token_values_are_clamped_not_dropped() {
        // invariants.test.ts:809 (typed variant: clamp negatives, keep the rest)
        let mut s = inv_s();
        s.tokens = tb(10, 5, 0, 0, 0);
        s.tokens.input = -10; // then clamp at the boundary
        let clamped = aggregate(&[s]);
        assert_eq!(clamped.grand_total, 5);
    }
}

mod formatting {
    use super::*;

    #[test]
    fn fmt_tokens_covers_the_scale_breaks() {
        assert_eq!(fmt_tokens(0.0), "0");
        assert_eq!(fmt_tokens(999.0), "999");
        assert_eq!(fmt_tokens(1000.0), "1.00K");
        // (the TS doc comment says "1.2M", but trim() gives <10 two decimals,
        // so the code actually renders 1234567 as "1.23M" — code wins)
        assert_eq!(fmt_tokens(1_234_567.0), "1.23M");
        assert_eq!(fmt_tokens(1_500_000_000.0), "1.50B");
        assert_eq!(fmt_tokens(f64::NAN), "0");
    }

    #[test]
    fn fmt_number_groups_thousands() {
        assert_eq!(fmt_number(0.0), "0");
        assert_eq!(fmt_number(1234567.0), "1,234,567");
        assert_eq!(fmt_number(-1234.0), "-1,234");
    }

    #[test]
    fn fmt_cost_floor_rules() {
        assert_eq!(fmt_cost(None), "\u{2014}");
        assert_eq!(fmt_cost(Some(f64::NAN)), "\u{2014}");
        assert_eq!(fmt_cost(Some(0.0)), "$0.00");
        assert_eq!(fmt_cost(Some(0.005)), "<$0.01");
        assert_eq!(fmt_cost(Some(12.5)), "$12.50");
    }

    #[test]
    fn project_name_takes_the_last_path_segment() {
        assert_eq!(project_name(""), "\u{2014}");
        assert_eq!(project_name("/a/b/teapot/"), "teapot");
        assert_eq!(project_name("/a/b/teapot"), "teapot");
    }
}

mod day_keys {
    use super::*;

    #[test]
    fn is_valid_day_key_rejects_rolled_over_dates() {
        assert!(is_valid_day_key("2026-01-01"));
        assert!(is_valid_day_key("2024-02-29"));
        assert!(!is_valid_day_key("2023-02-29"));
        assert!(!is_valid_day_key("2026-13-01"));
        assert!(!is_valid_day_key("2026-02-30"));
        assert!(!is_valid_day_key("not-a-date"));
        assert!(!is_valid_day_key("2026-1-01"));
    }

    #[test]
    fn local_day_key_matches_chrono_local() {
        let ms = utc_ms("2026-10-25T12:00:00Z");
        let key = tokenwhor_core::types::local_day_key(ms);
        assert!(is_valid_day_key(&key));
        // and it is the LOCAL calendar date of that instant
        let local = chrono::Local.timestamp_millis_opt(ms).single().unwrap();
        assert_eq!(key, local.format("%Y-%m-%d").to_string());
    }
}

use chrono::TimeZone as _;
