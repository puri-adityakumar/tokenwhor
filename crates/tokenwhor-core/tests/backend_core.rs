//! Core-path tests ported from the TS repo's `apps/cli/tests/backend.test.ts`.
//!
//! The TS suite covers core + harnesses + CLI in one file; this port carries
//! the core paths (attribution, normalize coverage, durable-history merge
//! semantics in memory, dedupe, quotas, cost floors). Collector-parsing,
//! SQLite, subprocess-scan and account-mapping tests belong to later phases
//! and are not faked here. The TS `db.merge(...)` wrapper is `mergeHarness` +
//! `applyChanges` plus persistence; the in-memory equivalent used here
//! preserves the merge semantics exactly (history.ts:53).

mod common;

use common::{account, now_ms};
use std::collections::HashMap;
use tokenwhor_core::aggregate::aggregate;
use tokenwhor_core::history_merge::{
    StoredState, apply_changes, dedupe_sessions, empty_state, merge_harness,
};
use tokenwhor_core::quota::{codex_quotas, latest_quotas, quota_summary};
use tokenwhor_core::testing::{r, r_with, s, t};
use tokenwhor_core::types::{
    CostSource, DaySlice, HarnessCoverage, HarnessResult, ModelUsage, SessionUsage, empty_tokens,
    total_tokens,
};

/// The in-memory equivalent of the TS `UsageHistory`: per-harness state (the
/// SQLite tables are keyed `(harness, session_key)`), merge + apply writes.
struct MemHistory {
    states: HashMap<String, StoredState>,
}

impl MemHistory {
    fn new() -> Self {
        MemHistory {
            states: HashMap::new(),
        }
    }

    fn merge(&mut self, result: HarnessResult) -> HarnessResult {
        let harness = result.id.0.clone();
        let state = self.states.entry(harness).or_insert_with(empty_state);
        let (merged, changes) = merge_harness(result, state);
        *state = apply_changes(state, &changes);
        merged
    }
}

fn m(model: &str, provider: Option<&str>, tokens: i64) -> ModelUsage {
    ModelUsage {
        model: model.to_string(),
        provider: provider.map(str::to_string),
        account: None,
        tokens: t(tokens),
        cost_usd: None,
        cost_source: CostSource::Unknown,
        api_calls: None,
    }
}

#[test]
fn a_session_without_day_slices_lands_on_its_last_active_day() {
    // TS daySlicesFor: `(s.daily ?? [])` — a session with NO per-request
    // slices is the common case and must fall back to the last-active day,
    // never be counted "undated". A port bug (`daily?`) sent every such
    // session to undatedTokens and emptied byDay; caught by the P4 stats
    // tests, pinned here (aggregate.ts:265).
    let sessions = vec![s(100)];
    let agg = aggregate(&sessions);
    assert_eq!(agg.undated_tokens, 0);
    assert_eq!(agg.undated_sessions, 0);
    assert_eq!(agg.by_day.len(), 1);
    assert_eq!(agg.by_day[0].total, 100);
    assert!(
        !agg.by_day[0].exact,
        "a collapsed session is not per-request exact"
    );
    assert_eq!(agg.day_exactness.inexact_tokens, 100);
    // and the grand total is conserved through the day rollup
    assert_eq!(
        agg.by_day.iter().map(|d| d.total).sum::<i64>(),
        agg.grand_total
    );
}

#[test]
fn a_session_with_no_usable_timestamp_at_all_is_undated() {
    let mut session = s(100);
    session.started_at = 0;
    session.last_active_at = 0;
    let agg = aggregate(&[session]);
    assert_eq!(agg.grand_total, 100);
    assert_eq!(agg.undated_tokens, 100);
    assert_eq!(agg.undated_sessions, 1);
    assert!(agg.by_day.is_empty());
}

