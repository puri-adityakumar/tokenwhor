//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/zed.ts`.
//!
//! Zed — `~/Library/Application Support/Zed/threads/threads.db`. The SQLite
//! file itself is plain (opened via [`crate::sqlite::open_readonly`]); each
//! thread's `data` BLOB holds the JSON thread payload, zstd-compressed when
//! `data_type = 'zstd'` (TS zed.ts:111-115 decompresses per row with `fzstd`,
//! never the whole file). Usage is a snapshot of the thread's cumulative
//! counters — including local and BYOK models; billing is a separate axis —
//! so the session is `modelBasis: 'snapshot'` with no daily split.

use std::path::Path;

use chrono::TimeZone;
use rusqlite::Connection;
use rusqlite::types::Value as SqlValue;
use serde_json::Value as Json;
use tokenwhor_core::types::{
    AccountRef, CostSource, HarnessId, HarnessResult, ModelBasis, ModelUsage, ProviderInfo,
    SessionUsage, TokenBreakdown,
};

use crate::attribution::{account_from_metadata, js_to_string, truthy};
use crate::pricing::estimate_cost;
use crate::sqlite::open_readonly;
use crate::sqlite_identity::{identity_columns, identity_metadata};

struct ThreadRow {
    id: String,
    summary: Option<String>,
    data_type: Option<String>,
    data: SqlValue,
    created_at: Option<String>,
    updated_at: Option<String>,
    folder_paths: Option<String>,
    folder_paths_order: Option<String>,
    account: Option<AccountRef>,
}

/// The TS accumulates token numbers as JS floats and lets `normalizeResult`'s
/// `Math.max(0, Math.round(n))` integer-ize them later (normalize.ts:22); this
/// port rounds at the collector boundary, which yields the same integers for
/// the whole-number counters Zed actually writes.
#[derive(Default)]
struct FloatTokens {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    reasoning: f64,
}

impl FloatTokens {
    fn total(&self) -> f64 {
        self.input + self.output + self.cache_read + self.cache_write + self.reasoning
    }

    /// `Math.max(0, Math.round(n))` per bucket.
    fn breakdown(&self) -> TokenBreakdown {
        fn js_round_clamp(v: f64) -> i64 {
            // Math.round: half toward +infinity (`(v + 0.5).floor()` for the
            // finite values `num` guarantees), then clamped at 0.
            ((v + 0.5).floor() as i64).max(0)
        }
        TokenBreakdown {
            input: js_round_clamp(self.input),
            output: js_round_clamp(self.output),
            cache_read: js_round_clamp(self.cache_read),
            cache_write: js_round_clamp(self.cache_write),
            reasoning: js_round_clamp(self.reasoning),
        }
    }
}

/// TS `num` (zed.ts:40): a finite number, anything else 0.
fn num(v: Option<&Json>) -> f64 {
    v.and_then(Json::as_f64)
        .filter(|f| f.is_finite())
        .unwrap_or(0.0)
}

/// TS `addUsage` (zed.ts:49): accumulate one usage record; `false` when the
/// value is falsy (`if (!u) return false`).
fn add_usage(t: &mut FloatTokens, u: Option<&Json>) -> bool {
    let Some(u) = u.filter(|u| truthy(u)) else {
        return false;
    };
    t.input += num(u.get("input_tokens"));
    t.output += num(u.get("output_tokens"));
    t.cache_read += num(u.get("cache_read_input_tokens"));
    t.cache_write += num(u.get("cache_creation_input_tokens"));
    t.reasoning += num(u.get("reasoning_tokens"));
    true
}

