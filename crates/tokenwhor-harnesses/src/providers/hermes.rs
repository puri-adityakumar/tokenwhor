//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/hermes.ts`.
//!
//! Hermes — `~/.hermes/state.db`. The `sessions` table carries the rolled-up
//! per-session totals; `session_model_usage` holds per-model rollups with the
//! **billing_provider** dimension — the upstream that BILLED the request
//! (`billing_provider` plus optional `billing_base_url` routing evidence),
//! not the API protocol that served it.
//!
//! Cost preference: hermes records its own `estimated_cost_usd`; a positive
//! one is preferred verbatim with the `reported` source, and only otherwise
//! does the local price table estimate (`estimateCostFor`, keyed by the
//! billing provider so its multiplier applies).
//!
//! hermes keeps per-model rollups and a `messages.token_count` column, but
//! the latter is entirely NULL and the former carries no per-request
//! timestamp — so there is nothing to split a multi-day session on. Declared
//! as session-dated so the health view can report the inaccuracy instead of
//! the chart looking exact.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::Connection;
use serde_json::Value as Json;
use tokenwhor_core::types::{
    AccountRef, CostSource, DayBasis, HarnessId, HarnessResult, ModelBasis, ModelUsage,
    ProviderInfo, SessionUsage, TokenBreakdown,
};

use crate::attribution::{account_from_metadata, upstream_from_metadata};
use crate::pricing::estimate_cost_for;
use crate::sqlite::open_readonly;
use crate::sqlite_identity::{identity_columns, identity_metadata};

struct SessionRow {
    id: String,
    display_name: Option<String>,
    model: Option<String>,
    started_at: Option<f64>,
    ended_at: Option<f64>,
    tokens: TokenBreakdown,
    account: Option<AccountRef>,
}

struct ModelRow {
    session_id: String,
    model: String,
    billing_provider: Option<String>,
    billing_base_url: Option<String>,
    api_call_count: Option<i64>,
    tokens: TokenBreakdown,
    estimated_cost_usd: Option<f64>,
    account: Option<AccountRef>,
}

/// hermes stores epoch SECONDS (float) (TS `ms`, hermes.ts:51).
fn ms(sec: Option<f64>) -> i64 {
    match sec {
        Some(sec) => (sec * 1000.0).round() as i64,
        None => 0,
    }
}