#[test]
fn same_model_two_upstreams_two_accounts_two_harnesses_stay_distinct() {
    // backend.test.ts:56
    let a = account("a");
    let b = account("b");
    let with_account = |tokens: i64, acc: &tokenwhor_core::types::AccountRef| {
        let mut sess = s(tokens);
        sess.account = Some(acc.clone());
        sess.models = vec![ModelUsage {
            account: Some(acc.clone()),
            ..m("m", Some("gmi"), tokens)
        }];
        sess
    };
    let sessions = vec![
        with_account(100, &a),
        with_account(200, &b),
        with_account(300, &a).tap_model_provider("openai"),
        {
            let mut sess = s(400);
            sess.harness = tokenwhor_core::types::HarnessId::new("droid");
            sess.models = vec![m("m", Some("gmi"), 400)];
            sess
        },
    ];
    let agg = aggregate(&sessions);
    assert_eq!(agg.by_attribution.len(), 4);
    assert_eq!(
        agg.by_attribution.iter().map(|r| r.total).sum::<i64>(),
        agg.grand_total
    );
    let codex_gmi_a = agg
        .by_attribution
        .iter()
        .find(|r| {
            r.harness.as_str() == "codex"
                && r.provider.as_deref() == Some("gmi")
                && r.account.as_ref().map(|a| a.id.as_str()) == Some(a.id.as_str())
        })
        .unwrap();
    assert_eq!(codex_gmi_a.total, 100);
    let droid = agg
        .by_attribution
        .iter()
        .find(|r| r.harness.as_str() == "droid")
        .unwrap();
    assert_eq!(droid.total, 400);
}

/// Small test-local helper mirroring the TS fixture spread.
trait Tap {
    fn tap_model_provider(self, provider: &str) -> SessionUsage;
}

impl Tap for SessionUsage {
    fn tap_model_provider(mut self, provider: &str) -> SessionUsage {
        let tokens = total_tokens(&self.tokens);
        self.models = vec![m("m", Some(provider), tokens)];
        self
    }
}

#[test]
fn normalized_coverage_cannot_exceed_session_total_when_model_parts_need_scaling() {
    // backend.test.ts:82
    let mut sess = s(100);
    sess.models = vec![ModelUsage {
        account: Some(account("a")),
        ..m("m", Some("gmi"), 200)
    }];
    let result = r(vec![sess], "codex");
    let coverage = result.coverage.unwrap();
    assert_eq!(coverage.model_tokens, 100);
    assert_eq!(coverage.account_tokens, 100);
    assert_eq!(coverage.provider_tokens, 100);
}

mod durable_usage_history {
    use super::*;

    #[test]
    fn rescans_update_lifetime_snapshots_rather_than_adding_them_again() {
        // backend.test.ts:179
        let mut db = MemHistory::new();
        let first = db.merge(r(vec![s(100)], "codex"));
        assert_eq!(total_tokens(&first.sessions[0].tokens), 100);
        let second = db.merge(r(vec![s(100)], "codex"));
        assert_eq!(total_tokens(&second.sessions[0].tokens), 100);
        let updated = db.merge(r(vec![s(150)], "codex"));
        assert_eq!(updated.sessions.len(), 1);
        assert_eq!(aggregate(&updated.sessions).grand_total, 150);
    }

    #[test]
    fn source_removal_retains_observed_history_without_claiming_installation() {
        // backend.test.ts:188
        let mut db = MemHistory::new();
        db.merge(r(vec![s(100)], "codex"));
        let removed = db.merge(r_with(vec![], "codex", |raw| raw.installed = false));
        assert!(!removed.installed);
        assert_eq!(
            removed.coverage.as_ref().map(|c| c.status),
            Some(tokenwhor_core::types::CoverageStatus::Missing)
        );
        assert_eq!(removed.coverage.unwrap().retained_sessions, 1);
        assert_eq!(aggregate(&removed.sessions).grand_total, 100);
    }

    #[test]
    fn failed_and_timed_out_scans_preserve_the_last_observations() {
        // backend.test.ts:198
        let mut db = MemHistory::new();
        db.merge(r(vec![s(100)], "codex"));
        let failed = db.merge(r_with(vec![], "codex", |raw| {
            raw.error = Some("Synthetic read failure".to_string())
        }));
        assert!(failed.error.is_some());
        assert_eq!(failed.coverage.unwrap().retained_sessions, 1);
        assert_eq!(aggregate(&failed.sessions).grand_total, 100);
    }

    #[test]
    fn partial_scans_do_not_discard_sessions_that_disappeared_from_source_files() {
        // backend.test.ts:207
        let mut db = MemHistory::new();
        let mut one = s(100);
        one.id = "one".to_string();
        let mut two = s(200);
        two.id = "two".to_string();
        db.merge(r(vec![one, two], "codex"));
        let mut one_b = s(110);
        one_b.id = "one".to_string();
        let partial = db.merge(r_with(vec![one_b], "codex", |raw| {
            raw.error = Some("Partial read".to_string())
        }));
        assert_eq!(aggregate(&partial.sessions).grand_total, 310);
        assert_eq!(partial.coverage.unwrap().retained_sessions, 1);
    }

