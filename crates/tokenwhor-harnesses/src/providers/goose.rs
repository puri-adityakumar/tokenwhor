//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/goose.ts`.
//!
//! Goose — `~/.config/goose/sessions/sessions.db`, one `sessions` row per
//! session with only total/input/output token counts (no per-request rows and
//! no model column: "a provider name is not a model name", goose.ts:67, so
//! the model is always 'unknown' and pricing is at list price or unknown).
//! Rows whose total is exactly 0 are skipped; a row that reports ONLY
//! `total_tokens` attributes the whole count to input as best-effort
//! (goose.ts:65-66).

use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;

use rusqlite::Connection;
use tokenwhor_core::types::{
    AccountRef, CostSource, HarnessId, HarnessResult, ModelBasis, ModelUsage, ProviderInfo,
    SessionUsage, empty_tokens,
};

use crate::attribution::account_from_metadata;
use crate::pricing::estimate_cost;
use crate::providers::jsonl_agents::parse_iso_like;
use crate::sqlite::open_readonly;
use crate::sqlite_identity::{identity_columns, identity_metadata};

/// One `sessions` row (TS `Row`, goose.ts:18-28, plus the identity columns
/// already resolved to an account).
struct Row {
    id: String,
    name: Option<String>,
    working_dir: Option<String>,
    provider_name: Option<String>,
    total_tokens: Option<i64>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    created_at: Option<String>,
    updated_at: Option<String>,
    account: Option<AccountRef>,
}

/// goose.ts:30-34 — epoch ms from a nullable timestamp string; absent and
/// unparsable values are 0 (Date.parse NaN → 0).
fn to_ms(s: Option<&str>) -> i64 {
    s.and_then(parse_iso_like).unwrap_or(0)
}