/// TS `extractTokens` (zed.ts:59): sum the `request_token_usage` map keyed by
/// request id (not an array — though a JSON array iterates by index keys in
/// JS, so both shapes walk their values), falling back to the cumulative
/// counters only when no request record was seen. Zero total -> no tokens.
fn extract_tokens(payload: &Json) -> Option<FloatTokens> {
    let mut t = FloatTokens::default();
    let mut saw = false;
    if let Some(reqs) = payload.get("request_token_usage").filter(|v| {
        // `reqs && typeof reqs === 'object'` — arrays are objects in JS
        matches!(v, Json::Object(_) | Json::Array(_))
    }) {
        let entries: Box<dyn Iterator<Item = &Json>> = match reqs {
            Json::Object(map) => Box::new(map.values()),
            // Object.keys(array) are the index strings; only values matter
            Json::Array(items) => Box::new(items.iter()),
            _ => unreachable!("filtered above"),
        };
        for entry in entries {
            // `reqs[key]?.token_usage ?? reqs[key]` — null token_usage falls
            // back to the entry itself
            let u = entry
                .get("token_usage")
                .filter(|v| !v.is_null())
                .unwrap_or(entry);
            if add_usage(&mut t, Some(u)) {
                saw = true;
            }
        }
    }
    if !saw && let Some(cumulative) = payload.get("cumulative_token_usage") {
        saw = add_usage(&mut t, Some(cumulative));
    }
    (saw && t.total() > 0.0).then_some(t)
}

/// TS `pickWorkspace` (zed.ts:76): `folder_paths` is newline-separated; the
/// first entry of `folder_paths_order` (comma-separated ints) that is a valid
/// index picks the workspace, otherwise the first path.
fn pick_workspace(folder_paths: Option<&str>, folder_paths_order: Option<&str>) -> String {
    let Some(paths) = folder_paths.map(|fp| {
        fp.split('\n')
            .filter(|p| !p.is_empty())
            .collect::<Vec<&str>>()
    }) else {
        return String::new();
    };
    if paths.is_empty() {
        return String::new();
    }
    let idx: Option<usize> = folder_paths_order.and_then(|order| {
        order
            .split(',')
            .filter_map(js_parse_int)
            .find(|&i| i >= 0 && (i as usize) < paths.len())
            .map(|i| i as usize)
    });
    paths[idx.unwrap_or(0)].to_string()
}

/// `Number.parseInt(s, 10)`: optional sign + leading digits after JS
/// whitespace, `None` for NaN. `"3abc"` is 3, `""`/`"x"` are NaN.
fn js_parse_int(s: &str) -> Option<i64> {
    let t = s.trim_start_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}']);
    let mut chars = t.chars().peekable();
    let mut out = String::new();
    if let Some(&'-') = chars.peek() {
        out.push('-');
        chars.next();
    }
    for c in chars {
        if c.is_ascii_digit() {
            out.push(c);
        } else {
            break;
        }
    }
    let digits = out.strip_prefix('-').unwrap_or(&out);
    if digits.is_empty() {
        return None;
    }
    out.parse::<i64>().ok()
}

/// The `n > 1e12 ? n : n * 1000` seconds-vs-milliseconds heuristic
/// (zed.ts:46).
fn numeric_ms(n: f64) -> f64 {
    if n > 1e12 { n } else { n * 1000.0 }
}

/// `Date.parse` for the formats Zed emits plus the common JS fallbacks:
/// RFC 3339 (with `Z` or offset), zone-less `YYYY-MM-DDTHH:MM:SS[.f]` read as
/// LOCAL time (JS semantics), and date-only read as UTC midnight. Exotic
/// formats some JS engines accept (RFC 2822, slashes) are not covered.
fn parse_date_like_ms(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp_millis() as f64);
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f") {
        return chrono::Local
            .from_local_datetime(&naive)
            .single()
            .map(|dt| dt.timestamp_millis() as f64);
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return date
            .and_hms_opt(0, 0, 0)
            .map(|midnight| chrono::Utc.from_utc_datetime(&midnight).timestamp_millis() as f64);
    }
    None
}