    #[test]
    fn counter_regression_does_not_silently_erase_prior_usage() {
        // backend.test.ts:215
        let mut db = MemHistory::new();
        db.merge(r(vec![s(100)], "codex"));
        let reset = db.merge(r(vec![s(5)], "codex"));
        assert_eq!(
            reset.coverage.as_ref().map(|c| c.status),
            Some(tokenwhor_core::types::CoverageStatus::Partial)
        );
        assert!(reset.error.is_some());
        assert_eq!(aggregate(&reset.sessions).grand_total, 100);
    }

    #[test]
    fn same_session_ids_under_different_accounts_and_harnesses_cannot_overwrite() {
        // backend.test.ts:224
        let mut db = MemHistory::new();
        let mut a = s(100);
        a.account = Some(account("a"));
        let mut b = s(200);
        b.account = Some(account("b"));
        db.merge(r(vec![a, b], "codex"));
        let d = {
            let mut sess = s(300);
            sess.harness = tokenwhor_core::types::HarnessId::new("droid");
            sess
        };
        db.merge(r(vec![d], "droid"));
        assert_eq!(
            aggregate(&db.merge(r(vec![], "codex")).sessions).grand_total,
            300
        );
        assert_eq!(
            aggregate(&db.merge(r(vec![], "droid")).sessions).grand_total,
            300
        );
    }

    #[test]
    fn newly_recorded_identity_enriches_the_same_unknown_session_without_double_counting() {
        // backend.test.ts:232
        let mut db = MemHistory::new();
        db.merge(r(vec![s(100)], "codex"));
        let mut known = s(100);
        known.account = Some(account("a"));
        let merged = db.merge(r(vec![known], "codex"));
        assert_eq!(merged.sessions.len(), 1);
        assert_eq!(aggregate(&merged.sessions).grand_total, 100);
    }

    #[test]
    fn retained_rows_exclude_private_text() {
        // backend.test.ts:240, in-memory half: the whitelist stored by
        // `stored_session` never carries prompts, titles or paths. (The
        // on-disk half — file mode 0600, reopening — is the store crate's
        // phase P3.)
        let mut db = MemHistory::new();
        db.merge(r(vec![s(100)], "codex"));
        let json = serde_json::to_string(&db.states.values().collect::<Vec<_>>()).unwrap();
        assert!(!json.contains("Private prompt title"));
        assert!(!json.contains("/private/project"));
        let removed = db.merge(r(vec![], "codex"));
        assert_eq!(removed.sessions[0].name, "Retained session");
        assert_eq!(removed.sessions[0].project, "");
    }

    #[test]
    fn duplicate_records_within_one_scan_do_not_double_count() {
        // backend.test.ts:266
        let mut db = MemHistory::new();
        let merged = db.merge(r(vec![s(100), s(100)], "codex"));
        assert_eq!(aggregate(&merged.sessions).grand_total, 100);
    }

    #[test]
    fn older_duplicate_files_do_not_produce_a_false_regression() {
        // backend.test.ts:271
        let mut db = MemHistory::new();
        db.merge(r(vec![s(100)], "codex"));
        let updated = db.merge(r(vec![s(5), s(120)], "codex"));
        assert_eq!(
            updated.coverage.as_ref().map(|c| c.status),
            Some(tokenwhor_core::types::CoverageStatus::Ok)
        );
        assert_eq!(updated.coverage.unwrap().retained_sessions, 0);
        assert_eq!(aggregate(&updated.sessions).grand_total, 120);
    }

    #[test]
    fn changing_snapshot_model_settings_cannot_rewrite_observed_attribution() {
        // backend.test.ts:280
        let mut db = MemHistory::new();
        let mut first = s(100);
        first.model_basis = Some(tokenwhor_core::types::ModelBasis::Snapshot);
        db.merge(r(vec![first], "codex"));
        let mut second = s(150);
        second.model_basis = Some(tokenwhor_core::types::ModelBasis::Snapshot);
        second.model = "different".to_string();
        second.models = vec![m("different", Some("openai"), 150)];
        let changed = db.merge(r(vec![second], "codex"));
        let rows = &aggregate(&changed.sessions).by_attribution;
        assert_eq!(
            rows.iter()
                .find(|r| r.model == "m" && r.provider.as_deref() == Some("gmi"))
                .map(|r| r.total),
            Some(100)
        );
        assert_eq!(
            rows.iter().find(|r| r.model == "unknown").map(|r| r.total),
            Some(50)
        );
        assert!(!rows.iter().any(|r| r.provider.as_deref() == Some("openai")));
        assert_eq!(aggregate(&changed.sessions).grand_total, 150);
    }

