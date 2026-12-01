//! CLI JSON serialization for the shared usage snapshot.

use serde_json::{Map, Value, json};
pub use tokenwhor_app::{StatsOptions, StatsService, StatsSnapshot, snapshot_from_harnesses};
use tokenwhor_core::format::{fmt_cost, fmt_tokens};
use tokenwhor_core::quota::quota_summary;

use crate::cli::CliArgs;

/// Harness → providers → accounts → models, with `shareOfAll` against the
/// grand total, coverage and quota (TS `hierarchy`, stats-service.ts:57).
/// Unknowns are explicit rows: a null provider is "Unknown provider", a null
/// account "Unknown account".
pub fn hierarchy(snapshot: &StatsSnapshot) -> Value {
    let grand_total = snapshot.aggregate.grand_total;
    Value::Array(
        snapshot
            .harnesses
            .iter()
            .map(|h| {
                let rows: Vec<&tokenwhor_core::aggregate::AttributionTotal> = snapshot
                    .aggregate
                    .by_attribution
                    .iter()
                    .filter(|r| r.harness == h.id)
                    .collect();

                // `[...new Set(rows.map(r => r.provider))]` — first-seen order
                let mut provider_order: Vec<Option<&String>> = Vec::new();
                for row in &rows {
                    let provider = row.provider.as_ref();
                    if !provider_order.contains(&provider) {
                        provider_order.push(provider);
                    }
                }
                let providers: Vec<Value> = provider_order
                    .into_iter()
                    .map(|provider| {
                        let parts: Vec<&tokenwhor_core::aggregate::AttributionTotal> = rows
                            .iter()
                            .filter(|r| r.provider.as_ref() == provider)
                            .copied()
                            .collect();
                        // `[...new Set(parts.map(r => r.account?.id ?? null))]`
                        let mut account_order: Vec<Option<&str>> = Vec::new();
                        for row in &parts {
                            let account = row.account.as_ref().map(|a| a.id.as_str());
                            if !account_order.contains(&account) {
                                account_order.push(account);
                            }
                        }
                        let accounts: Vec<Value> = account_order
                            .into_iter()
                            .map(|account_id| {
                                let models: Vec<&tokenwhor_core::aggregate::AttributionTotal> =
                                    parts
                                        .iter()
                                        .filter(|r| {
                                            r.account.as_ref().map(|a| a.id.as_str()) == account_id
                                        })
                                        .copied()
                                        .collect();
                                json!({
                                    "account": models.first().and_then(|r| r.account.clone())
                                        .map(|a| serde_json::to_value(&a).unwrap_or(Value::Null))
                                        .unwrap_or(Value::Null),
                                    "label": if account_id.is_some() { "Known account" } else { "Unknown account" },
                                    "tokens": models.iter().map(|r| r.total).sum::<i64>(),
                                    "models": models
                                        .iter()
                                        .map(|r| {
                                            json!({
                                                "model": r.model,
                                                "tokens": r.total,
                                                "breakdown": breakdown_value(&r.tokens),
                                                "costUsd": r.cost_usd,
                                                "costHasUnknown": r.cost_has_unknown,
                                            })
                                        })
                                        .collect::<Vec<Value>>(),
                                })
                            })
                            .collect();
                        json!({
                            "provider": provider.map(|p| Value::from(p.as_str())).unwrap_or(Value::Null),
                            "label": provider.cloned().unwrap_or_else(|| "Unknown provider".to_string()),
                            "tokens": parts.iter().map(|r| r.total).sum::<i64>(),
                            "accounts": accounts,
                        })
                    })
                    .collect();

                let total = snapshot
                    .aggregate
                    .by_harness
                    .get(&h.id)
                    .map(|t| t.total)
                    .unwrap_or(0);
                let share = if grand_total != 0 {
                    total as f64 / grand_total as f64
                } else {
                    0.0
                };
                let mut entry = Map::new();
                entry.insert("harness".into(), json!(h.id.as_str()));
                entry.insert("tokens".into(), json!(total));
                entry.insert("shareOfAll".into(), json!(share));
                entry.insert("providers".into(), Value::Array(providers));
                // `coverage: h.coverage` — undefined is dropped by JSON.stringify
                if let Some(coverage) = &h.coverage {
                    entry.insert(
                        "coverage".into(),
                        serde_json::to_value(coverage).unwrap_or(Value::Null),
                    );
                }
                entry.insert(
                    "quota".into(),
                    serde_json::to_value(quota_summary(
                        &h.id,
                        h.quotas.as_deref().unwrap_or(&[]),
                        tokenwhor_core::normalize::now_ms(),
                    ))
                    .unwrap_or(Value::Null),
                );
                Value::Object(entry)
            })
            .collect(),
    )
}

