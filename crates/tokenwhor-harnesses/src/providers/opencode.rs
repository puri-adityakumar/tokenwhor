//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/opencode.ts`.
//!
//! OpenCode — `~/.local/share/opencode/opencode.db`. The `session` table
//! carries the rolled-up per-session totals plus a self-reported `cost`
//! (null or negative means "not reported"); per-step usage lives in
//! `part.data` blobs of type `step-finish`, which feed the per-day slices.
//!
//! Two rules that matter:
//!
//! - **harness-reported cost wins over estimates**: `session.cost` (when
//!   non-null and non-negative) is the session's cost verbatim with the
//!   `reported` source; the list-price estimate only fills the gap.
//! - the token convention matches zcode: `input` already EXCLUDES
//!   `cache.read`, and reasoning is reported separately (a subset of output)
//!   — so the five buckets are disjoint as stored.

use std::path::Path;

use indexmap::IndexMap;
use rusqlite::Connection;
use serde_json::Value as Json;
use tokenwhor_core::types::{
    AccountRef, CostSource, DayBasis, DaySlice, HarnessId, HarnessResult, ModelBasis, ModelUsage,
    ProviderInfo, SessionUsage, TokenBreakdown, add_tokens, local_day_key, total_tokens,
};

use crate::attribution::{account_from_metadata, truthy};
use crate::pricing::estimate_cost_classified;
use crate::sqlite::open_readonly;
use crate::sqlite_identity::{identity_columns, identity_metadata};

struct SessionRow {
    id: String,
    title: Option<String>,
    directory: Option<String>,
    model: Option<String>,
    cost: Option<f64>,
    tokens: TokenBreakdown,
    time_created: Option<i64>,
    time_updated: Option<i64>,
    account: Option<AccountRef>,
}

/// TS `num` (opencode.ts:201): a finite number, everything else 0 — NOTE the
/// absence of a clamp: a negative finite value stays negative here, unlike
/// the droid/jsonl-agents `num`.
fn num(v: Option<&Json>) -> i64 {
    v.and_then(Json::as_f64)
        .filter(|f| f.is_finite())
        .map(|f| f as i64)
        .unwrap_or(0)
}

/// Parse one `part.data` step-finish blob (TS `parseStepTokens`,
/// opencode.ts:52): the `input` bucket already excludes `cache.read`, and
/// reasoning is separate — buckets are stored as recorded, never disjointized
/// here. No `type`, falsy `tokens`, or zero sum -> not a usage record.
fn parse_step_tokens(data: &str) -> Option<TokenBreakdown> {
    let j: Json = serde_json::from_str(data).ok()?;
    if j.get("type").and_then(Json::as_str) != Some("step-finish") {
        return None;
    }
    let tokens = j.get("tokens").filter(|t| truthy(t))?;
    let cache = tokens.get("cache").filter(|c| !c.is_null());
    let t = TokenBreakdown {
        input: num(tokens.get("input")),
        output: num(tokens.get("output")),
        reasoning: num(tokens.get("reasoning")),
        cache_read: num(cache.and_then(|c| c.get("read"))),
        cache_write: num(cache.and_then(|c| c.get("write"))),
    };
    (total_tokens(&t) > 0).then_some(t)
}