    #[test]
    fn snapshot_setting_changes_preserve_exact_categories_and_repeated_scans() {
        // backend.test.ts:294
        let mut db = MemHistory::new();
        let tokens = tokenwhor_core::types::TokenBreakdown {
            input: 70,
            output: 20,
            cache_read: 10,
            cache_write: 0,
            reasoning: 0,
        };
        let mut first = s(100);
        first.tokens = tokens;
        first.model_basis = Some(tokenwhor_core::types::ModelBasis::Snapshot);
        first.models = vec![ModelUsage {
            tokens,
            ..m("m", Some("gmi"), 0)
        }];
        db.merge(r(vec![first], "codex"));
        let newer = tokenwhor_core::types::TokenBreakdown {
            input: 75,
            output: 25,
            cache_read: 15,
            cache_write: 2,
            reasoning: 3,
        };
        let mut scan = s(120);
        scan.tokens = newer;
        scan.model_basis = Some(tokenwhor_core::types::ModelBasis::Snapshot);
        scan.models = vec![ModelUsage {
            tokens: newer,
            ..m("other", Some("openai"), 0)
        }];
        let raw = r(vec![scan], "codex");
        for _ in 0..2 {
            let merged = db.merge(raw.clone());
            let agg = aggregate(&merged.sessions);
            let rolled = agg
                .by_attribution
                .iter()
                .fold(empty_tokens(), |mut acc, r| {
                    acc.input += r.tokens.input;
                    acc.output += r.tokens.output;
                    acc.cache_read += r.tokens.cache_read;
                    acc.cache_write += r.tokens.cache_write;
                    acc.reasoning += r.tokens.reasoning;
                    acc
                });
            assert_eq!(rolled, agg.total_tokens);
            assert_eq!(
                agg.by_attribution
                    .iter()
                    .find(|r| r.model == "m")
                    .map(|r| r.total),
                Some(100)
            );
        }
    }

    fn part(n: i64, identity: &tokenwhor_core::types::AccountRef) -> ModelUsage {
        ModelUsage {
            account: Some(identity.clone()),
            ..m("m", Some("gmi"), n)
        }
    }

    #[test]
    fn a_live_request_session_growing_from_one_account_to_two_is_not_counted_twice() {
        // backend.test.ts:311
        let mut db = MemHistory::new();
        let a = account("a");
        let b = account("b");
        let mut one = s(100);
        one.account = Some(a.clone());
        one.models = vec![part(100, &a)];
        db.merge(r(vec![one], "codex"));
        let mut switched = s(150);
        switched.models = vec![part(100, &a), part(50, &b)];
        let switched = db.merge(r(vec![switched], "codex"));
        assert_eq!(switched.sessions.len(), 1);
        assert_eq!(aggregate(&switched.sessions).grand_total, 150);
        let mut again = s(150);
        again.models = vec![part(100, &a), part(50, &b)];
        assert_eq!(
            aggregate(&db.merge(r(vec![again], "codex")).sessions).grand_total,
            150
        );
        let mut a_only = s(120);
        a_only.account = Some(a.clone());
        a_only.models = vec![part(120, &a)];
        let a_only = db.merge(r(vec![a_only], "codex"));
        assert_eq!(a_only.sessions.len(), 1);
        assert_eq!(aggregate(&a_only.sessions).grand_total, 170);
        assert_eq!(
            aggregate(&a_only.sessions)
                .by_attribution
                .iter()
                .find(|r| r.account.as_ref().map(|x| x.id.as_str()) == Some(b.id.as_str()))
                .map(|r| r.total),
            Some(50)
        );
    }