/// TS `toMs` (zed.ts:41) over a payload value: a string goes through
/// `Date.parse` and then the numeric heuristic; a JSON number coerces
/// straight to the numeric branch (`Date.parse(String(n))` is NaN for plain
/// digits, leaving `Number(s)` — the same number).
fn to_ms_value(v: Option<&Json>) -> f64 {
    match v {
        Some(Json::String(s)) => to_ms_str(Some(s)).unwrap_or(0.0),
        Some(Json::Number(n)) => n
            .as_f64()
            .filter(|f| f.is_finite())
            .map(numeric_ms)
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Row-column half: the declared-TEXT timestamps come back as strings.
fn to_ms_str(s: Option<&str>) -> Option<f64> {
    let s = s?;
    if s.is_empty() {
        // `if (!s) return 0` — an empty string never reaches Number('')
        return Some(0.0);
    }
    if let Some(ms) = parse_date_like_ms(s) {
        return Some(ms);
    }
    // `Number(s)`: whitespace-trimmed decimal parse; infinite/NaN -> 0
    s.trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .map(numeric_ms)
}

/// Decompress-and-parse one thread payload (TS zed.ts:108-119). `None` is the
/// TS `catch { continue }`: unreadable data, a broken zstd frame, invalid
/// UTF-8 that breaks JSON, or malformed JSON all drop the row.
fn parse_payload(data: &SqlValue, data_type: Option<&str>) -> Option<Json> {
    let bytes: &[u8] = match data {
        SqlValue::Blob(bytes) => bytes,
        // NULL/TEXT data decodes to nothing useful in TS either
        // (new Uint8Array(null) is empty; JSON.parse fails) — skip the row
        _ => return None,
    };
    let decoded: Vec<u8> = if data_type == Some("zstd") {
        zstd::decode_all(bytes).ok()?
    } else {
        bytes.to_vec()
    };
    // TextDecoder default is UTF-8 with replacement, like from_utf8_lossy
    serde_json::from_str(&String::from_utf8_lossy(&decoded)).ok()
}

fn query_threads(db: &Connection) -> Result<Vec<ThreadRow>, String> {
    let ident = identity_columns(db, "threads")?;
    let sql = format!(
        "SELECT id, summary, data_type, data, created_at, updated_at, \
                folder_paths, folder_paths_order, {ident} \
         FROM threads"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(ThreadRow {
                id: row.get(0)?,
                summary: row.get(1)?,
                data_type: row.get(2)?,
                data: row.get(3)?,
                created_at: row.get(4)?,
                updated_at: row.get(5)?,
                folder_paths: row.get(6)?,
                folder_paths_order: row.get(7)?,
                account: account_from_metadata(
                    "zed",
                    &identity_metadata(row.get(8)?, row.get(9)?, row.get(10)?),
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

/// The TS `load()` body; a failed read becomes `result.error` (zed.ts:152).
fn collect_into(db_path: &Path, result: &mut HarnessResult) -> Result<(), String> {
    let db = open_readonly(db_path).map_err(|e| e.to_string())?;
    let rows = query_threads(&db)?;

    for row in &rows {
        let Some(payload) = parse_payload(&row.data, row.data_type.as_deref()) else {
            continue;
        };

        // Usage is usage, including local and BYOK models. Billing is a
        // separate axis.
        let provider = payload
            .get("model")
            .and_then(|m| m.get("provider"))
            .filter(|v| !v.is_null())
            .and_then(js_to_string)
            .unwrap_or_default()
            .to_lowercase();
        let Some(float_tokens) = extract_tokens(&payload) else {
            continue;
        };
        let tokens = float_tokens.breakdown();

        // `payload?.model?.model ?? name ?? id ?? 'unknown'` — `??` keeps an
        // empty string, so only null/undefined skip to the next key. A
        // non-string value JS would coerce (`String(5)`) falls through here.
        let model = ["model", "name", "id"]
            .iter()
            .find_map(|key| {
                payload
                    .get("model")
                    .and_then(|m| m.get(key))
                    .filter(|v| !v.is_null())
                    .and_then(js_to_string)
            })
            .unwrap_or_else(|| "unknown".to_string());
        // The TS prices the RAW summed buckets (no reasoning split-off here,
        // unlike zcode) and never applies a provider multiplier.
        let cost = estimate_cost(&model, &tokens);
        let cost_source = if cost.is_none() {
            CostSource::Unknown
        } else {
            CostSource::Estimated
        };
        let account = account_from_metadata("zed", &payload).or_else(|| row.account.clone());

        let started_at = {
            let from_payload = to_ms_value(payload.get("created_at"));
            let a = if from_payload != 0.0 {
                from_payload
            } else {
                to_ms_str(row.created_at.as_deref()).unwrap_or(0.0)
            };
            if a != 0.0 {
                a
            } else {
                to_ms_str(row.updated_at.as_deref()).unwrap_or(0.0)
            }
        };
        let last_active_at = {
            let from_payload = to_ms_value(payload.get("updated_at"));
            let a = if from_payload != 0.0 {
                from_payload
            } else {
                to_ms_str(row.updated_at.as_deref()).unwrap_or(0.0)
            };
            if a != 0.0 { a } else { started_at }
        };

        let name = row
            .summary
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                payload
                    .get("title")
                    .and_then(js_to_string)
                    .filter(|t| !t.is_empty())
            })
            .unwrap_or_else(|| "untitled thread".to_string());

        result.sessions.push(SessionUsage {
            id: row.id.clone(),
            harness: HarnessId::new("zed"),
            account: account.clone(),
            model_basis: Some(ModelBasis::Snapshot),
            name,
            project: pick_workspace(
                row.folder_paths.as_deref(),
                row.folder_paths_order.as_deref(),
            ),
            model: model.clone(),
            started_at: started_at.round() as i64,
            last_active_at: last_active_at.round() as i64,
            tokens,
            cost_usd: cost,
            cost_source,
            models: vec![ModelUsage {
                model,
                provider: if provider.is_empty() {
                    None
                } else {
                    Some(provider)
                },
                account: account.clone(),
                tokens,
                cost_usd: cost,
                cost_source,
                api_calls: None,
            }],
            daily: None,
            day_basis: None,
            reported: None,
        });
    }
    Ok(())
}

/// Scan the Zed threads database at `db_path` (TS `zedProvider.load()`,
/// zed.ts:89).
pub fn load(db_path: &Path) -> HarnessResult {
    let mut result = HarnessResult {
        id: HarnessId::new("zed"),
        name: "Zed".to_string(),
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
/// `zedProvider`). Like the TS, it never fails the harness: a read error
/// becomes `result.error`.
pub fn collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    Ok(load(Path::new(&info.data_path)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use tokenwhor_core::normalize::normalize_result;
    use tokenwhor_core::types::CoverageStatus;

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tokenwhor-zed-test-{tag}-{}", std::process::id()));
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

    /// The exact backend-fixture schema (TS backend.test.ts:866): identity
    /// column on the row, payload in a plain BLOB.
    const FIXTURE_SCHEMA: &str = "CREATE TABLE threads(id TEXT,summary TEXT,data_type TEXT,data BLOB,created_at TEXT,updated_at TEXT,folder_paths TEXT,folder_paths_order TEXT,account_id TEXT);";

    fn fixture_db(path: &std::path::Path, schema: &str, inserts: &str) {
        let db = Connection::open(path).unwrap();
        db.execute_batch(&format!("{schema}{inserts}")).unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    fn thread_insert(
        id: &str,
        data_type: &str,
        payload: &str,
        created_at: &str,
        updated_at: &str,
        folder_paths: &str,
        order: &str,
        account_id: Option<&str>,
    ) -> String {
        let escaped = payload.replace('\'', "''");
        format!(
            "INSERT INTO threads VALUES('{id}',NULL,'{data_type}',CAST('{escaped}' AS BLOB),'{created_at}','{updated_at}','{folder_paths}','{order}',{});",
            account_id
                .map(|a| format!("'{a}'"))
                .unwrap_or_else(|| "NULL".to_string())
        )
    }

    const TS: &str = "2023-11-14T22:13:20.000Z";
    const NOW: i64 = 1_700_000_000_000;

    #[test]
    fn the_backend_fixture_thread_scans_to_one_ok_session_of_100_tokens() {
        // Ported from the TS loadAll integration fixture (backend.test.ts:866):
        // same schema, same cumulative-usage payload with a row account,
        // asserted the way the TS loop asserts every harness.
        let dir = TempDir::new("fixture");
        let db_path = dir.path("threads.db");
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "INSERT INTO threads VALUES('s','fixture','json',CAST('{{\"model\":{{\"provider\":\"gmi\",\"model\":\"gpt-5\"}},\"cumulative_token_usage\":{{\"input_tokens\":100}}}}' AS BLOB),'{TS}','{TS}','','','a');"
            ),
        );
        let raw = load(&db_path);
        assert!(raw.installed);
        assert!(raw.error.is_none());
        assert_eq!(raw.id.as_str(), "zed");
        assert_eq!(raw.name, "Zed");

        let info = ProviderInfo::new("zed", "Zed", &db_path.to_string_lossy());
        let result = normalize_result(raw, &info);
        assert_eq!(result.coverage.as_ref().unwrap().status, CoverageStatus::Ok);
        assert_eq!(result.sessions.len(), 1);
        let session = &result.sessions[0];
        assert_eq!(session.tokens.input, 100);
        assert_eq!(session.tokens, session.models[0].tokens);
        assert_eq!(result.coverage.as_ref().unwrap().account_tokens, 100);
        assert_eq!(result.coverage.as_ref().unwrap().provider_tokens, 100);
        // snapshot model basis, no daily split (TS sets neither daily nor
        // dayBasis)
        assert_eq!(session.model_basis, Some(ModelBasis::Snapshot));
        assert!(session.daily.is_none());
        assert!(session.day_basis.is_none());
        // identity: payload has none, row carries account_id='a'
        let expected_account =
            account_from_metadata("zed", &serde_json::json!({ "account_id": "a" }));
        assert_eq!(session.account, expected_account);
        assert_eq!(session.models[0].account, expected_account);
        // gmi lowercase passthrough, gpt-5 list price, estimated (estimateCost
        // applies no provider multiplier for zed)
        assert_eq!(session.models[0].provider.as_deref(), Some("gmi"));
        assert_eq!(session.models[0].cost_source, CostSource::Estimated);
        assert!((session.models[0].cost_usd.unwrap() - 100.0 * 1.25 / 1e6).abs() < 1e-12);
        assert_eq!(session.cost_source, CostSource::Estimated);
        // summary wins; empty workspace; ISO timestamps parsed
        assert_eq!(session.name, "fixture");
        assert_eq!(session.project, "");
        assert_eq!(session.started_at, NOW);
        assert_eq!(session.last_active_at, NOW);
    }

    #[test]
    fn zstd_rows_decompress_plain_rows_stay_readable_and_broken_rows_drop() {
        // the risky path: what Zed (a Rust app writing zstd frames) stores
        let dir = TempDir::new("zstd");
        let db_path = dir.path("threads.db");
        let zstd_payload = r#"{"model":{"provider":"gmi","model":"gpt-5"},"cumulative_token_usage":{"input_tokens":300}}"#;
        let frame = zstd::encode_all(std::io::Cursor::new(zstd_payload.as_bytes()), 3).unwrap();
        assert!(frame.len() < zstd_payload.len() || zstd_payload.len() < 24);
        let plain_payload = r#"{"model":{"provider":"openai","model":"gpt-5"},"cumulative_token_usage":{"input_tokens":50}}"#;
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch(FIXTURE_SCHEMA).unwrap();
        db.execute(
            "INSERT INTO threads VALUES('z',NULL,'zstd',?1,'a','b','',NULL,NULL)",
            rusqlite::params![&frame],
        )
        .unwrap();
        db.execute_batch(&thread_insert(
            "p",
            "json",
            plain_payload,
            TS,
            TS,
            "",
            "",
            None,
        ))
        .unwrap();
        // broken frame and non-blob data: dropped rows, not a failed scan
        db.execute_batch(&format!(
            "INSERT INTO threads VALUES('bad',NULL,'zstd',CAST('{}' AS BLOB),'a','b','',NULL,NULL);
             INSERT INTO threads VALUES('null-data',NULL,'json',NULL,'a','b','',NULL,NULL);",
            "garbage-not-a-zstd-frame"
        ))
        .unwrap();
        drop(db);

        let result = load(&db_path);
        assert!(result.error.is_none(), "{:?}", result.error);
        let by_id = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        assert_eq!(result.sessions.len(), 2);
        assert_eq!(by_id("z").tokens.input, 300);
        assert_eq!(by_id("z").name, "untitled thread");
        assert_eq!(by_id("p").tokens.input, 50);
        assert_eq!(by_id("p").models[0].provider.as_deref(), Some("openai"));
    }

    #[test]
    fn request_maps_sum_entries_and_cumulative_is_only_a_fallback() {
        let dir = TempDir::new("requests");
        let db_path = dir.path("threads.db");
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "{}{}{}{}",
                thread_insert(
                    "sums",
                    "json",
                    r#"{"model":{"model":"m"},"request_token_usage":{
                        "r1":{"token_usage":{"input_tokens":10,"output_tokens":2}},
                        "r2":{"token_usage":{"input_tokens":5,"cache_read_input_tokens":7}},
                        "r3":{"token_usage":null}}}"#,
                    TS,
                    TS,
                    "",
                    "",
                    None
                ),
                thread_insert(
                    "cumulative-only",
                    "json",
                    r#"{"model":{"model":"m"},"cumulative_token_usage":{"input_tokens":40}}"#,
                    TS,
                    TS,
                    "",
                    "",
                    None
                ),
                // a seen-but-zero request map blocks the cumulative fallback:
                // saw=true (truthy entries) yet the total is 0 -> no session
                thread_insert(
                    "zero-map-wins",
                    "json",
                    r#"{"model":{"model":"m"},"request_token_usage":{"r1":{"token_usage":{"input_tokens":0}}},
                        "cumulative_token_usage":{"input_tokens":99}}"#,
                    TS,
                    TS,
                    "",
                    "",
                    None
                ),
                thread_insert(
                    "no-usage",
                    "json",
                    r#"{"model":{"model":"m"}}"#,
                    TS,
                    TS,
                    "",
                    "",
                    None
                ),
            ),
        );
        let result = load(&db_path);
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 2);
        let sums = &result.sessions[0];
        assert_eq!(sums.id, "sums");
        assert_eq!(sums.tokens.input, 15);
        assert_eq!(sums.tokens.output, 2);
        assert_eq!(sums.tokens.cache_read, 7);
        assert_eq!(sums.models[0].provider, None, "no provider -> None");
        assert_eq!(result.sessions[1].id, "cumulative-only");
        assert_eq!(result.sessions[1].tokens.input, 40);
    }

    #[test]
    fn model_names_follow_the_fallback_chain_and_providers_lowercase() {
        let dir = TempDir::new("names");
        let db_path = dir.path("threads.db");
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "{}{}{}{}{}",
                thread_insert(
                    "named",
                    "json",
                    r#"{"model":{"provider":"GMI-Cloud","model":"glm-4.5"},"cumulative_token_usage":{"input_tokens":1}}"#,
                    TS,
                    TS,
                    "",
                    "",
                    None
                ),
                thread_insert(
                    "by-name",
                    "json",
                    r#"{"model":{"provider":"zed.dev","name":"the-name"},"cumulative_token_usage":{"input_tokens":1}}"#,
                    TS,
                    TS,
                    "",
                    "",
                    None
                ),
                thread_insert(
                    "by-id",
                    "json",
                    r#"{"model":{"id":"the-id"},"cumulative_token_usage":{"input_tokens":1}}"#,
                    TS,
                    TS,
                    "",
                    "",
                    None
                ),
                thread_insert(
                    "unknown",
                    "json",
                    r#"{"model":{},"cumulative_token_usage":{"input_tokens":1}}"#,
                    TS,
                    TS,
                    "",
                    "",
                    None
                ),
                thread_insert(
                    "unpriceable",
                    "json",
                    r#"{"model":{"model":"mystery"},"cumulative_token_usage":{"input_tokens":1}}"#,
                    TS,
                    TS,
                    "",
                    "",
                    None
                ),
            ),
        );
        let result = load(&db_path);
        let session = |id: &str| result.sessions.iter().find(|s| s.id == id).unwrap();
        assert_eq!(session("named").model, "glm-4.5");
        assert_eq!(
            session("named").models[0].provider.as_deref(),
            Some("gmi-cloud")
        );
        assert_eq!(session("by-name").model, "the-name");
        assert_eq!(
            session("by-name").models[0].provider.as_deref(),
            Some("zed.dev")
        );
        assert_eq!(session("by-id").model, "the-id");
        assert_eq!(session("unknown").model, "unknown");
        assert_eq!(session("unknown").models[0].provider, None);
        // no list price for 'mystery': null cost with the unknown source
        assert_eq!(session("unpriceable").cost_usd, None);
        assert_eq!(session("unpriceable").cost_source, CostSource::Unknown);
        assert_eq!(session("unpriceable").models[0].cost_usd, None);
    }

    #[test]
    fn workspace_pick_follows_folder_paths_order_like_parseint() {
        let dir = TempDir::new("workspace");
        let db_path = dir.path("threads.db");
        let cases: &[(&str, &str, &str)] = &[
            ("ordered", "/a\n/b\n/c", "2,0"),   // first valid index wins -> /c
            ("-1,5,1", "/a\n/b\n/c", "-1,5,1"), // skip invalid, skip out-of-range -> /b
            ("prefix", "/a\n/b", "1x,0"),       // parseInt('1x') = 1 -> /b
            ("nan", "/a\n/b", "x,zz"),          // all NaN -> paths[0] -> /a
            ("empty-order", "/a\n/b", ""),      // parseInt('') = NaN -> /a
            ("trailing", "/a\n/b\n", "0"),      // filter(Boolean) drops '' -> /a
            ("blank-paths", "\n\n", ""),        // no segments -> ''
        ];
        let mut inserts = String::new();
        for (id, paths, order) in cases {
            inserts.push_str(&thread_insert(
                id,
                "json",
                r#"{"model":{"model":"m"},"cumulative_token_usage":{"input_tokens":1}}"#,
                TS,
                TS,
                paths,
                order,
                None,
            ));
        }
        fixture_db(&db_path, FIXTURE_SCHEMA, &inserts);
        let result = load(&db_path);
        let project = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap()
                .project
                .clone()
        };
        assert_eq!(project("ordered"), "/c");
        assert_eq!(project("-1,5,1"), "/b");
        assert_eq!(project("prefix"), "/b");
        assert_eq!(project("nan"), "/a");
        assert_eq!(project("empty-order"), "/a");
        assert_eq!(project("trailing"), "/a");
        assert_eq!(project("blank-paths"), "");
    }

    #[test]
    fn timestamps_parse_iso_numeric_and_fall_back_in_order() {
        let dir = TempDir::new("timestamps");
        let db_path = dir.path("threads.db");
        let naive = "2023-11-14T22:13:20"; // zone-less: JS reads LOCAL time
        let expected_local = chrono::Local
            .from_local_datetime(
                &chrono::NaiveDateTime::parse_from_str(naive, "%Y-%m-%dT%H:%M:%S").unwrap(),
            )
            .single()
            .unwrap()
            .timestamp_millis();
        let expected_date_only = chrono::NaiveDate::parse_from_str("2023-11-14", "%Y-%m-%d")
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis();
        let seconds = "1700000000"; // numeric seconds -> *1000
        let millis = "1700000000000"; // already ms -> kept
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "{}{}{}{}{}",
                thread_insert(
                    "payload-wins",
                    "json",
                    &format!(
                        r#"{{"model":{{"model":"m"}},"created_at":"{TS}","updated_at":"{TS}","cumulative_token_usage":{{"input_tokens":1}}}}"#
                    ),
                    "1970-01-01T00:00:00.000Z",
                    "1970-01-01T00:00:00.000Z",
                    "",
                    "",
                    None
                ),
                thread_insert(
                    "row-created",
                    "json",
                    r#"{"model":{"model":"m"},"cumulative_token_usage":{"input_tokens":1}}"#,
                    naive,
                    TS,
                    "",
                    "",
                    None
                ),
                thread_insert(
                    "row-numeric",
                    "json",
                    r#"{"model":{"model":"m"},"cumulative_token_usage":{"input_tokens":1}}"#,
                    seconds,
                    TS,
                    "",
                    "",
                    None
                ),
                thread_insert(
                    "updated-only",
                    "json",
                    r#"{"model":{"model":"m"},"cumulative_token_usage":{"input_tokens":1}}"#,
                    "",
                    millis,
                    "",
                    "",
                    None
                ),
                thread_insert(
                    "last-falls-to-start",
                    "json",
                    r#"{"model":{"model":"m"},"created_at":"2023-11-14","cumulative_token_usage":{"input_tokens":1}}"#,
                    "",
                    "",
                    "",
                    "",
                    None
                ),
            ),
        );
        let result = load(&db_path);
        let session = |id: &str| result.sessions.iter().find(|s| s.id == id).unwrap();
        // payload timestamps beat the (epoch) row columns
        assert_eq!(session("payload-wins").started_at, NOW);
        assert_eq!(session("payload-wins").last_active_at, NOW);
        // zone-less ISO is local time
        assert_eq!(session("row-created").started_at, expected_local);
        assert_eq!(session("row-created").last_active_at, NOW);
        // numeric-seconds string scales up
        assert_eq!(session("row-numeric").started_at, 1_700_000_000_000);
        // empty created_at falls through to updated_at
        assert_eq!(session("updated-only").started_at, NOW);
        assert_eq!(session("updated-only").last_active_at, NOW);
        // date-only payload created_at is UTC midnight; lastActive falls back
        // to startedAt when nothing else parses
        assert_eq!(
            session("last-falls-to-start").started_at,
            expected_date_only
        );
        assert_eq!(
            session("last-falls-to-start").last_active_at,
            expected_date_only
        );
    }

    #[test]
    fn titles_fall_back_from_summary_to_payload_title() {
        let dir = TempDir::new("titles");
        let db_path = dir.path("threads.db");
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch(FIXTURE_SCHEMA).unwrap();
        let payload = |title: &str| {
            format!(
                r#"{{"title":{title},"model":{{"model":"m"}},"cumulative_token_usage":{{"input_tokens":1}}}}"#
            )
        };
        db.execute_batch(&format!(
            "INSERT INTO threads VALUES('summary-set','the summary','json',CAST('{}' AS BLOB),'a','b','',NULL,NULL);
             INSERT INTO threads VALUES('summary-empty','','json',CAST('{}' AS BLOB),'a','b','',NULL,NULL);
             INSERT INTO threads VALUES('payload-title',NULL,'json',CAST('{}' AS BLOB),'a','b','',NULL,NULL);
             INSERT INTO threads VALUES('neither',NULL,'json',CAST('{}' AS BLOB),'a','b','',NULL,NULL);",
            payload(r#""ignored""#),
            payload("\"from payload\""),
            payload("\"from payload\""),
            payload("null"),
        ))
        .unwrap();
        drop(db);
        let result = load(&db_path);
        let name = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap()
                .name
                .clone()
        };
        assert_eq!(name("summary-set"), "the summary");
        assert_eq!(name("summary-empty"), "from payload");
        assert_eq!(name("payload-title"), "from payload");
        assert_eq!(name("neither"), "untitled thread");
    }

    #[test]
    fn payload_identity_beats_the_row_and_nonfinite_usage_counts_as_zero() {
        let dir = TempDir::new("identity");
        let db_path = dir.path("threads.db");
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "{}{}",
                thread_insert(
                    "payload-account",
                    "json",
                    r#"{"model":{"model":"m"},"account_id":"from-payload","cumulative_token_usage":{"input_tokens":1}}"#,
                    TS,
                    TS,
                    "",
                    "",
                    Some("from-row")
                ),
                // 1e999 parses to +inf in JSON -> Number.isFinite is false ->
                // num() adds 0 -> the total is 0 -> extractTokens yields null
                // and the row is dropped, exactly like TS (and identically if
                // serde rejects the literal at parse time: same skip)
                thread_insert(
                    "inf-usage",
                    "json",
                    r#"{"model":{"model":"m"},"cumulative_token_usage":{"input_tokens":1e999}}"#,
                    TS,
                    TS,
                    "",
                    "",
                    None
                ),
            ),
        );
        let result = load(&db_path);
        assert_eq!(
            result.sessions.len(),
            1,
            "a zero-total row never becomes a session"
        );
        assert!(result.sessions.iter().all(|s| s.id == "payload-account"));
        let expected =
            account_from_metadata("zed", &serde_json::json!({ "account_id": "from-payload" }));
        let session = &result.sessions[0];
        assert_eq!(session.account, expected);
        assert_eq!(session.models[0].account, expected);
        assert_eq!(session.tokens.input, 1);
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

        let no_tables = dir.path("no-tables.db");
        fixture_db(&no_tables, "CREATE TABLE unrelated(x INTEGER);", "");
        assert!(load(&no_tables).error.is_some());
    }
}