fn query_sessions(db: &Connection) -> Result<Vec<SessionRow>, String> {
    let ident = identity_columns(db, "sessions")?;
    let sql = format!(
        "SELECT id, display_name, model, started_at, ended_at, \
                input_tokens, output_tokens, cache_read_tokens, \
                cache_write_tokens, reasoning_tokens, {ident} \
         FROM sessions \
         WHERE COALESCE(input_tokens,0) + COALESCE(output_tokens,0) \
             + COALESCE(cache_read_tokens,0) + COALESCE(reasoning_tokens,0) > 0"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(SessionRow {
                id: row.get(0)?,
                display_name: row.get(1)?,
                model: row.get(2)?,
                started_at: row.get(3)?,
                ended_at: row.get(4)?,
                tokens: TokenBreakdown {
                    input: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    output: row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    cache_read: row.get::<_, Option<i64>>(7)?.unwrap_or(0),
                    cache_write: row.get::<_, Option<i64>>(8)?.unwrap_or(0),
                    reasoning: row.get::<_, Option<i64>>(9)?.unwrap_or(0),
                },
                account: account_from_metadata(
                    "hermes",
                    &identity_metadata(row.get(10)?, row.get(11)?, row.get(12)?),
                ),
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

fn query_model_usage(db: &Connection) -> Result<Vec<ModelRow>, String> {
    let ident = identity_columns(db, "session_model_usage")?;
    let sql = format!(
        "SELECT session_id, model, billing_provider, billing_base_url, api_call_count, \
                input_tokens, output_tokens, cache_read_tokens, \
                cache_write_tokens, reasoning_tokens, \
                estimated_cost_usd, last_seen, {ident} \
         FROM session_model_usage"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(ModelRow {
                session_id: row.get(0)?,
                model: row.get(1)?,
                billing_provider: row.get(2)?,
                billing_base_url: row.get(3)?,
                api_call_count: row.get(4)?,
                tokens: TokenBreakdown {
                    input: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    output: row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    cache_read: row.get::<_, Option<i64>>(7)?.unwrap_or(0),
                    cache_write: row.get::<_, Option<i64>>(8)?.unwrap_or(0),
                    reasoning: row.get::<_, Option<i64>>(9)?.unwrap_or(0),
                },
                estimated_cost_usd: row.get(10)?,
                account: account_from_metadata(
                    "hermes",
                    &identity_metadata(row.get(12)?, row.get(13)?, row.get(14)?),
                ),
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

/// The TS `load()` body; a failed read becomes `result.error` (hermes.ts:166).
fn collect_into(db_path: &Path, result: &mut HarnessResult) -> Result<(), String> {
    let db = open_readonly(db_path).map_err(|e| e.to_string())?;
    let sessions = query_sessions(&db)?;
    let model_rows = query_model_usage(&db)?;

    let mut by_session: HashMap<String, Vec<&ModelRow>> = HashMap::new();
    for m in &model_rows {
        by_session.entry(m.session_id.clone()).or_default().push(m);
    }

    for s in &sessions {
        let account = &s.account;
        let mut models: Vec<ModelUsage> = Vec::new();
        for m in by_session.get(&s.id).into_iter().flatten() {
            // hermes reports its own estimate; fall back to our price table
            // (keyed by the billing provider so its multiplier applies). Only
            // a POSITIVE estimate counts — zero/negative/null falls through.
            let reported = m.estimated_cost_usd.filter(|c| *c > 0.0);
            let cost = match reported {
                Some(cost) => Some(cost),
                None => estimate_cost_for(m.billing_provider.as_deref(), &m.model, &m.tokens, None),
            };
            let cost_source = if reported.is_some() {
                CostSource::Reported
            } else if cost.is_none() {
                CostSource::Unknown
            } else {
                CostSource::Estimated
            };
            // the billing dimension: routing evidence (billing_base_url)
            // first, then the billing_provider field with its aliases
            let provider = upstream_from_metadata(&serde_json::json!({
                "billing_base_url": m.billing_base_url.clone().map(Json::String).unwrap_or(Json::Null),
                "billing_provider": m.billing_provider.clone().map(Json::String).unwrap_or(Json::Null),
            }));
            models.push(ModelUsage {
                model: m.model.clone(),
                provider,
                account: m.account.clone().or_else(|| account.clone()),
                tokens: m.tokens,
                cost_usd: cost,
                cost_source,
                api_calls: m.api_call_count,
            });
        }
        // sorted by input+output only (not the five-bucket total), descending
        models.sort_by(|a, b| {
            (b.tokens.input + b.tokens.output).cmp(&(a.tokens.input + a.tokens.output))
        });

        let mut cost_usd: Option<f64> = Some(0.0);
        for m in &models {
            match m.cost_usd {
                None => {
                    cost_usd = None;
                    break;
                }
                Some(cost) => cost_usd = cost_usd.map(|acc| acc + cost),
            }
        }
        if models.is_empty() {
            // no per-model rollup: estimate the whole session against the
            // session's own model, with no billing provider (no multiplier)
            cost_usd = estimate_cost_for(None, s.model.as_deref().unwrap_or(""), &s.tokens, None);
        }

        result.sessions.push(SessionUsage {
            id: s.id.clone(),
            harness: HarnessId::new("hermes"),
            account: s.account.clone(),
            model_basis: Some(ModelBasis::Request),
            // `s.display_name || s.model || s.id` — empty strings fall through
            name: s
                .display_name
                .as_deref()
                .filter(|n| !n.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    s.model
                        .as_deref()
                        .filter(|m| !m.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| s.id.clone()),
            project: String::new(),
            // `s.model ?? models[0]?.model ?? 'unknown'` — nullish only, so
            // an EMPTY session model string stays empty rather than falling
            // through to a part
            model: s
                .model
                .clone()
                .or_else(|| models.first().map(|m| m.model.clone()))
                .unwrap_or_else(|| "unknown".to_string()),
            started_at: ms(s.started_at),
            last_active_at: {
                let ended = ms(s.ended_at);
                if ended != 0 { ended } else { ms(s.started_at) }
            },
            tokens: s.tokens,
            cost_usd,
            // session-level cost is never 'reported', even when every part is
            cost_source: if cost_usd.is_none() {
                CostSource::Unknown
            } else {
                CostSource::Estimated
            },
            models,
            daily: None,
            day_basis: Some(DayBasis::Session),
            reported: None,
        });
    }
    Ok(())
}

/// Scan the Hermes database at `db_path` (TS `hermesProvider.load()`,
/// hermes.ts:57).
pub fn load(db_path: &Path) -> HarnessResult {
    let mut result = HarnessResult {
        id: HarnessId::new("hermes"),
        name: "Hermes".to_string(),
        installed: db_path.exists(),
        data_path: db_path.to_string_lossy().into_owned(),
        sessions: Vec::new(),
        error: None,
        coverage: None,
        quotas: None,
    };
    if !result.installed {
        return result;
    }
    if let Err(err) = collect_into(db_path, &mut result) {
        result.error = Some(err);
    }
    result
}

/// The collector registered in [`super::registry`] (the TS `load()` half of
/// `hermesProvider`); a read error becomes `result.error`, never a throw.
pub fn collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    Ok(load(Path::new(&info.data_path)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use tokenwhor_core::normalize::normalize_result;
    use tokenwhor_core::types::{CoverageStatus, ProviderInfo};

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "tokenwhor-hermes-test-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn path(&self, name: &str) -> std::path::PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The exact backend-fixture schema (TS backend.test.ts:835): seconds
    /// timestamps, identity columns on both tables.
    const FIXTURE_SCHEMA: &str = "CREATE TABLE sessions(id TEXT,display_name TEXT,model TEXT,started_at REAL,ended_at REAL,
        input_tokens INTEGER,output_tokens INTEGER,cache_read_tokens INTEGER,cache_write_tokens INTEGER,reasoning_tokens INTEGER,message_count INTEGER,account_id TEXT);
        CREATE TABLE session_model_usage(session_id TEXT,model TEXT,billing_provider TEXT,billing_base_url TEXT,api_call_count INTEGER,
        input_tokens INTEGER,output_tokens INTEGER,cache_read_tokens INTEGER,cache_write_tokens INTEGER,reasoning_tokens INTEGER,
        estimated_cost_usd REAL,actual_cost_usd REAL,last_seen REAL,account_id TEXT);";

    fn fixture_db(path: &std::path::Path, inserts: &str) {
        let db = Connection::open(path).unwrap();
        db.execute_batch(&format!("{FIXTURE_SCHEMA}{inserts}"))
            .unwrap();
    }

    const NOW: i64 = 1_700_000_000_000;

    #[test]
    fn the_backend_fixture_session_scans_to_one_ok_session_of_100_tokens() {
        // Ported from the TS loadAll integration fixture (backend.test.ts:835):
        // estimated_cost_usd = 0 is NOT positive, so the estimate path prices
        // gpt-5 at the gmi multiplier — exactly what the TS loop asserts.
        let dir = TempDir::new("fixture");
        let db_path = dir.path("state.db");
        fixture_db(
            &db_path,
            &format!(
                "INSERT INTO sessions VALUES('s','fixture','gpt-5',{sec},{sec},100,0,0,0,0,1,'a');
                 INSERT INTO session_model_usage VALUES('s','gpt-5','gmi',NULL,1,100,0,0,0,0,0,0,{sec},'a');",
                sec = NOW / 1000
            ),
        );
        let raw = load(&db_path);
        assert!(raw.installed);
        assert!(raw.error.is_none(), "{:?}", raw.error);
        assert_eq!(raw.id.as_str(), "hermes");
        assert_eq!(raw.name, "Hermes");

        let info = ProviderInfo::new("hermes", "Hermes", &db_path.to_string_lossy());
        let result = normalize_result(raw, &info);
        assert_eq!(result.coverage.as_ref().unwrap().status, CoverageStatus::Ok);
        assert_eq!(result.sessions.len(), 1);
        let session = &result.sessions[0];
        assert_eq!(session.tokens.input, 100);
        assert_eq!(result.coverage.as_ref().unwrap().account_tokens, 100);
        assert_eq!(result.coverage.as_ref().unwrap().provider_tokens, 100);
        // the billing dimension: billing_provider 'gmi' with no base url
        assert_eq!(session.models[0].provider.as_deref(), Some("gmi"));
        assert_eq!(session.models[0].model, "gpt-5");
        assert_eq!(session.models[0].api_calls, Some(1));
        // hermes's 0 estimate is not positive -> estimate at the gmi
        // multiplier: 100 * $1.25/1M * 0.3
        assert_eq!(session.models[0].cost_source, CostSource::Estimated);
        assert!((session.models[0].cost_usd.unwrap() - 100.0 * 1.25 / 1e6 * 0.3).abs() < 1e-12);
        assert_eq!(session.cost_source, CostSource::Estimated);
        assert!((session.cost_usd.unwrap() - 100.0 * 1.25 / 1e6 * 0.3).abs() < 1e-12);
        // seconds -> ms timestamps; ended_at falls back to started_at
        assert_eq!(session.started_at, NOW);
        assert_eq!(session.last_active_at, NOW);
        assert_eq!(session.model_basis, Some(ModelBasis::Request));
        assert!(session.daily.is_none());
        assert_eq!(session.day_basis, Some(DayBasis::Session));
        assert_eq!(session.name, "fixture");
        assert_eq!(session.model, "gpt-5");
        assert_eq!(
            session.account,
            account_from_metadata("hermes", &serde_json::json!({ "account_id": "a" }))
        );
    }

    #[test]
    fn a_positive_hermes_estimate_is_preferred_over_the_price_table() {
        let dir = TempDir::new("estimate");
        let db_path = dir.path("state.db");
        fixture_db(
            &db_path,
            &format!(
                "INSERT INTO sessions VALUES('reported','n','mystery-model',{s},{s},1000000,0,0,0,0,1,NULL);
                 INSERT INTO session_model_usage VALUES('reported','mystery-model','gmi',NULL,2,1000000,0,0,0,0,0.42,1.0,{s},NULL);
                 INSERT INTO sessions VALUES('zero-estimate','n','gpt-5',{s},{s},1000000,0,0,0,0,1,NULL);
                 INSERT INTO session_model_usage VALUES('zero-estimate','gpt-5','gmi',NULL,1,1000000,0,0,0,0,0,NULL,{s},NULL);
                 INSERT INTO sessions VALUES('null-estimate','n','gpt-5',{s},{s},1000000,0,0,0,0,1,NULL);
                 INSERT INTO session_model_usage VALUES('null-estimate','gpt-5','gmi',NULL,1,1000000,0,0,0,0,NULL,NULL,{s},NULL);
                 INSERT INTO sessions VALUES('negative','n','gpt-5',{s},{s},1000000,0,0,0,0,1,NULL);
                 INSERT INTO session_model_usage VALUES('negative','gpt-5','gmi',NULL,1,1000000,0,0,0,0,-3,NULL,{s},NULL);",
                s = NOW / 1000
            ),
        );
        let result = load(&db_path);
        assert!(result.error.is_none());
        let by = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        // 0.42 wins even though the model has no list price at all
        let reported = by("reported");
        assert_eq!(reported.models[0].cost_usd, Some(0.42));
        assert_eq!(reported.models[0].cost_source, CostSource::Reported);
        assert_eq!(reported.cost_usd, Some(0.42));
        // the session source stays 'estimated' even with a reported part
        assert_eq!(reported.cost_source, CostSource::Estimated);
        // zero / null / negative estimates all fall to the price table
        for id in ["zero-estimate", "null-estimate", "negative"] {
            assert_eq!(by(id).models[0].cost_source, CostSource::Estimated, "{id}");
            assert!(
                (by(id).models[0].cost_usd.unwrap() - 1_000_000.0 * 1.25 / 1e6 * 0.3).abs() < 1e-12,
                "{id}"
            );
        }
    }

    #[test]
    fn the_billing_dimension_resolves_endpoints_fields_and_aliases() {
        let dir = TempDir::new("billing");
        let db_path = dir.path("state.db");
        fixture_db(
            &db_path,
            &format!(
                "INSERT INTO sessions VALUES('s','n',NULL,{s},{s},400,0,0,0,0,1,NULL);
                 INSERT INTO session_model_usage VALUES('s','m','custom-gw','https://api.gmi-serving.com/v1',1,100,0,0,0,0,NULL,NULL,{s},NULL);
                 INSERT INTO session_model_usage VALUES('s','m','gmi-cloud',NULL,1,100,0,0,0,0,NULL,NULL,{s},NULL);
                 INSERT INTO session_model_usage VALUES('s','m','fireworks',NULL,1,100,0,0,0,0,NULL,NULL,{s},NULL);
                 INSERT INTO session_model_usage VALUES('s','m','openai-compatible',NULL,1,100,0,0,0,0,NULL,NULL,{s},NULL);",
                s = NOW / 1000
            ),
        );
        let result = load(&db_path);
        assert!(result.error.is_none());
        let session = &result.sessions[0];
        assert_eq!(session.models.len(), 4);
        let provider_of = |i: usize| session.models[i].provider.as_deref();
        // routing evidence beats the billing_provider field
        assert_eq!(provider_of(0), Some("gmi"));
        // the gmi-cloud and fireworks field aliases resolve
        assert_eq!(provider_of(1), Some("gmi"));
        assert_eq!(provider_of(2), Some("fireworks-ai"));
        // an OpenAI-compat protocol label is not a billing upstream
        assert_eq!(provider_of(3), None);
        // parts keep their identities; rows with none fall back to the session
        assert!(session.models.iter().all(|m| m.account.is_none()));
    }

    #[test]
    fn parts_sort_by_input_plus_output_and_split_accounts_follow_rows() {
        let dir = TempDir::new("parts");
        let db_path = dir.path("state.db");
        fixture_db(
            &db_path,
            &format!(
                "INSERT INTO sessions VALUES('s',NULL,NULL,{s},{s},100,0,0,0,700,1,'sess-acct');
                 INSERT INTO session_model_usage VALUES('s','small-io-big-total','gmi',NULL,1,10,0,500,0,600,NULL,NULL,{s},'row-acct');
                 INSERT INTO session_model_usage VALUES('s','big-io','gmi',NULL,9,90,5,0,0,0,NULL,NULL,{s},NULL);
                 INSERT INTO session_model_usage VALUES('s','mid','gmi',NULL,3,50,0,0,0,0,NULL,NULL,{s},NULL);",
                s = NOW / 1000
            ),
        );
        let result = load(&db_path);
        let session = &result.sessions[0];
        // input+output only: big-io (95) > mid (50) > small-io-big-total (10)
        // — even though small-io has the largest five-bucket total
        assert_eq!(
            session
                .models
                .iter()
                .map(|m| m.model.as_str())
                .collect::<Vec<_>>(),
            vec!["big-io", "mid", "small-io-big-total"]
        );
        assert_eq!(session.models[0].api_calls, Some(9));
        // the row identity wins where present; NULL falls back to the session
        let row_account =
            account_from_metadata("hermes", &serde_json::json!({ "account_id": "row-acct" }));
        let sess_account =
            account_from_metadata("hermes", &serde_json::json!({ "account_id": "sess-acct" }));
        assert_eq!(session.models[0].account, sess_account);
        assert_eq!(session.models[2].account, row_account);
        // display_name and model both empty -> the session id names it
        assert_eq!(session.name, "s");
        // session model falls to the first (sorted) part when its own is NULL
        assert_eq!(session.model, "big-io");
        // session tokens come from the session row, not the parts
        assert_eq!(session.tokens.reasoning, 700);
    }

    #[test]
    fn a_part_null_cost_poisons_the_session_total_and_empty_parts_estimate() {
        let dir = TempDir::new("session-cost");
        let db_path = dir.path("state.db");
        fixture_db(
            &db_path,
            &format!(
                "INSERT INTO sessions VALUES('poisoned','n',NULL,{s},{s},100,0,0,0,0,1,NULL);
                 INSERT INTO session_model_usage VALUES('poisoned','gpt-5','gmi',NULL,1,50,0,0,0,0,0.2,NULL,{s},NULL);
                 INSERT INTO session_model_usage VALUES('poisoned','mystery','gmi',NULL,1,50,0,0,0,0,NULL,NULL,{s},NULL);
                 INSERT INTO sessions VALUES('no-parts','n','gpt-5',{s},{s},1000000,0,0,0,0,1,NULL);
                 INSERT INTO sessions VALUES('no-parts-unknown','n','mystery',{s},{s},100,0,0,0,0,1,NULL);
                 INSERT INTO sessions VALUES('no-parts-null-model',NULL,NULL,{s},{s},100,0,0,0,0,1,NULL);",
                s = NOW / 1000
            ),
        );
        let result = load(&db_path);
        assert!(result.error.is_none());
        let by = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        // one null part -> the whole session total is null + unknown
        let poisoned = by("poisoned");
        assert_eq!(poisoned.models[0].cost_usd, Some(0.2));
        assert_eq!(poisoned.models[1].cost_usd, None);
        assert_eq!(poisoned.models[1].cost_source, CostSource::Unknown);
        assert_eq!(poisoned.cost_usd, None);
        assert_eq!(poisoned.cost_source, CostSource::Unknown);
        // no parts: estimate the session against its own model, no provider
        let no_parts = by("no-parts");
        assert!(no_parts.models.is_empty());
        assert!(
            (no_parts.cost_usd.unwrap() - 1_000_000.0 * 1.25 / 1e6).abs() < 1e-12,
            "no multiplier without a billing provider"
        );
        assert_eq!(no_parts.cost_source, CostSource::Estimated);
        // no parts and no list price -> null
        assert_eq!(by("no-parts-unknown").cost_usd, None);
        assert_eq!(by("no-parts-unknown").cost_source, CostSource::Unknown);
        assert_eq!(by("no-parts-null-model").cost_usd, None);
    }

    #[test]
    fn zero_token_sessions_are_filtered_and_timestamps_round_from_seconds() {
        let dir = TempDir::new("edges");
        let db_path = dir.path("state.db");
        // zero sums are filtered by the WHERE clause — which does NOT count
        // tokens_cache_write (the TS filter, kept verbatim)
        fixture_db(
            &db_path,
            "INSERT INTO sessions VALUES('all-zero',NULL,NULL,1,2,0,0,0,0,0,1,NULL);
             INSERT INTO sessions VALUES('only-cache-write',NULL,NULL,1,2,0,0,0,7,0,1,NULL);
             INSERT INTO sessions VALUES('half',NULL,NULL,1700000000.5,1700000060.75,5,0,0,0,0,1,NULL);
             INSERT INTO sessions VALUES('null-times',NULL,'m',NULL,NULL,5,0,0,0,0,1,NULL);",
        );
        let result = load(&db_path);
        // cache-write-only sessions are NOT returned (not in the WHERE sum)
        assert_eq!(result.sessions.len(), 2);
        let by = |id: &str| result.sessions.iter().find(|s| s.id == id).unwrap();
        // fractional seconds round to ms
        assert_eq!(by("half").started_at, 1_700_000_000_500);
        assert_eq!(by("half").last_active_at, 1_700_000_060_750);
        // NULL timestamps read as 0; name falls to the model
        assert_eq!(by("null-times").started_at, 0);
        assert_eq!(by("null-times").last_active_at, 0);
        assert_eq!(by("null-times").name, "m");
    }

    #[test]
    fn not_installed_and_foreign_databases_fail_visibly() {
        let dir = TempDir::new("errors");
        let missing = load(&dir.path("missing.db"));
        assert!(!missing.installed);
        assert!(missing.sessions.is_empty());
        assert!(missing.error.is_none());

        let foreign = dir.path("foreign.db");
        std::fs::write(&foreign, "this is not a database".repeat(20)).unwrap();
        let result = load(&foreign);
        assert!(result.installed);
        assert!(result.sessions.is_empty());
        assert!(result.error.is_some(), "the read failure must be visible");

        // sessions without session_model_usage is an error (both queries are
        // outside any inner catch in the TS)
        let no_usage = dir.path("no-usage.db");
        let db = Connection::open(&no_usage).unwrap();
        db.execute_batch(
            "CREATE TABLE sessions(id TEXT,display_name TEXT,model TEXT,started_at REAL,ended_at REAL,
             input_tokens INTEGER,output_tokens INTEGER,cache_read_tokens INTEGER,cache_write_tokens INTEGER,
             reasoning_tokens INTEGER,message_count INTEGER)",
        )
        .unwrap();
        drop(db);
        assert!(load(&no_usage).error.is_some());
    }
}
