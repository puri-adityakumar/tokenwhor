//! Ported 1:1 from the TS repo's
//! `packages/harnesses/src/providers/commandcode.ts`.
//!
//! Command Code keeps one `app-state.json` with two very different blocks:
//!
//!  - `appState.threads` — RECENT threads only. Command Code prunes older
//!    ones (and records ids under `deletedThreads`), so this is a tail of
//!    history, not the whole thing.
//!  - `accountCache.result.overview.usage` — a cumulative account-level total
//!    the app fetched from its API, including real cost.
//!
//! The old parser read only the first and reported 1,149 tokens for an app
//! that had actually used 255,350,900. It also *estimated* cost while the app
//! had the real number sitting in the same file.
//!
//! Both are surfaced here: threads give the timeline (dated per message),
//! the account total is reported separately for reconciliation. They
//! deliberately do NOT get summed together — the account total already
//! contains the thread tokens, so adding them would double count. The cache
//! is a snapshot that only refreshes when the app is next opened, so
//! `reported.as_of` can be weeks stale; that is surfaced rather than hidden.

use std::path::Path;

use indexmap::IndexMap;
use serde_json::Value as Json;
use tokenwhor_core::types::{
    CostSource, DayBasis, DaySlice, HarnessId, HarnessResult, ModelBasis, ModelUsage, ProviderInfo,
    ReportedUsage, SessionUsage, TokenBreakdown, empty_tokens, local_day_key, total_tokens,
};

use crate::attribution::{account_from_metadata, truthy};
use crate::pricing::estimate_cost;

/// A JSON number field (TS `typeof x === 'number'`): finite floats and ints;
/// everything else — including numeric strings — reads as absent.
fn json_number(v: Option<&Json>) -> Option<f64> {
    v.and_then(Json::as_f64).filter(|f| f.is_finite())
}

/// `parsed.toLocaleString()` — en-US comma grouping per three digits (Bun's
/// default locale); the detail string is human-facing, so this is cosmetic,
/// not arithmetic.
fn locale_grouped(n: i64) -> String {
    let negative = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    if negative {
        format!("-{grouped}")
    } else {
        grouped
    }
}