    #[test]
    fn an_unattributed_part_cannot_mask_a_recorded_account_regression() {
        let mut db = MemHistory::new();
        let a = account("a");
        let mut known = s(100);
        known.account = Some(a.clone());
        known.models = vec![part(100, &a)];
        db.merge(r(vec![known], "codex"));

        let mut mixed = s(100);
        mixed.models = vec![part(60, &a), m("m", Some("gmi"), 40)];
        let merged = db.merge(r(vec![mixed], "codex"));
        assert_eq!(merged.sessions.len(), 1);
        assert_eq!(aggregate(&merged.sessions).grand_total, 140);
        assert_eq!(
            merged.sessions[0]
                .models
                .iter()
                .find(|m| m.account.is_none())
                .unwrap()
                .tokens
                .input,
            40
        );
    }

    #[test]
    fn enriching_a_fresh_unknown_row_replaces_it_in_the_current_view() {
        let unknown = s(100);
        let mut known = unknown.clone();
        known.account = Some(account("a"));
        for observations in [vec![unknown.clone(), known.clone()], vec![known, unknown]] {
            let mut db = MemHistory::new();
            let merged = db.merge(r(observations, "codex"));
            assert_eq!(merged.sessions.len(), 1);
            assert_eq!(aggregate(&merged.sessions).grand_total, 100);
            assert!(merged.sessions[0].account.is_some());
        }
    }

    #[test]
    fn enriching_unknown_identity_cannot_remove_a_previously_recorded_account_split() {
        // backend.test.ts:325
        let mut db = MemHistory::new();
        let a = account("a");
        let b = account("b");
        let mut mixed = s(150);
        mixed.models = vec![part(100, &a), part(50, &b)];
        db.merge(r(vec![mixed], "codex"));
        let mut next = s(200);
        next.account = Some(a.clone());
        next.models = vec![part(200, &a)];
        let next = db.merge(r(vec![next], "codex"));
        assert_eq!(aggregate(&next.sessions).grand_total, 250);
        assert_eq!(
            aggregate(&next.sessions)
                .by_attribution
                .iter()
                .find(|r| r.account.as_ref().map(|x| x.id.as_str()) == Some(b.id.as_str()))
                .map(|r| r.total),
            Some(50)
        );
    }

    #[test]
    fn account_level_regression_retains_only_that_account_not_a_duplicate_session() {
        // backend.test.ts:334
        let mut db = MemHistory::new();
        let a = account("a");
        let b = account("b");
        let mut one = s(100);
        one.account = Some(a.clone());
        one.models = vec![part(100, &a)];
        db.merge(r(vec![one], "codex"));
        let mut mixed = s(150);
        mixed.models = vec![part(80, &a), part(70, &b)];
        let result = db.merge(r(vec![mixed], "codex"));
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(
            result.coverage.as_ref().map(|c| c.status),
            Some(tokenwhor_core::types::CoverageStatus::Partial)
        );
        assert_eq!(aggregate(&result.sessions).grand_total, 170);
        assert_eq!(
            aggregate(&result.sessions)
                .by_attribution
                .iter()
                .find(|r| r.account.as_ref().map(|x| x.id.as_str()) == Some(a.id.as_str()))
                .map(|r| r.total),
            Some(100)
        );
    }

    #[test]
    fn missing_account_parts_in_a_partially_truncated_log_remain_observed() {
        // backend.test.ts:345
        let mut db = MemHistory::new();
        let a = account("a");
        let b = account("b");
        let c = account("c");
        let mut three = s(300);
        three.models = vec![part(150, &a), part(100, &b), part(50, &c)];
        db.merge(r(vec![three], "codex"));
        let mut two = s(350);
        two.models = vec![part(150, &a), part(200, &b)];
        let result = db.merge(r(vec![two], "codex"));
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(aggregate(&result.sessions).grand_total, 400);
        assert_eq!(
            aggregate(&result.sessions)
                .by_attribution
                .iter()
                .find(|r| r.account.as_ref().map(|x| x.id.as_str()) == Some(c.id.as_str()))
                .map(|r| r.total),
            Some(50)
        );
        assert_eq!(
            result.sessions[0].day_basis,
            Some(tokenwhor_core::types::DayBasis::Session)
        );
    }
}

mod duplicate_session_identity {
    use super::*;

    #[test]
    fn two_readings_of_one_session_count_once_and_the_larger_wins() {
        // backend.test.ts:437
        let mut shared_a = s(100);
        shared_a.id = "shared".to_string();
        let mut shared_b = s(250);
        shared_b.id = "shared".to_string();
        let mut other = s(40);
        other.id = "other".to_string();
        let deduped = dedupe_sessions(vec![shared_a, shared_b, other]);
        let mut ids: Vec<&str> = deduped.iter().map(|s| s.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec!["other", "shared"]);
        let shared = deduped.iter().find(|s| s.id == "shared").unwrap();
        assert_eq!(shared.tokens.input, 250);
    }