/// opencode's `session.model` is a JSON blob like
/// `{"id":"…","providerID":"…","variant":"…"}` (TS `parseModel`,
/// opencode.ts:71). Falsy raw -> 'unknown'; a `{`-prefixed string parses and
/// keeps the first non-null of id/modelID, falling back to the raw text when
/// unparsable. (A non-string id/modelID would flow raw through the TS `??`
/// chain; here only string ids are taken.)
fn parse_model(raw: Option<&str>) -> String {
    let Some(raw) = raw.filter(|r| !r.is_empty()) else {
        return "unknown".to_string();
    };
    if raw.starts_with('{') {
        match serde_json::from_str::<Json>(raw) {
            Ok(j) => ["id", "modelID"]
                .iter()
                .find_map(|k| {
                    j.get(k)
                        .filter(|v| !v.is_null())
                        .and_then(Json::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| raw.to_string()),
            Err(_) => raw.to_string(),
        }
    } else {
        raw.to_string()
    }
}

/// Extract `providerID` from the same blob (TS `ocProvider`, opencode.ts:85):
/// only a `{`-prefixed, parsable model blob can carry one.
fn oc_provider(raw: Option<&str>) -> Option<String> {
    let raw = raw.filter(|r| !r.is_empty())?;
    if !raw.starts_with('{') {
        return None;
    }
    serde_json::from_str::<Json>(raw)
        .ok()?
        .get("providerID")
        .filter(|v| !v.is_null())
        .and_then(Json::as_str)
        .map(str::to_string)
}

/// `r.title || directory-last-segment || id.slice(0, 12)` (opencode.ts:179).
fn name_of(title: Option<&str>, directory: Option<&str>, id: &str) -> String {
    if let Some(title) = title.filter(|t| !t.is_empty()) {
        return title.to_string();
    }
    if let Some(dir) = directory.and_then(|d| d.split('/').rfind(|seg| !seg.is_empty())) {
        return dir.to_string();
    }
    id.chars().take(12).collect()
}

fn query_sessions(db: &Connection) -> Result<Vec<SessionRow>, String> {
    let ident = identity_columns(db, "session")?;
    let sql = format!(
        "SELECT id, title, directory, model, cost, \
                tokens_input, tokens_output, tokens_reasoning, \
                tokens_cache_read, tokens_cache_write, \
                time_created, time_updated, {ident} \
         FROM session \
         WHERE COALESCE(tokens_input,0) + COALESCE(tokens_output,0) \
             + COALESCE(tokens_reasoning,0) + COALESCE(tokens_cache_read,0) \
             + COALESCE(tokens_cache_write,0) > 0"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(SessionRow {
                id: row.get(0)?,
                title: row.get(1)?,
                directory: row.get(2)?,
                model: row.get(3)?,
                cost: row.get(4)?,
                tokens: TokenBreakdown {
                    input: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    output: row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    reasoning: row.get::<_, Option<i64>>(7)?.unwrap_or(0),
                    cache_read: row.get::<_, Option<i64>>(8)?.unwrap_or(0),
                    cache_write: row.get::<_, Option<i64>>(9)?.unwrap_or(0),
                },
                time_created: row.get(10)?,
                time_updated: row.get(11)?,
                account: account_from_metadata(
                    "opencode",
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

/// Per-step usage rows (TS opencode.ts:126-136). The TS wraps this query in
/// its own catch — a database without the `part` table simply has no daily
/// data, so ANY failure here degrades to an empty list, never an error.
fn query_step_parts(db: &Connection) -> Result<Vec<(String, Option<i64>, String)>, String> {
    let mut stmt = db
        .prepare(
            "SELECT session_id, time_created, data FROM part \
             WHERE data LIKE '%step-finish%' AND data LIKE '%\"tokens\"%'",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

/// The TS `load()` body; a failed read becomes `result.error` (opencode.ts:192).
fn collect_into(db_path: &Path, result: &mut HarnessResult) -> Result<(), String> {
    let db = open_readonly(db_path).map_err(|e| e.to_string())?;
    let rows = query_sessions(&db)?;

    // per-step usage -> per-session, per-day slices. Without these the daily
    // chart would collapse every session onto its last-active day.
    let mut daily_by_session: IndexMap<String, IndexMap<String, TokenBreakdown>> = IndexMap::new();
    for (session_id, time_created, data) in query_step_parts(&db).unwrap_or_default() {
        // `if (!p.time_created) continue` — a zero/null timestamp carries no day
        let Some(ts) = time_created.filter(|t| *t != 0) else {
            continue;
        };
        let Some(t) = parse_step_tokens(&data) else {
            continue;
        };
        let day = local_day_key(ts);
        let by_day = daily_by_session.entry(session_id).or_default();
        let merged = by_day
            .get(&day)
            .map(|prev| add_tokens(prev, &t))
            .unwrap_or(t);
        by_day.insert(day, merged);
    }

    for r in &rows {
        let model = parse_model(r.model.as_deref());
        let provider = oc_provider(r.model.as_deref());
        // harness-reported cost wins over estimates: non-null and >= 0 is the
        // cost verbatim with the `reported` source; negative means not
        // reported (the estimate fills the gap)
        let reported = r.cost.filter(|c| *c >= 0.0);
        let classified = estimate_cost_classified(
            provider.as_deref(),
            &model,
            &TokenBreakdown {
                output: (r.tokens.output - r.tokens.reasoning).max(0),
                ..r.tokens
            },
        );
        let cost_usd = reported.or(classified.cost_usd);
        let cost_source = if reported.is_some() {
            CostSource::Reported
        } else {
            classified.cost_source
        };

        let mut daily: Option<Vec<DaySlice>> = None;
        if let Some(by_day) = daily_by_session.get(&r.id)
            && !by_day.is_empty()
        {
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
            id: r.id.clone(),
            harness: HarnessId::new("opencode"),
            account: r.account.clone(),
            model_basis: Some(ModelBasis::Snapshot),
            name: name_of(r.title.as_deref(), r.directory.as_deref(), &r.id),
            project: r.directory.clone().unwrap_or_default(),
            model: model.clone(),
            started_at: r.time_created.unwrap_or(0),
            last_active_at: r.time_updated.or(r.time_created).unwrap_or(0),
            tokens: r.tokens,
            cost_usd,
            cost_source,
            models: vec![ModelUsage {
                model,
                provider,
                account: r.account.clone(),
                tokens: r.tokens,
                cost_usd,
                cost_source,
                api_calls: None,
            }],
            daily,
            day_basis: Some(day_basis),
            reported: None,
        });
    }
    Ok(())
}

/// Scan the OpenCode database at `db_path` (TS `opencodeProvider.load()`,
/// opencode.ts:98).
pub fn load(db_path: &Path) -> HarnessResult {
    let mut result = HarnessResult {
        id: HarnessId::new("opencode"),
        name: "OpenCode".to_string(),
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
/// `opencodeProvider`); a read error becomes `result.error`, never a throw.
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
                "tokenwhor-opencode-test-{tag}-{}",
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

    /// The exact backend-fixture schema (TS backend.test.ts:829): rolled-up
    /// session row with the model blob and a row account; no `part` table.
    const FIXTURE_SCHEMA: &str = "CREATE TABLE session(id TEXT,title TEXT,directory TEXT,model TEXT,cost REAL,
        tokens_input INTEGER,tokens_output INTEGER,tokens_reasoning INTEGER,tokens_cache_read INTEGER,tokens_cache_write INTEGER,
        time_created INTEGER,time_updated INTEGER,account_id TEXT);";

    fn fixture_db(path: &std::path::Path, schema: &str, inserts: &str) {
        let db = Connection::open(path).unwrap();
        db.execute_batch(&format!("{schema}{inserts}")).unwrap();
    }

    const NOW: i64 = 1_700_000_000_000;

    #[test]
    fn the_backend_fixture_session_scans_to_one_ok_session_of_100_tokens() {
        // Ported from the TS loadAll integration fixture (backend.test.ts:829).
        let dir = TempDir::new("fixture");
        let db_path = dir.path("opencode.db");
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "INSERT INTO session VALUES('s','fixture','', '{{\"id\":\"gpt-5\",\"providerID\":\"gmi\"}}',0,100,0,0,0,0,{NOW},{NOW},'a');"
            ),
        );
        let raw = load(&db_path);
        assert!(raw.installed);
        assert!(raw.error.is_none(), "{:?}", raw.error);
        assert_eq!(raw.id.as_str(), "opencode");
        assert_eq!(raw.name, "OpenCode");

        let info = ProviderInfo::new("opencode", "OpenCode", &db_path.to_string_lossy());
        let result = normalize_result(raw, &info);
        assert_eq!(result.coverage.as_ref().unwrap().status, CoverageStatus::Ok);
        assert_eq!(result.sessions.len(), 1);
        let session = &result.sessions[0];
        assert_eq!(session.tokens.input, 100);
        assert_eq!(result.coverage.as_ref().unwrap().account_tokens, 100);
        assert_eq!(result.coverage.as_ref().unwrap().provider_tokens, 100);
        // the model blob resolves both halves
        assert_eq!(session.model, "gpt-5");
        assert_eq!(session.models[0].provider.as_deref(), Some("gmi"));
        // harness-reported cost wins: cost 0 is REPORTED, not the gmi estimate
        assert_eq!(session.cost_usd, Some(0.0));
        assert_eq!(session.cost_source, CostSource::Reported);
        assert_eq!(session.models[0].cost_usd, Some(0.0));
        assert_eq!(session.models[0].cost_source, CostSource::Reported);
        // snapshot model basis; no part table -> no daily, session day basis
        assert_eq!(session.model_basis, Some(ModelBasis::Snapshot));
        assert!(session.daily.is_none());
        assert_eq!(session.day_basis, Some(DayBasis::Session));
        assert_eq!(session.name, "fixture");
        assert_eq!(session.project, "");
        assert_eq!(session.started_at, NOW);
        assert_eq!(session.last_active_at, NOW);
        // the row account from identityColumns
        assert_eq!(
            session.account,
            account_from_metadata("opencode", &serde_json::json!({ "account_id": "a" }))
        );
    }

    #[test]
    fn reported_cost_wins_and_only_fills_from_the_estimate_when_unreported() {
        let dir = TempDir::new("cost");
        let db_path = dir.path("opencode.db");
        // gpt-5 at gmi: 1M input lists at 1.25 * 0.3 = 0.375 estimated
        let row = |id: &str, cost: &str| {
            format!(
                "INSERT INTO session VALUES('{id}',NULL,NULL,'{{\"id\":\"gpt-5\",\"providerID\":\"gmi\"}}',{cost},1000000,0,0,0,0,{NOW},{NOW},NULL);"
            )
        };
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "{}{}{}{}",
                row("positive", "0.5"),
                row("zero", "0"),
                row("negative", "-1"),    // negative = not reported
                row("null-cost", "NULL"), // absent = not reported
            ),
        );
        let result = load(&db_path);
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 4);
        let by = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        // a positive report is kept verbatim even though an estimate exists
        assert_eq!(by("positive").cost_usd, Some(0.5));
        assert_eq!(by("positive").cost_source, CostSource::Reported);
        // zero is a valid report — it must not fall through to the estimate
        assert_eq!(by("zero").cost_usd, Some(0.0));
        assert_eq!(by("zero").cost_source, CostSource::Reported);
        // negative and null both mean unreported: the classified estimate fills
        assert!((by("negative").cost_usd.unwrap() - 0.375).abs() < 1e-12);
        assert_eq!(by("negative").cost_source, CostSource::Estimated);
        assert!((by("null-cost").cost_usd.unwrap() - 0.375).abs() < 1e-12);
        assert_eq!(by("null-cost").cost_source, CostSource::Estimated);
        // the single model part carries the session's cost, not its own
        for id in ["positive", "zero", "negative", "null-cost"] {
            assert_eq!(by(id).models[0].cost_usd, by(id).cost_usd);
            assert_eq!(by(id).models[0].cost_source, by(id).cost_source);
        }
    }

    #[test]
    fn step_finish_parts_become_day_slices_and_bad_parts_are_dropped() {
        let dir = TempDir::new("steps");
        let db_path = dir.path("opencode.db");
        let day1 = NOW;
        let day3 = NOW + 2 * 86_400_000;
        let step = |ts: i64, input: i64, cache_read: i64| {
            format!(
                "('p{ts}{input}{cache_read}','m','s',{ts},{ts}, \
                 '{{\"type\":\"step-finish\",\"tokens\":{{\"total\":{input},\"input\":{input},\"output\":1,\"reasoning\":0,\"cache\":{{\"write\":0,\"read\":{cache_read}}}}},\"cost\":0}}')"
            )
        };
        let a = step(day1, 10, 2);
        let b = step(day3, 4, 0);
        // zero-sum step: dropped
        let c = format!(
            "('z1','m','s',{day1},{day1}, '{{\"type\":\"step-finish\",\"tokens\":{{\"input\":0}}}}')"
        );
        // wrong type / no tokens: dropped
        let d = format!(
            "('z2','m','s',{day1},{day1}, '{{\"type\":\"text\",\"tokens\":{{\"input\":50}}}}')"
        );
        let e = format!("('z3','m','s',{day1},{day1}, '{{\"type\":\"step-finish\"}}')");
        // non-JSON data and a zero timestamp: dropped
        let f = format!(
            "('z4','m','s',{day1},{day1}, 'not json'),\
             ('z5','m','s',0,0, '{{\"type\":\"step-finish\",\"tokens\":{{\"input\":99}}}}')"
        );
        fixture_db(
            &db_path,
            &format!(
                "{FIXTURE_SCHEMA} CREATE TABLE part(id TEXT, message_id TEXT, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);"
            ),
            &format!(
                "INSERT INTO session VALUES('s',NULL,'/work/proj','{{\"id\":\"m\"}}',NULL,10,1,0,2,3,{NOW},{NOW},NULL);
                 INSERT INTO part VALUES {a};
                 INSERT INTO part VALUES {b};
                 INSERT INTO part VALUES {c};
                 INSERT INTO part VALUES {d};
                 INSERT INTO part VALUES {e};
                 INSERT INTO part VALUES {f};"
            ),
        );
        let result = load(&db_path);
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(result.sessions.len(), 1);
        let session = &result.sessions[0];
        // the session row stays the token truth; parts only feed the days
        assert_eq!(session.tokens.input, 10);
        assert_eq!(session.tokens.cache_read, 2);
        assert_eq!(session.tokens.cache_write, 3);
        let daily = session.daily.as_ref().unwrap();
        assert_eq!(daily.len(), 2, "two days, ascending");
        assert_eq!(daily[0].day, local_day_key(day1));
        assert_eq!(daily[0].tokens.input, 10);
        assert_eq!(daily[0].tokens.cache_read, 2);
        assert_eq!(daily[1].day, local_day_key(day3));
        assert_eq!(daily[1].tokens.input, 4);
        assert_eq!(session.day_basis, Some(DayBasis::Request));
        assert_eq!(session.model, "m");
        assert_eq!(session.models[0].provider, None, "no providerID in blob");
        // title empty -> directory last segment
        assert_eq!(session.name, "proj");
        assert_eq!(session.project, "/work/proj");
    }

    #[test]
    fn model_blobs_resolve_ids_and_providers_through_the_fallback_chain() {
        let cases = [
            ("null-model", "NULL", "unknown", None),
            ("empty-model", "''", "unknown", None),
            ("plain", "'gpt-5'", "gpt-5", None),
            (
                "by-id",
                "'{\"id\":\"x\",\"providerID\":\"gmi\"}'",
                "x",
                Some("gmi"),
            ),
            ("by-model-id", "'{\"modelID\":\"y\"}'", "y", None),
            (
                "null-id-then-model-id",
                "'{\"id\":null,\"modelID\":\"y\",\"providerID\":\"opencode\"}'",
                "y",
                Some("opencode"),
            ),
            ("unparsable-blob", "'{oops'", "{oops", None),
            ("blob-without-provider", "'{\"id\":\"z\"}'", "z", None),
        ];
        let dir = TempDir::new("models");
        let db_path = dir.path("opencode.db");
        let mut inserts = String::new();
        for (id, model, _, _) in &cases {
            inserts.push_str(&format!(
                "INSERT INTO session VALUES('{id}',NULL,NULL,{model},NULL,1,0,0,0,0,{NOW},{NOW},NULL);"
            ));
        }
        fixture_db(&db_path, FIXTURE_SCHEMA, &inserts);
        let result = load(&db_path);
        assert_eq!(result.sessions.len(), cases.len());
        for (id, _, model, provider) in cases {
            let session = result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"));
            assert_eq!(session.model, model, "{id}");
            assert_eq!(session.models[0].provider.as_deref(), provider, "{id}");
        }
    }

    #[test]
    fn zero_token_sessions_are_filtered_and_names_fall_back() {
        let dir = TempDir::new("filter");
        let db_path = dir.path("opencode.db");
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "INSERT INTO session VALUES('zero',NULL,NULL,NULL,NULL,0,0,0,0,0,{NOW},{NOW},NULL);
                 INSERT INTO session VALUES('nulls',NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,{NOW},{NOW},NULL);
                 INSERT INTO session VALUES('dir-only','','/a/b/nested/',NULL,NULL,5,0,0,0,0,{NOW},NULL,'acc');
                 INSERT INTO session VALUES('bare','','',NULL,NULL,5,0,0,0,0,NULL,{NOW},NULL);
                 INSERT INTO session VALUES('long-session-id-abcdefgh',NULL,NULL,NULL,NULL,5,0,0,0,0,{NOW},{NOW},NULL);"
            ),
        );
        let result = load(&db_path);
        assert!(result.error.is_none());
        assert_eq!(
            result.sessions.len(),
            3,
            "zero and all-null rows are filtered"
        );
        let by = |id: &str| result.sessions.iter().find(|s| s.id == id).unwrap();
        assert_eq!(by("dir-only").name, "nested");
        assert_eq!(by("dir-only").started_at, NOW);
        assert_eq!(
            by("dir-only").last_active_at,
            NOW,
            "time_updated null -> created"
        );
        assert!(by("dir-only").account.is_some());
        assert_eq!(by("bare").name, "bare");
        assert_eq!(by("bare").started_at, 0, "time_created null -> 0");
        assert_eq!(by("bare").last_active_at, NOW);
        assert_eq!(by("long-session-id-abcdefgh").name, "long-session");
    }

    #[test]
    fn an_older_schema_without_identity_columns_still_reads() {
        let dir = TempDir::new("old-schema");
        let db_path = dir.path("opencode.db");
        fixture_db(
            &db_path,
            "CREATE TABLE session(id TEXT,title TEXT,directory TEXT,model TEXT,cost REAL,
             tokens_input INTEGER,tokens_output INTEGER,tokens_reasoning INTEGER,
             tokens_cache_read INTEGER,tokens_cache_write INTEGER,time_created INTEGER,time_updated INTEGER);",
            &format!(
                "INSERT INTO session VALUES('s','t','',NULL,NULL,1,0,0,0,0,{NOW},{NOW});"
            ),
        );
        let result = load(&db_path);
        assert!(result.error.is_none());
        let session = &result.sessions[0];
        assert!(session.account.is_none());
        assert!(session.models[0].account.is_none());
        assert_eq!(session.model, "unknown");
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

        // a session table that cannot be read is an error; a missing part
        // table is not (the daily path degrades silently)
        let no_tables = dir.path("no-tables.db");
        fixture_db(&no_tables, "CREATE TABLE unrelated(x INTEGER);", "");
        assert!(load(&no_tables).error.is_some());
    }

    /// Read-only validation against the live 1.1 GB ~/.local/share/opencode
    /// database on this machine: per-session tokens and costs must match
    /// direct SQL (snapshot-bounded for the live-writer case), daily slices
    /// never exceed their session, and the scan stays well inside the 15s
    /// per-harness deadline.
    #[test]
    #[ignore = "validates against the live ~/.local/share/opencode database"]
    fn live_sessions_match_direct_sql_within_snapshot_bounds() {
        let db_path = {
            let mut p = super::super::registry::home();
            p.extend([".local", "share", "opencode", "opencode.db"]);
            p
        };
        if !db_path.exists() {
            eprintln!(
                "no live opencode database at {} — skipping",
                db_path.display()
            );
            return;
        }
        let sql_rows =
            |db: &Connection| -> std::collections::HashMap<String, (TokenBreakdown, Option<f64>)> {
                let mut stmt = db
                    .prepare(
                        "SELECT id, tokens_input, tokens_output, tokens_reasoning, \
                            tokens_cache_read, tokens_cache_write, cost \
                     FROM session WHERE COALESCE(tokens_input,0) + COALESCE(tokens_output,0) \
                         + COALESCE(tokens_reasoning,0) + COALESCE(tokens_cache_read,0) \
                         + COALESCE(tokens_cache_write,0) > 0",
                    )
                    .unwrap();
                let rows = stmt
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            TokenBreakdown {
                                input: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                                output: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
                                reasoning: row.get::<_, Option<i64>>(3)?.unwrap_or(0),
                                cache_read: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                                cache_write: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                            },
                            row.get::<_, Option<f64>>(6)?,
                        ))
                    })
                    .unwrap();
                rows.map(|r| {
                    let (id, tokens, cost) = r.unwrap();
                    (id, (tokens, cost))
                })
                .collect()
            };
        let before = {
            let db = open_readonly(&db_path).unwrap();
            sql_rows(&db)
        };
        let started = std::time::Instant::now();
        let result = load(&db_path);
        let elapsed = started.elapsed();
        let after = {
            let db = open_readonly(&db_path).unwrap();
            sql_rows(&db)
        };

        assert!(result.installed);
        assert!(result.error.is_none(), "error: {:?}", result.error);
        assert!(
            !result.sessions.is_empty(),
            "this machine has live sessions"
        );

        let ge = |a: &TokenBreakdown, b: &TokenBreakdown| {
            a.input >= b.input
                && a.output >= b.output
                && a.reasoning >= b.reasoning
                && a.cache_read >= b.cache_read
                && a.cache_write >= b.cache_write
        };
        for session in &result.sessions {
            let Some((lower_tokens, lower_cost)) = before.get(&session.id) else {
                panic!(
                    "session {} not present in the pre-scan snapshot",
                    session.id
                );
            };
            let Some((upper_tokens, _)) = after.get(&session.id) else {
                panic!("session {} vanished from the live db", session.id);
            };
            assert!(
                ge(&session.tokens, lower_tokens),
                "session {} tokens {:?} below the pre-scan snapshot {:?}",
                session.id,
                session.tokens,
                lower_tokens
            );
            assert!(
                ge(upper_tokens, &session.tokens),
                "session {} tokens {:?} above the post-scan snapshot {:?}",
                session.id,
                session.tokens,
                upper_tokens
            );
            // reported cost wins: a non-negative SQL cost is the answer
            if let Some(reported) = lower_cost.filter(|c| *c >= 0.0) {
                assert_eq!(
                    session.cost_usd,
                    Some(reported),
                    "session {} must carry its harness-reported cost",
                    session.id
                );
                assert_eq!(session.cost_source, CostSource::Reported);
            }
            assert_eq!(
                session.models[0].cost_usd, session.cost_usd,
                "the single part carries the session cost"
            );
            if let Some(daily) = &session.daily {
                let sum: i64 = daily.iter().map(|d| total_tokens(&d.tokens)).sum();
                assert!(
                    sum <= total_tokens(&session.tokens),
                    "session {} daily {} exceeds its total {}",
                    session.id,
                    sum,
                    total_tokens(&session.tokens)
                );
                let mut sorted = daily.clone();
                sorted.sort_by(|a, b| a.day.cmp(&b.day));
                assert_eq!(*daily, sorted, "daily slices are day-sorted");
            }
            assert_eq!(
                session.tokens, session.models[0].tokens,
                "the single part carries the session tokens"
            );
        }
        let grand: i64 = result
            .sessions
            .iter()
            .map(|s| total_tokens(&s.tokens))
            .sum();
        let before_total: i64 = before.values().map(|(t, _)| total_tokens(t)).sum();
        let after_total: i64 = after.values().map(|(t, _)| total_tokens(t)).sum();
        assert!(grand >= before_total && grand <= after_total);
        eprintln!(
            "live opencode: {} sessions, {} tokens (sql snapshot [{}, {}]), scanned in {:?}",
            result.sessions.len(),
            grand,
            before_total,
            after_total,
            elapsed
        );
        assert!(
            elapsed.as_millis() < 15_000,
            "the collector must fit the 15s scan deadline"
        );
    }
}