/// The TS `load()` body; a failed read becomes `result.error`
/// (commandcode.ts:185).
fn collect_into(state: &Json, result: &mut HarnessResult) {
    let threads = state
        .pointer("/appState/threads")
        .filter(|v| !v.is_null())
        .and_then(Json::as_array);

    for t in threads.into_iter().flatten() {
        let messages = t
            .get("messages")
            .filter(|v| !v.is_null())
            .and_then(Json::as_array);
        let mut tokens = empty_tokens();
        let mut by_day: IndexMap<String, TokenBreakdown> = IndexMap::new();
        let mut saw = false;
        for m in messages.into_iter().flatten() {
            let n = json_number(m.get("tokens")).map(|f| f as i64).unwrap_or(0);
            if n <= 0 {
                continue;
            }
            saw = true;
            // Command Code attaches a request-level token count to the
            // assistant message. It tracks the number of structured `items`
            // (tool calls) far more closely than the text length, so it is
            // NOT output-only — treating it as pure output would both
            // overstate billable output and invent an input side that does
            // not exist. Counted as its own bucket via output, with no
            // invented input.
            tokens.output += n;
            let ts = json_number(m.get("timestamp"))
                .map(|f| f as i64)
                .unwrap_or(0);
            if ts > 0 {
                let day = local_day_key(ts);
                let entry = by_day.entry(day).or_default();
                entry.output += n;
            }
        }
        if !saw {
            continue;
        }

        // `t.model ?? 'unknown'` — nullish only: an empty string model stays
        let model = t
            .get("model")
            .filter(|v| !v.is_null())
            .and_then(Json::as_str)
            .unwrap_or("unknown")
            .to_string();
        let account = account_from_metadata("commandcode", t);
        let cost = estimate_cost(&model, &tokens);
        let cost_source = if cost.is_none() {
            CostSource::Unknown
        } else {
            CostSource::Estimated
        };
        let mut daily: Option<Vec<DaySlice>> = None;
        if !by_day.is_empty() {
            let mut slices: Vec<DaySlice> = by_day
                .iter()
                .map(|(day, t)| DaySlice {
                    day: day.clone(),
                    tokens: *t,
                    cost_usd: None,
                    exact: None,
                })
                .collect();
            slices.sort_by(|a, b| a.day.cmp(&b.day));
            daily = Some(slices);
        }
        let day_basis = if daily.is_some() {
            DayBasis::Request
        } else {
            DayBasis::Session
        };

        result.sessions.push(SessionUsage {
            // a thread without a string id flows on with an empty id, which
            // normalization then skips and counts — the TS `undefined` id
            id: t
                .get("id")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_string(),
            harness: HarnessId::new("commandcode"),
            account: account.clone(),
            model_basis: Some(ModelBasis::Snapshot),
            name: t
                .get("title")
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| "untitled".to_string()),
            project: t
                .get("projectPath")
                .filter(|v| !v.is_null())
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string(),
            model: model.clone(),
            started_at: json_number(t.get("createdAt"))
                .map(|f| f as i64)
                .unwrap_or(0),
            // `t.lastActivityAt || t.updatedAt || t.createdAt || 0` — || means
            // a zero timestamp falls through to the next field
            last_active_at: json_number(t.get("lastActivityAt"))
                .filter(|v| *v != 0.0)
                .or_else(|| json_number(t.get("updatedAt")).filter(|v| *v != 0.0))
                .or_else(|| json_number(t.get("createdAt")).filter(|v| *v != 0.0))
                .map(|f| f as i64)
                .unwrap_or(0),
            tokens,
            cost_usd: cost,
            cost_source,
            models: vec![ModelUsage {
                model,
                provider: Some("commandcode".to_string()),
                account: account.clone(),
                tokens,
                cost_usd: cost,
                cost_source,
                api_calls: None,
            }],
            daily,
            day_basis: Some(day_basis),
            reported: None,
        });
    }

    // Attach the app's own cumulative account figure to the newest session so
    // the health view can show parsed-vs-reported without inventing a session
    // that would double count.
    let usage = state.pointer("/accountCache/result/overview/usage");
    let Some(usage) = usage.filter(|u| truthy(u)) else {
        return;
    };
    let reported_total = json_number(usage.get("totalTokens")).unwrap_or(0.0);
    if reported_total <= 0.0 {
        return;
    }
    let parsed: i64 = result
        .sessions
        .iter()
        .map(|s| total_tokens(&s.tokens))
        .sum();
    let retained = result.sessions.len();
    let reported = ReportedUsage {
        total_tokens: reported_total as i64,
        // `usage.totalCost ?? usage.totalCredits ?? null` — a present null,
        // not an absent field, when neither number is there
        cost_usd: Some(
            usage
                .get("totalCost")
                .filter(|v| !v.is_null())
                .and_then(|v| json_number(Some(v)))
                .or_else(|| {
                    usage
                        .get("totalCredits")
                        .filter(|v| !v.is_null())
                        .and_then(|v| json_number(Some(v)))
                }),
        ),
        detail: Some(format!(
            "{} requests reported by the app; {} thread(s) retained locally ({} tokens parsed)",
            json_number(usage.get("totalCount")).unwrap_or(0.0) as i64,
            retained,
            locale_grouped(parsed),
        )),
        as_of: state
            .pointer("/accountCache/fetchedAt")
            .and_then(|v| json_number(Some(v)))
            .map(|f| f as i64),
    };
    // stash on the harness result via the newest session, else synthesize a
    // zero-token carrier so the figure is never silently dropped
    if let Some(carrier) = result.sessions.last_mut() {
        carrier.reported = Some(reported);
    } else {
        let as_of = reported.as_of.unwrap_or(0);
        result.sessions.push(SessionUsage {
            id: "commandcode:account".to_string(),
            harness: HarnessId::new("commandcode"),
            account: None,
            model_basis: None,
            name: "Account total (reported)".to_string(),
            project: String::new(),
            model: "unknown".to_string(),
            started_at: as_of,
            last_active_at: as_of,
            tokens: empty_tokens(),
            cost_usd: None,
            cost_source: CostSource::Reported,
            models: Vec::new(),
            daily: None,
            day_basis: Some(DayBasis::Session),
            reported: Some(reported),
        });
    }
}