    #[test]
    fn two_readings_that_differ_only_by_account_stay_distinct() {
        // backend.test.ts:448
        let mut a = s(100);
        a.id = "shared".to_string();
        a.account = Some(account("a"));
        let mut b = s(250);
        b.id = "shared".to_string();
        b.account = Some(account("b"));
        assert_eq!(dedupe_sessions(vec![a, b]).len(), 2);
    }
}

mod remaining_quota_semantics {
    use super::*;
    use tokenwhor_core::quota::QuotaStatus;

    fn quotas_fixture() -> serde_json::Value {
        serde_json::json!({
            "primary": { "used_percent": 40.0, "resets_at": ((now_ms() + 3_600_000) / 1000) as f64 }
        })
    }

    #[test]
    fn percent_remaining_is_not_converted_into_tokens_or_usd() {
        // backend.test.ts:623
        let qs = codex_quotas(
            &quotas_fixture(),
            Some("openai"),
            Some(&account("a")),
            now_ms(),
        );
        assert_eq!(qs[0].remaining, Some(60.0));
        assert_eq!(qs[0].unit, tokenwhor_core::types::QuotaUnit::Percent);
        let summary = quota_summary(
            &tokenwhor_core::types::HarnessId::new("codex"),
            &qs,
            now_ms(),
        );
        assert_eq!(summary.windows[0].status, QuotaStatus::Recorded);
    }

    #[test]
    fn expired_and_stale_observations_do_not_advertise_spendable_remaining() {
        // backend.test.ts:630
        let qs = codex_quotas(&quotas_fixture(), Some("openai"), None, now_ms());
        let later = now_ms() + 16 * 60_000;
        assert_eq!(
            quota_summary(&tokenwhor_core::types::HarnessId::new("codex"), &qs, later).windows[0]
                .remaining,
            None
        );
        let much_later = now_ms() + 3_600_001;
        assert_eq!(
            quota_summary(
                &tokenwhor_core::types::HarnessId::new("codex"),
                &qs,
                much_later
            )
            .windows[0]
                .status,
            QuotaStatus::Expired
        );
    }

    #[test]
    fn quotas_separate_accounts_and_never_sum_snapshots() {
        // backend.test.ts:636
        let now = now_ms();
        let a = codex_quotas(
            &serde_json::json!({ "primary": { "used_percent": 10.0 } }),
            Some("openai"),
            Some(&account("a")),
            now,
        );
        let update = codex_quotas(
            &serde_json::json!({ "primary": { "used_percent": 30.0 } }),
            Some("openai"),
            Some(&account("a")),
            now + 1,
        );
        let b = codex_quotas(
            &serde_json::json!({ "primary": { "used_percent": 20.0 } }),
            Some("openai"),
            Some(&account("b")),
            now,
        );
        let mut all = a.clone();
        all.extend(update);
        all.extend(b);
        let latest = latest_quotas(&all);
        assert_eq!(latest.len(), 2);
        let a_row = latest
            .iter()
            .find(|q| q.account.as_ref().map(|x| x.id.as_str()) == Some(account("a").id.as_str()))
            .unwrap();
        assert_eq!(a_row.remaining, Some(70.0));
    }

    #[test]
    fn invalid_percentages_and_absent_quota_stay_unavailable() {
        // backend.test.ts:645
        assert!(
            codex_quotas(
                &serde_json::json!({ "primary": { "used_percent": -1.0 } }),
                None,
                None,
                now_ms()
            )
            .is_empty()
        );
        assert!(
            codex_quotas(
                &serde_json::json!({ "primary": { "used_percent": 101.0 } }),
                None,
                None,
                now_ms()
            )
            .is_empty()
        );
        assert_eq!(
            quota_summary(
                &tokenwhor_core::types::HarnessId::new("droid"),
                &[],
                now_ms()
            )
            .availability,
            tokenwhor_core::quota::QuotaAvailability::Unavailable
        );
    }