fn query_sessions(db: &Connection) -> Result<Vec<Row>, String> {
    let ident = identity_columns(db, "sessions")?;
    let sql = format!(
        "SELECT id, name, working_dir, provider_name, \
                total_tokens, input_tokens, output_tokens, created_at, updated_at, {ident} \
         FROM sessions"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(Row {
                id: row.get(0)?,
                name: row.get(1)?,
                working_dir: row.get(2)?,
                provider_name: row.get(3)?,
                total_tokens: row.get(4)?,
                input_tokens: row.get(5)?,
                output_tokens: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
                account: account_from_metadata(
                    "goose",
                    &identity_metadata(row.get(9)?, row.get(10)?, row.get(11)?),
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

/// Scan the Goose database at `db_path` (TS `gooseProvider.load()`,
/// goose.ts:40-92).
pub fn load(db_path: &Path) -> HarnessResult {
    let mut result = HarnessResult {
        id: HarnessId::new("goose"),
        name: "Goose".to_string(),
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
    // TS try/catch: an unreadable database or missing table becomes the
    // harness error (goose.ts:86-88); the Connection closes on drop.
    let db = match open_readonly(db_path) {
        Ok(db) => db,
        Err(e) => {
            result.error = Some(e.to_string());
            return result;
        }
    };
    let rows = match query_sessions(&db) {
        Ok(rows) => rows,
        Err(e) => {
            result.error = Some(e);
            return result;
        }
    };
    for r in rows {
        let mut tokens = empty_tokens();
        tokens.input = r.input_tokens.unwrap_or(0);
        tokens.output = r.output_tokens.unwrap_or(0);
        let total = r.total_tokens.unwrap_or(tokens.input + tokens.output);
        if total == 0 {
            continue;
        }
        // if only total_tokens is set, attribute to input as best-effort
        // (goose.ts:65-66)
        if tokens.input + tokens.output == 0 {
            tokens.input = total;
        }
        // A provider name is not a model name (goose.ts:67), so pricing is
        // always at the 'unknown' model: list price or nothing.
        let model = "unknown";
        let cost = estimate_cost(model, &tokens);
        let cost_source = if cost.is_none() {
            CostSource::Unknown
        } else {
            CostSource::Estimated
        };
        // TS `r.name || r.id.slice(0, 8)` (goose.ts:75) — a truthiness
        // fallback to the first eight characters of the id. (TS slices 8
        // UTF-16 units; chars is the nearest safe cut.)
        let name = r
            .name
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| r.id.chars().take(8).collect());
        let account = r.account.clone();
        result.sessions.push(SessionUsage {
            id: r.id,
            harness: HarnessId::new("goose"),
            account: account.clone(),
            model_basis: Some(ModelBasis::Unknown),
            name,
            project: r.working_dir.unwrap_or_default(),
            model: model.to_string(),
            started_at: to_ms(r.created_at.as_deref()),
            // TS `toMs(r.updated_at) || toMs(r.created_at)` (goose.ts:79).
            last_active_at: match to_ms(r.updated_at.as_deref()) {
                0 => to_ms(r.created_at.as_deref()),
                from_meta => from_meta,
            },
            tokens,
            cost_usd: cost,
            cost_source,
            models: vec![ModelUsage {
                model: model.to_string(),
                provider: r.provider_name,
                account,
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
    result
}

/// The collector registered in [`super::registry`] (the TS `load()` half of
/// `gooseProvider`, goose.ts:36-39).
pub fn collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    Ok(load(Path::new(&info.data_path)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use tokenwhor_core::types::total_tokens;

    const TS: &str = "2026-10-25T12:00:00.000Z";

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tokenwhor-goose-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn db_path(&self) -> PathBuf {
            let path = self.0.join(".config/goose/sessions/sessions.db");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            path
        }
    }

    /// The TS e2e fixture schema (backend.test.ts:880-883).
    fn fixture_db(path: &Path) -> Connection {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE sessions(id TEXT,name TEXT,working_dir TEXT,provider_name TEXT,
                 total_tokens INTEGER,input_tokens INTEGER,output_tokens INTEGER,
                 created_at TEXT,updated_at TEXT,account_id TEXT);",
        )
        .unwrap();
        db
    }

    fn insert(db: &Connection, values: &str) {
        db.execute_batch(&format!(
            "INSERT INTO sessions(id,name,working_dir,provider_name,total_tokens,input_tokens,output_tokens,created_at,updated_at,account_id) VALUES {values};"
        ))
        .unwrap();
    }

    fn collect_at(path: &Path) -> HarnessResult {
        collect(&ProviderInfo::new(
            "goose",
            "Goose",
            &path.to_string_lossy(),
        ))
        .unwrap()
    }

    #[test]
    fn collects_the_e2e_fixture_session() {
        // Ported from the TS "all 18 collectors" e2e row (backend.test.ts:880-883):
        // a full row with a provider name (which is NOT a model) and an
        // account_id identity column.
        let root = TempDir::new("fixture");
        let path = root.db_path();
        let db = fixture_db(&path);
        insert(
            &db,
            "('s','fixture','','gmi',100,100,0,'2026-10-25T12:00:00.000Z','2026-10-25T12:00:00.000Z','a')",
        );
        drop(db);

        let result = collect_at(&path);
        assert!(result.installed);
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 1);
        let s = &result.sessions[0];
        assert_eq!(s.id, "s");
        assert_eq!(s.name, "fixture");
        assert_eq!(s.model, "unknown", "a provider name is not a model name");
        assert_eq!(s.model_basis, Some(ModelBasis::Unknown));
        assert_eq!(s.tokens.input, 100);
        assert_eq!(s.tokens.output, 0);
        assert_eq!(s.models.len(), 1);
        assert_eq!(s.models[0].provider.as_deref(), Some("gmi"));
        assert!(s.models[0].account.is_some());
        // 'unknown' has no price: the cost stays unknown, not zero
        assert_eq!(s.cost_usd, None);
        assert_eq!(s.cost_source, CostSource::Unknown);
        let expected = chrono::DateTime::parse_from_rfc3339(TS)
            .unwrap()
            .timestamp_millis();
        assert_eq!(s.started_at, expected);
        assert_eq!(s.last_active_at, expected);
        assert_eq!(s.day_basis, None, "no daily split in goose.ts:70-84");
        assert!(s.daily.is_none());
    }

    #[test]
    fn a_total_only_row_attributes_to_input_and_a_zero_total_is_skipped() {
        // goose.ts:63-66 — NULL input/output with a total attributes the total
        // to input; a row whose total is exactly 0 produces no session.
        let root = TempDir::new("totals");
        let path = root.db_path();
        let db = fixture_db(&path);
        insert(
            &db,
            "('total-only',NULL,NULL,NULL,50,NULL,NULL,NULL,NULL,NULL),
             ('zero',NULL,NULL,NULL,0,0,0,NULL,NULL,NULL),
             ('split','named',NULL,NULL,NULL,30,20,NULL,NULL,NULL)",
        );
        drop(db);

        let result = collect_at(&path);
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 2, "the zero-total row is skipped");
        let by_id = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        let total_only = by_id("total-only");
        assert_eq!(total_only.tokens.input, 50);
        assert_eq!(total_tokens(&total_only.tokens), 50);
        assert_eq!(
            total_only.name, "total-on",
            "NULL name falls back to id[:8]"
        );
        let split = by_id("split");
        assert_eq!(split.tokens.input, 30);
        assert_eq!(split.tokens.output, 20);
        assert_eq!(
            split.name, "named",
            "a non-empty name wins over the id slice"
        );
    }

    #[test]
    fn last_active_falls_back_to_created_and_nulls_default() {
        // goose.ts:79 — toMs(updated_at) || toMs(created_at); NULL strings and
        // unparsable timestamps are 0.
        let root = TempDir::new("ts");
        let path = root.db_path();
        let db = fixture_db(&path);
        insert(
            &db,
            "('both',NULL,NULL,NULL,10,10,0,'2026-10-24T08:00:00.000Z','2026-10-25T09:30:00.000Z',NULL),
             ('created-only',NULL,NULL,NULL,10,10,0,'2026-10-24T08:00:00.000Z',NULL,NULL),
             ('garbage',NULL,NULL,NULL,10,10,0,'not a date','also not',NULL)",
        );
        drop(db);

        let result = collect_at(&path);
        let by_id = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        let parse = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s)
                .unwrap()
                .timestamp_millis()
        };
        let both = by_id("both");
        assert_eq!(both.started_at, parse("2026-10-24T08:00:00.000Z"));
        assert_eq!(both.last_active_at, parse("2026-10-25T09:30:00.000Z"));
        let created_only = by_id("created-only");
        assert_eq!(created_only.last_active_at, created_only.started_at);
        let garbage = by_id("garbage");
        assert_eq!(garbage.started_at, 0);
        assert_eq!(garbage.last_active_at, 0);
    }

    #[test]
    fn missing_columns_and_missing_tables_fail_visibly() {
        // goose.ts:52-58 — identityColumns NULL-aliases older schemas (the
        // row still scans, account None); a database without the sessions
        // table surfaces as the harness error.
        let root = TempDir::new("schema");
        let path = root.db_path();
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE sessions(id TEXT,name TEXT,working_dir TEXT,provider_name TEXT,
                 total_tokens INTEGER,input_tokens INTEGER,output_tokens INTEGER,
                 created_at TEXT,updated_at TEXT);",
        )
        .unwrap();
        db.execute_batch("INSERT INTO sessions VALUES('old',NULL,NULL,NULL,10,10,0,NULL,NULL);")
            .unwrap();
        drop(db);
        let result = collect_at(&path);
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 1);
        assert!(result.sessions[0].account.is_none());
        assert!(result.sessions[0].models[0].provider.is_none());

        let other = root.0.join(".config/goose/sessions/other.db");
        let fresh = Connection::open(&other).unwrap();
        fresh
            .execute_batch("CREATE TABLE unrelated(x INTEGER);")
            .unwrap();
        drop(fresh);
        let failed = collect_at(&other);
        assert!(
            failed.error.is_some(),
            "a missing sessions table fails visibly"
        );
        assert!(failed.sessions.is_empty());
    }

    #[test]
    fn a_missing_database_reports_uninstalled() {
        // goose.ts:44,48 — the early return happens before any open.
        let root = TempDir::new("missing");
        let result = collect_at(&root.0.join("absent/sessions.db"));
        assert!(!result.installed);
        assert!(result.error.is_none());
        assert!(result.sessions.is_empty());
    }
}