fn breakdown_value(tokens: &tokenwhor_core::types::TokenBreakdown) -> Value {
    json!({
        "input": tokens.input,
        "output": tokens.output,
        "cacheRead": tokens.cache_read,
        "cacheWrite": tokens.cache_write,
        "reasoning": tokens.reasoning,
    })
}

/// The `--json` document (TS `runJson`, cli.ts:113-193), pretty-printed with
/// a 2-space indent exactly like `JSON.stringify(out, null, 2)`.
pub fn run_json(args: &CliArgs) -> Result<String, String> {
    if !args.validation_errors.is_empty() {
        return Err(args.validation_errors.join("; "));
    }
    let mut service = StatsService::new(args.stats_options());
    let snapshot = service.query(args.days)?;
    Ok(serde_json::to_string_pretty(&json_value(&snapshot)).expect("snapshot is serializable"))
}

/// Build the document object in the TS field order (cli.ts:119-192).
pub fn json_value(snapshot: &StatsSnapshot) -> Value {
    let agg = &snapshot.aggregate;

    let totals = {
        let mut tokens = Map::new();
        tokens.insert("input".into(), json!(agg.total_tokens.input));
        tokens.insert("output".into(), json!(agg.total_tokens.output));
        tokens.insert("cacheRead".into(), json!(agg.total_tokens.cache_read));
        tokens.insert("cacheWrite".into(), json!(agg.total_tokens.cache_write));
        tokens.insert("reasoning".into(), json!(agg.total_tokens.reasoning));
        tokens.insert("total".into(), json!(agg.grand_total));
        json!({
            "tokens": Value::Object(tokens),
            "tokensHuman": fmt_tokens(agg.grand_total as f64),
            "costUsd": agg.total_cost_usd,
            "costHuman": fmt_cost(agg.total_cost_usd),
            "costHasUnknown": agg.total_cost_has_unknown,
            "sessions": agg.session_count,
        })
    };

    let harnesses: Vec<Value> = snapshot
        .harnesses
        .iter()
        .map(|h| {
            let mut entry = Map::new();
            entry.insert("id".into(), json!(h.id.as_str()));
            entry.insert("name".into(), json!(h.name));
            entry.insert("installed".into(), json!(h.installed));
            entry.insert("dataPath".into(), json!(h.data_path));
            if let Some(error) = &h.error {
                entry.insert("error".into(), json!(error));
            }
            if let Some(coverage) = &h.coverage {
                entry.insert(
                    "coverage".into(),
                    serde_json::to_value(coverage).unwrap_or(Value::Null),
                );
            }
            if snapshot.hosted.includes_local()
                && let Some(source) = snapshot
                    .source_health
                    .iter()
                    .find(|source| source.id == h.id)
            {
                entry.insert(
                    "lastSuccessfulScanAt".into(),
                    json!(source.last_successful_scan_at),
                );
            }
            entry.insert("sessions".into(), json!(h.sessions.len()));
            // `...(agg.byHarness.get(h.id) ? { tokens, costUsd } : {})`
            if let Some(total) = agg.by_harness.get(&h.id) {
                entry.insert("tokens".into(), json!(total.total));
                entry.insert("costUsd".into(), json!(total.cost_usd));
            }
            Value::Object(entry)
        })
        .collect();

    let daily: Vec<Value> = agg
        .by_day
        .iter()
        .map(|d| {
            let by_harness: Map<String, Value> = d
                .by_harness
                .iter()
                .map(|(id, tokens)| (id.as_str().to_string(), json!(tokens)))
                .collect();
            json!({
                "day": d.day,
                "tokens": d.total,
                "costUsd": d.cost_usd,
                "sessions": d.sessions,
                "exact": d.exact,
                "byHarness": Value::Object(by_harness),
            })
        })
        .collect();

    let models: Vec<Value> = agg
        .by_model
        .iter()
        .map(|m| {
            let mut entry = Map::new();
            entry.insert("key".into(), json!(m.key));
            entry.insert("model".into(), json!(m.model));
            entry.insert(
                "provider".into(),
                m.provider.clone().map(Value::from).unwrap_or(Value::Null),
            );
            entry.insert(
                "harnesses".into(),
                Value::Array(m.harnesses.iter().map(|h| json!(h.as_str())).collect()),
            );
            entry.insert("total".into(), json!(m.total));
            let tokens = breakdown_value(&m.tokens);
            for (key, value) in tokens.as_object().into_iter().flatten() {
                entry.insert(key.clone(), value.clone());
            }
            entry.insert("costUsd".into(), json!(m.cost_usd));
            entry.insert("costSource".into(), json!(m.cost_source));
            entry.insert("costHasUnknown".into(), json!(m.cost_has_unknown));
            Value::Object(entry)
        })
        .collect();

    let providers: Vec<Value> = agg
        .by_provider
        .iter()
        .map(|p| {
            let mut entry = Map::new();
            entry.insert("provider".into(), json!(p.provider));
            entry.insert(
                "harnesses".into(),
                Value::Array(p.harnesses.iter().map(|h| json!(h.as_str())).collect()),
            );
            entry.insert(
                "models".into(),
                Value::Array(p.models.iter().map(|m| json!(m)).collect()),
            );
            entry.insert("total".into(), json!(p.total));
            let tokens = breakdown_value(&p.tokens);
            for (key, value) in tokens.as_object().into_iter().flatten() {
                entry.insert(key.clone(), value.clone());
            }
            entry.insert("costUsd".into(), json!(p.cost_usd));
            entry.insert("costHasUnknown".into(), json!(p.cost_has_unknown));
            Value::Object(entry)
        })
        .collect();

    let attribution: Vec<Value> = agg
        .by_attribution
        .iter()
        .map(|r| {
            json!({
                "key": r.key,
                "harness": r.harness.as_str(),
                "provider": r.provider.clone().map(Value::from).unwrap_or(Value::Null),
                "account": r.account.clone()
                    .map(|a| serde_json::to_value(&a).unwrap_or(Value::Null))
                    .unwrap_or(Value::Null),
                "model": r.model,
                "tokens": breakdown_value(&r.tokens),
                "total": r.total,
                "costUsd": r.cost_usd,
                "costHasUnknown": r.cost_has_unknown,
            })
        })
        .collect();

    let projects: Vec<Value> = agg
        .by_project
        .iter()
        .map(|p| {
            json!({
                "project": p.project,
                "tokens": p.tokens,
                "costUsd": p.cost_usd,
                "sessions": p.sessions,
            })
        })
        .collect();

    json!({
        "schemaVersion": snapshot.schema_version,
        "generatedAt": snapshot.generated_at,
        "timezone": snapshot.timezone,
        "range": { "days": snapshot.days },
        "totals": totals,
        // how much of the daily chart rests on per-request timestamps
        "dayAccuracy": {
            "exactTokens": agg.day_exactness.exact_tokens,
            "inexactTokens": agg.day_exactness.inexact_tokens,
        },
        "harnesses": harnesses,
        "daily": daily,
        "models": models,
        "providers": providers,
        // includes explicit unknown provider/account/model buckets
        "hierarchy": hierarchy(snapshot),
        // Cloud state is additive metadata. Device counts are derived from
        // cached snapshots and are never merged by raw session ID.
        "hosted": {
            "state": snapshot.hosted.cloud_state,
            "device": Value::Null,
            "selectedDevice": &snapshot.hosted.selected_device,
            "syncedAt": snapshot.hosted.last_sync_at,
            "pendingChanges": snapshot.hosted.pending_changes,
            "error": &snapshot.hosted.error,
            "devices": snapshot.hosted.devices.iter().map(|device| {
                let count = snapshot.hosted.remote_counts.iter()
                    .find(|(id, _)| id == &device.id).map(|(_, n)| *n).unwrap_or(0);
                json!({"id": &device.id, "name": &device.name, "revoked": device.revoked,
                      "lastSyncAt": device.last_sync_at, "sessions": count})
            }).collect::<Vec<_>>(),
        },
        "attribution": attribution,
        "projects": projects,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::HostedInfo;
    use tokenwhor_core::normalize::normalize_result;
    use tokenwhor_core::types::{CostSource, HarnessCoverage, ModelUsage, empty_tokens};
    use tokenwhor_core::types::{CoverageStatus, ProviderInfo};
    use tokenwhor_core::types::{HarnessId, HarnessResult, SessionUsage};

    /// One session with a model under a provider + account, run through
    /// normalize so coverage exists, like every real scan result.
    fn fixture() -> Vec<HarnessResult> {
        let session = SessionUsage {
            id: "s1".into(),
            harness: HarnessId::new("zcode"),
            account: None,
            model_basis: None,
            name: "session".into(),
            project: "/work".into(),
            model: "glm-5.3".into(),
            started_at: 1_700_000_000_000,
            last_active_at: 1_700_000_000_000,
            tokens: tokenwhor_core::types::TokenBreakdown {
                input: 100,
                ..empty_tokens()
            },
            cost_usd: Some(0.001),
            cost_source: CostSource::Estimated,
            models: vec![ModelUsage {
                model: "glm-5.3".into(),
                provider: Some("z.ai".into()),
                account: Some(tokenwhor_core::types::AccountRef {
                    id: "acct".into(),
                    source: tokenwhor_core::types::AccountSource::Recorded,
                }),
                tokens: tokenwhor_core::types::TokenBreakdown {
                    input: 100,
                    ..empty_tokens()
                },
                cost_usd: Some(0.001),
                cost_source: CostSource::Estimated,
                api_calls: None,
            }],
            daily: None,
            day_basis: None,
            reported: None,
        };
        let raw = HarnessResult {
            id: HarnessId::new("zcode"),
            name: "ZCode".into(),
            data_path: "/nope".into(),
            installed: false,
            sessions: vec![session],
            error: None,
            coverage: None,
            quotas: None,
        };
        vec![normalize_result(
            raw,
            &ProviderInfo::new("zcode", "ZCode", "/nope"),
        )]
    }

    fn now() -> i64 {
        1_700_000_000_000
    }

    #[test]
    fn snapshot_shape_matches_the_ts_fields() {
        let snapshot = snapshot_from_harnesses(fixture(), None, now(), HostedInfo::off()).unwrap();
        assert_eq!(snapshot.schema_version, 1);
        assert_eq!(snapshot.days, None);
        assert_eq!(snapshot.aggregate.grand_total, 100);
        assert_eq!(snapshot.stats.total_tokens, 100);
        assert_eq!(snapshot.harnesses.len(), 1);
        // days=0 is the TS validation error
        assert_eq!(
            snapshot_from_harnesses(fixture(), Some(0), now(), HostedInfo::off()).unwrap_err(),
            "Days must be a positive integer".to_string()
        );
    }

    #[test]
    fn hierarchy_nests_harness_provider_account_model() {
        let snapshot = snapshot_from_harnesses(fixture(), None, now(), HostedInfo::off()).unwrap();
        let h = hierarchy(&snapshot);
        let row = &h.as_array().unwrap()[0];
        assert_eq!(row["harness"], "zcode");
        assert_eq!(row["tokens"], 100);
        assert!((row["shareOfAll"].as_f64().unwrap() - 1.0).abs() < 1e-12);
        assert_eq!(row["quota"]["availability"], "unavailable");
        assert!(
            row["coverage"].is_object(),
            "coverage present post-normalize"
        );
        let provider = &row["providers"][0];
        assert_eq!(provider["provider"], "z.ai");
        assert_eq!(provider["tokens"], 100);
        let account = &provider["accounts"][0];
        assert_eq!(account["label"], "Known account");
        assert_eq!(account["account"]["id"], "acct");
        assert_eq!(account["models"][0]["model"], "glm-5.3");
        assert_eq!(account["models"][0]["breakdown"]["input"], 100);
    }

    #[test]
    fn json_document_carries_the_ts_key_set_and_order() {
        let snapshot = snapshot_from_harnesses(fixture(), None, now(), HostedInfo::off()).unwrap();
        let doc = json_value(&snapshot);
        let keys: Vec<&str> = doc
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "schemaVersion",
                "generatedAt",
                "timezone",
                "range",
                "totals",
                "dayAccuracy",
                "harnesses",
                "daily",
                "models",
                "providers",
                "hierarchy",
                "hosted",
                "attribution",
                "projects",
            ]
        );
        let totals = &doc["totals"];
        assert_eq!(totals["tokens"]["total"], 100);
        assert_eq!(totals["sessions"], 1);
        assert_eq!(totals["costUsd"], 0.001);
        let harness = &doc["harnesses"][0];
        assert_eq!(harness["id"], "zcode");
        assert_eq!(harness["sessions"], 1);
        assert_eq!(harness["tokens"], 100);
        assert!(harness.get("error").is_none(), "no error key when clean");
        let model = &doc["models"][0];
        assert_eq!(model["key"], "z.ai/glm-5.3");
        assert_eq!(model["costSource"], "estimated");
        assert_eq!(model["provider"], "z.ai");
        assert_eq!(doc["hosted"]["state"], "off");
        assert_eq!(doc["hosted"]["devices"].as_array().unwrap().len(), 0);
        let attribution = &doc["attribution"][0];
        assert_eq!(attribution["harness"], "zcode");
        assert_eq!(attribution["account"]["id"], "acct");
        assert_eq!(doc["range"]["days"], Value::Null);
    }

    #[test]
    fn a_harness_without_usage_omits_its_token_keys() {
        // installed-but-empty: byHarness has no entry, so the spread in
        // cli.ts:142 adds neither `tokens` nor `costUsd`
        let mut harnesses = fixture();
        harnesses[0].sessions.clear();
        if let Some(HarnessCoverage { status, .. }) = harnesses[0].coverage.as_mut() {
            *status = CoverageStatus::Empty;
        }
        let snapshot = snapshot_from_harnesses(harnesses, None, now(), HostedInfo::off()).unwrap();
        let doc = json_value(&snapshot);
        let harness = &doc["harnesses"][0];
        assert!(harness.get("tokens").is_none());
        assert!(harness.get("costUsd").is_none());
        assert_eq!(doc["totals"]["tokens"]["total"], 0);
    }
}