    #[test]
    fn recorded_quota_persists_even_when_no_session_has_token_usage() {
        // backend.test.ts:651 — in-memory store equivalent
        let mut db = super::MemHistory::new();
        let quotas = codex_quotas(
            &serde_json::json!({ "primary": { "used_percent": 10.0 } }),
            None,
            None,
            now_ms(),
        );
        db.merge(r_with(vec![], "codex", |raw| raw.quotas = Some(quotas)));
        let merged = db.merge(r(vec![], "codex"));
        assert_eq!(merged.quotas.as_ref().unwrap()[0].remaining, Some(90.0));
    }
}

mod cost_floors {
    use super::*;

    #[test]
    fn unknown_pricing_after_proportional_reconciliation_never_exceeds_total_tokens() {
        // backend.test.ts:796
        let mut sess = s(100);
        sess.models = vec![m("unknown", None, 200)];
        let agg = aggregate(&[sess]);
        assert_eq!(agg.unpriced_tokens, 100);
        assert_eq!(agg.unpriced_share, 1.0);
    }

    #[test]
    fn zero_priced_usage_plus_unknown_usage_is_a_zero_dollar_floor() {
        // backend.test.ts:802
        let mut priced = s(100);
        priced.cost_usd = Some(0.0);
        priced.models = vec![ModelUsage {
            cost_usd: Some(0.0),
            cost_source: CostSource::Estimated,
            ..m("free", None, 100)
        }];
        let unpriced = s(50);
        let agg = aggregate(&[priced, unpriced]);
        assert_eq!(agg.total_cost_usd, Some(0.0));
        assert!(agg.total_cost_has_unknown);
    }
}

#[test]
fn merge_recomputes_attribution_coverage_over_the_merged_view() {
    // merge_harness's coverage describes the merged session set (fresh +
    // retained), not just the fresh scan — the property behind
    // backend.test.ts:188/198's retained totals.
    let mut db = MemHistory::new();
    db.merge(r(vec![s(100)], "codex"));
    let merged = db.merge(r(vec![], "codex"));
    let coverage = merged.coverage.unwrap();
    assert_eq!(coverage.account_tokens, 0); // fixture has no accounts
    assert_eq!(coverage.provider_tokens, 100); // provider gmi is known
    assert_eq!(coverage.model_tokens, 100);
    assert_eq!(coverage.retained_sessions, 1);
    assert_eq!(coverage.fresh_sessions, 0);
}

#[test]
fn merge_coverage_carries_last_observed_at_from_stored_rows() {
    let mut db = MemHistory::new();
    let first = db.merge(r(vec![s(100)], "codex"));
    let scanned_at = first.coverage.unwrap().scanned_at;
    let merged = db.merge(r(vec![], "codex"));
    let last_observed = merged.coverage.unwrap().last_observed_at;
    assert!(last_observed.is_some_and(|t| t >= scanned_at));
}

// HarnessCoverage must stay deserializable: retained rows round-trip through
// JSON in apply_changes.
#[test]
fn harness_coverage_round_trips_through_json() {
    let coverage = HarnessCoverage {
        status: tokenwhor_core::types::CoverageStatus::Partial,
        scanned_at: 123,
        fresh_sessions: 1,
        retained_sessions: 2,
        skipped_records: 3,
        provider_tokens: 4,
        account_tokens: 5,
        model_tokens: 6,
        last_observed_at: Some(7),
        history_error: Some("down".to_string()),
    };
    let json = serde_json::to_string(&coverage).unwrap();
    let back: HarnessCoverage = serde_json::from_str(&json).unwrap();
    assert_eq!(coverage, back);
    assert!(json.contains("\"lastObservedAt\""));
    assert!(json.contains("\"historyError\""));
}

// The DaySlice optional-nullable cost distinction survives a JSON round trip:
// absent stays absent, null stays null (needed for --json byte parity later).
#[test]
fn day_slice_cost_usd_absent_vs_null_round_trips() {
    let absent: DaySlice = serde_json::from_str(r#"{"day":"2026-01-01","tokens":{"input":1,"output":0,"cacheRead":0,"cacheWrite":0,"reasoning":0}}"#).unwrap();
    assert_eq!(absent.cost_usd, None);
    let null: DaySlice = serde_json::from_str(r#"{"day":"2026-01-01","costUsd":null,"tokens":{"input":1,"output":0,"cacheRead":0,"cacheWrite":0,"reasoning":0}}"#).unwrap();
    assert_eq!(null.cost_usd, Some(None));
    let serialized = serde_json::to_string(&null).unwrap();
    assert!(serialized.contains("\"costUsd\":null"));
}