/// Scan the Command Code state at `state_path` (TS `commandCodeProvider.load`,
/// commandcode.ts:78).
pub fn load(state_path: &Path) -> HarnessResult {
    let mut result = HarnessResult {
        id: HarnessId::new("commandcode"),
        name: "Command Code".to_string(),
        installed: state_path.exists(),
        data_path: state_path.to_string_lossy().into_owned(),
        sessions: Vec::new(),
        error: None,
        coverage: None,
        quotas: None,
    };
    if !result.installed {
        return result;
    }
    let outcome = std::fs::read_to_string(state_path)
        .map_err(|e| e.to_string())
        .and_then(|text| serde_json::from_str::<Json>(&text).map_err(|e| e.to_string()));
    match outcome {
        Ok(state) => collect_into(&state, &mut result),
        Err(err) => result.error = Some(err),
    }
    result
}

/// The collector registered in [`super::registry`] (the TS `load()` half of
/// `commandCodeProvider`); a read error becomes `result.error`, never a throw.
pub fn collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    Ok(load(Path::new(&info.data_path)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::aggregate::aggregate;
    use tokenwhor_core::normalize::normalize_result;
    use tokenwhor_core::types::{CoverageStatus, ProviderInfo};

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "tokenwhor-commandcode-test-{tag}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn path(&self, name: &str) -> std::path::PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    use std::fs;

    const NOW: i64 = 1_700_000_000_000;

    fn normalized(sessions: Vec<SessionUsage>) -> tokenwhor_core::types::HarnessResult {
        let provider = ProviderInfo::new("commandcode", "Command Code", "");
        let raw = tokenwhor_core::types::HarnessResult {
            id: HarnessId::new("commandcode"),
            name: "Command Code".to_string(),
            data_path: String::new(),
            installed: true,
            sessions,
            error: None,
            coverage: None,
            quotas: None,
        };
        normalize_result(raw, &provider)
    }

    #[test]
    fn the_backend_fixture_thread_scans_to_one_ok_session_of_100_tokens() {
        // Ported from the TS loadAll integration fixture (backend.test.ts:856).
        let dir = TempDir::new("fixture");
        let path = dir.path("app-state.json");
        fs::write(
            &path,
            serde_json::to_string(&serde_json::json!({
                "appState": { "threads": [{
                    "id": "s", "model": "gpt-5", "account_id": "a",
                    "createdAt": NOW, "updatedAt": NOW,
                    "messages": [{ "timestamp": NOW, "tokens": 100 }],
                }]},
            }))
            .unwrap(),
        )
        .unwrap();
        let raw = load(&path);
        assert!(raw.installed);
        assert!(raw.error.is_none(), "{:?}", raw.error);
        assert_eq!(raw.id.as_str(), "commandcode");
        assert_eq!(raw.name, "Command Code");

        let result = normalized(raw.sessions);
        assert_eq!(result.coverage.as_ref().unwrap().status, CoverageStatus::Ok);
        assert_eq!(result.sessions.len(), 1);
        let session = &result.sessions[0];
        // the count lands in the output bucket with no invented input
        assert_eq!(session.tokens.output, 100);
        assert_eq!(session.tokens.input, 0);
        assert_eq!(total_tokens(&session.tokens), 100);
        assert_eq!(result.coverage.as_ref().unwrap().account_tokens, 100);
        assert_eq!(result.coverage.as_ref().unwrap().provider_tokens, 100);
        assert_eq!(session.model, "gpt-5");
        assert_eq!(session.models[0].provider.as_deref(), Some("commandcode"));
        // gpt-5 output-only at list price: 100 * $10/1M, estimated (no
        // multiplier — the TS calls plain estimateCost here)
        assert!((session.cost_usd.unwrap() - 100.0 * 10.0 / 1e6).abs() < 1e-12);
        assert_eq!(session.cost_source, CostSource::Estimated);
        assert_eq!(session.model_basis, Some(ModelBasis::Snapshot));
        let daily = session.daily.as_ref().unwrap();
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].day, local_day_key(NOW));
        assert_eq!(daily[0].tokens.output, 100);
        assert_eq!(session.day_basis, Some(DayBasis::Request));
        assert_eq!(session.name, "untitled", "no title -> untitled");
        assert_eq!(session.project, "");
        assert_eq!(session.started_at, NOW);
        assert_eq!(session.last_active_at, NOW);
        assert_eq!(
            session.account,
            account_from_metadata("commandcode", &serde_json::json!({ "account_id": "a" }))
        );
        // no accountCache in the fixture: nothing reported
        assert!(session.reported.is_none());
    }

    #[test]
    fn a_pruned_tail_of_threads_never_inflates_the_account_total() {
        // The bug story from the TS docstring: 1,149 parsed tokens against a
        // 255,350,900 account. Threads without token-bearing messages (the
        // pruned ones are simply absent) contribute nothing; the account
        // figure rides the newest session as `reported` and is NOT summed.
        let dir = TempDir::new("pruned");
        let path = dir.path("app-state.json");
        fs::write(
            &path,
            serde_json::to_string(&serde_json::json!({
                "appState": {
                    "threads": [
                        { "id": "old", "model": "deepseek/deepseek-v4-flash",
                          "messages": [{ "timestamp": NOW, "tokens": 149 }] },
                        { "id": "newest", "model": "deepseek/deepseek-v4-flash",
                          "messages": [{ "timestamp": NOW, "tokens": 1000 }] },
                    ],
                    "deletedThreads": { "pruned-id": 123 },
                },
                "accountCache": {
                    "fetchedAt": NOW + 60_000,
                    "result": { "overview": { "usage": {
                        "totalCount": 2895, "totalTokens": 255_350_900,
                        "totalCost": 6.320830080999996, "totalCredits": 9.9,
                    }}},
                },
            }))
            .unwrap(),
        )
        .unwrap();
        let result = load(&path);
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 2);
        let parsed: i64 = result
            .sessions
            .iter()
            .map(|s| total_tokens(&s.tokens))
            .sum();
        assert_eq!(parsed, 1149);
        // the reported figure attaches to the NEWEST session only
        let reported = result.sessions[1].reported.as_ref().unwrap();
        assert_eq!(result.sessions[0].reported, None);
        assert_eq!(reported.total_tokens, 255_350_900);
        assert_eq!(reported.cost_usd, Some(Some(6.320830080999996)));
        assert_eq!(reported.as_of, Some(NOW + 60_000));
        assert_eq!(
            reported.detail.as_deref(),
            Some(
                "2895 requests reported by the app; 2 thread(s) retained locally (1,149 tokens parsed)"
            )
        );
        // conservation: the aggregate counts parsed tokens only — the
        // reported figure never leaks into the grand total
        let normalized = normalized(result.sessions.clone());
        assert_eq!(aggregate(&normalized.sessions).grand_total, 1149);
        assert_eq!(
            normalized.sessions[1]
                .reported
                .as_ref()
                .unwrap()
                .total_tokens,
            255_350_900
        );
    }

    #[test]
    fn a_pruned_history_with_no_token_messages_synthesizes_the_carrier() {
        let dir = TempDir::new("carrier");
        let path = dir.path("app-state.json");
        fs::write(
            &path,
            serde_json::to_string(&serde_json::json!({
                "appState": { "threads": [
                    { "id": "empty", "model": "m", "messages": [
                        { "timestamp": NOW },            // no tokens
                        { "timestamp": NOW, "tokens": 0 },   // zero: skipped
                        { "timestamp": NOW, "tokens": -5 },  // negative: skipped
                        { "timestamp": NOW, "tokens": "7" }, // non-number: skipped
                    ]},
                ]},
                "accountCache": { "fetchedAt": NOW, "result": { "overview": { "usage": {
                    "totalTokens": 5000, "totalCount": 10,
                }}}},
            }))
            .unwrap(),
        )
        .unwrap();
        let result = load(&path);
        assert!(result.error.is_none());
        // the thread had no usable message: no session from it
        // -> the zero-token carrier keeps the account figure visible
        assert_eq!(result.sessions.len(), 1);
        let carrier = &result.sessions[0];
        assert_eq!(carrier.id, "commandcode:account");
        assert_eq!(carrier.name, "Account total (reported)");
        assert_eq!(total_tokens(&carrier.tokens), 0);
        assert_eq!(carrier.cost_usd, None);
        assert_eq!(carrier.cost_source, CostSource::Reported);
        assert!(carrier.models.is_empty());
        assert_eq!(carrier.model_basis, None);
        assert_eq!(carrier.day_basis, Some(DayBasis::Session));
        assert_eq!(carrier.started_at, NOW);
        let reported = carrier.reported.as_ref().unwrap();
        assert_eq!(reported.total_tokens, 5000);
        // neither totalCost nor totalCredits: a PRESENT null
        assert_eq!(reported.cost_usd, Some(None));
        assert_eq!(
            reported.detail.as_deref(),
            Some("10 requests reported by the app; 0 thread(s) retained locally (0 tokens parsed)")
        );
        // the carrier must not add tokens to any aggregate — but it IS a
        // session, so coverage reads ok rather than empty
        let normalized = normalized(result.sessions.clone());
        assert_eq!(aggregate(&normalized.sessions).grand_total, 0);
        assert_eq!(
            normalized.coverage.as_ref().unwrap().status,
            CoverageStatus::Ok
        );
    }

    #[test]
    fn zero_or_absent_account_totals_report_nothing() {
        let dir = TempDir::new("no-usage");
        let write = |name: &str, body: serde_json::Value| {
            let p = dir.path(name);
            fs::write(&p, serde_json::to_string(&body).unwrap()).unwrap();
            p
        };
        let thread = serde_json::json!({
            "id": "s", "model": "gpt-5",
            "messages": [{ "timestamp": NOW, "tokens": 50 }],
        });
        // totalTokens 0 -> gate closed
        let p = write(
            "zero.json",
            serde_json::json!({ "appState": { "threads": [thread] },
                "accountCache": { "result": { "overview": { "usage": { "totalTokens": 0 } } } } }),
        );
        let result = load(&p);
        assert_eq!(result.sessions.len(), 1);
        assert!(result.sessions[0].reported.is_none());
        // absent usage -> gate closed
        let p = write(
            "absent.json",
            serde_json::json!({ "appState": { "threads": [thread] } }),
        );
        assert!(load(&p).sessions[0].reported.is_none());
        // empty state -> no sessions, no error
        let p = write("empty.json", serde_json::json!({}));
        let result = load(&p);
        assert!(result.error.is_none());
        assert!(result.sessions.is_empty());
    }

    #[test]
    fn message_counts_split_by_day_and_bad_timestamps_stay_off_the_chart() {
        let dir = TempDir::new("days");
        let path = dir.path("app-state.json");
        let day2 = NOW + 86_400_000;
        fs::write(
            &path,
            serde_json::to_string(&serde_json::json!({
                "appState": { "threads": [{
                    "id": "t", "model": "gpt-5", "title": "the title",
                    "projectPath": "/work/proj",
                    "createdAt": NOW, "updatedAt": day2, "lastActivityAt": 0,
                    "messages": [
                        { "timestamp": NOW, "tokens": 30 },
                        { "timestamp": day2, "tokens": 70 },
                        { "timestamp": 0, "tokens": 10 },      // no day
                        { "tokens": 5 },                        // no timestamp
                        { "timestamp": -1, "tokens": 5 },      // negative ts
                    ],
                }]},
            }))
            .unwrap(),
        )
        .unwrap();
        let result = load(&path);
        assert_eq!(result.sessions.len(), 1);
        let session = &result.sessions[0];
        // every positive count lands in the session total regardless of ts
        assert_eq!(session.tokens.output, 30 + 70 + 10 + 5 + 5);
        assert_eq!(session.name, "the title");
        assert_eq!(session.project, "/work/proj");
        // lastActivityAt 0 falls through to updatedAt
        assert_eq!(session.last_active_at, day2);
        assert_eq!(session.started_at, NOW);
        let daily = session.daily.as_ref().unwrap();
        assert_eq!(daily.len(), 2, "ascending days");
        assert_eq!(daily[0].day, local_day_key(NOW));
        assert_eq!(daily[0].tokens.output, 30);
        assert_eq!(daily[1].day, local_day_key(day2));
        assert_eq!(daily[1].tokens.output, 70);
        assert_eq!(session.day_basis, Some(DayBasis::Request));
    }

    #[test]
    fn unknown_models_stay_unpriced_and_empty_model_names_are_kept() {
        let dir = TempDir::new("models");
        let path = dir.path("app-state.json");
        fs::write(
            &path,
            serde_json::to_string(&serde_json::json!({
                "appState": { "threads": [
                    { "id": "mystery", "model": "brand-new-model",
                      "messages": [{ "timestamp": NOW, "tokens": 10 }] },
                    { "id": "empty-model", "model": "",
                      "messages": [{ "timestamp": NOW, "tokens": 10 }] },
                    { "id": "null-model",
                      "messages": [{ "timestamp": NOW, "tokens": 10 }] },
                ]},
            }))
            .unwrap(),
        )
        .unwrap();
        let result = load(&path);
        let by = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        // no list price: null cost with the unknown source (never estimated)
        assert_eq!(by("mystery").cost_usd, None);
        assert_eq!(by("mystery").cost_source, CostSource::Unknown);
        assert_eq!(by("mystery").models[0].cost_source, CostSource::Unknown);
        // `t.model ?? 'unknown'` keeps an EMPTY string (nullish-only chain)
        assert_eq!(by("empty-model").model, "");
        // absent model -> 'unknown'
        assert_eq!(by("null-model").model, "unknown");
    }

    #[test]
    fn not_installed_and_foreign_state_fail_visibly() {
        let dir = TempDir::new("errors");
        let missing = load(&dir.path("missing.json"));
        assert!(!missing.installed);
        assert!(missing.sessions.is_empty());
        assert!(missing.error.is_none());

        let foreign = dir.path("foreign.json");
        fs::write(&foreign, "{not json").unwrap();
        let result = load(&foreign);
        assert!(result.installed);
        assert!(result.sessions.is_empty());
        assert!(result.error.is_some(), "the read failure must be visible");
    }

    /// Read-only validation against the live app-state.json on this machine —
    /// the very file the TS docstring cites (255,350,900 account tokens
    /// against a pruned two-thread tail).
    #[test]
    #[ignore = "validates against the live Command Code app-state.json"]
    fn live_state_reports_the_account_total_against_the_pruned_tail() {
        let path = {
            let mut p = super::super::registry::home();
            p.extend([
                "Library",
                "Application Support",
                "Command Code",
                "app-state.json",
            ]);
            p
        };
        if !path.exists() {
            eprintln!(
                "no live Command Code state at {} — skipping",
                path.display()
            );
            return;
        }
        let result = load(&path);
        assert!(result.installed);
        assert!(result.error.is_none(), "error: {:?}", result.error);

        let state: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let usage = state
            .pointer("/accountCache/result/overview/usage")
            .cloned();
        let reported_total = usage
            .as_ref()
            .and_then(|u| json_number(u.get("totalTokens")))
            .unwrap_or(0.0) as i64;
        assert!(reported_total > 0, "this machine has the account figure");
        let parsed: i64 = result
            .sessions
            .iter()
            .map(|s| total_tokens(&s.tokens))
            .sum();
        // the pruned tail can only ever be a fraction of the account total
        assert!(
            parsed <= reported_total,
            "parsed {parsed} exceeds the account total {reported_total}"
        );
        // exactly one session carries the reported figure: the newest, or the
        // synthesized carrier when no thread survived pruning
        let carriers = result
            .sessions
            .iter()
            .filter(|s| s.reported.is_some())
            .count();
        assert_eq!(carriers, 1, "the account figure is attached exactly once");
        let carrier = result
            .sessions
            .iter()
            .find(|s| s.reported.is_some())
            .unwrap();
        let reported = carrier.reported.as_ref().unwrap();
        assert_eq!(reported.total_tokens, reported_total);
        assert_eq!(
            reported.cost_usd,
            Some(
                usage
                    .as_ref()
                    .and_then(|u| json_number(u.get("totalCost")))
                    .or_else(|| usage
                        .as_ref()
                        .and_then(|u| json_number(u.get("totalCredits"))))
            )
        );
        assert!(reported.as_of.is_some(), "fetchedAt is recorded");
        assert!(
            reported
                .detail
                .as_deref()
                .unwrap()
                .contains("thread(s) retained locally")
        );
        // per-message day slices never exceed their session
        for session in &result.sessions {
            if let Some(daily) = &session.daily {
                let sum: i64 = daily.iter().map(|d| total_tokens(&d.tokens)).sum();
                assert!(sum <= total_tokens(&session.tokens));
                let mut sorted = daily.clone();
                sorted.sort_by(|a, b| a.day.cmp(&b.day));
                assert_eq!(*daily, sorted);
            }
            assert_eq!(
                session.tokens.input, 0,
                "the output bucket is the only invented-free bucket"
            );
        }
        let normalized = normalized(result.sessions.clone());
        assert_eq!(aggregate(&normalized.sessions).grand_total, parsed);
        eprintln!(
            "live commandcode: {} session(s), {} parsed tokens, account reports {}",
            result.sessions.len(),
            parsed,
            reported_total
        );
    }
}
