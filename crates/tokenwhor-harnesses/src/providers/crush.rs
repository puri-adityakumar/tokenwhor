//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/crush.ts`.
//!
//! Crush tracks project databases in its global `projects.json`. Older
//! sources can still supply a single `crush.db`. Each `sessions` row has
//! prompt/completion/cache token counts and a self-reported aggregate
//! `cost`. crush stores the model on messages, not the session
//! (crush.ts:62), so the model is always 'unknown' and the model part keeps
//! the estimate-based cost label even when the session's reported cost wins
//! (crush.ts:77-78).

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use rusqlite::types::Value as SqlValue;
use tokenwhor_core::types::{
    AccountRef, CostSource, HarnessId, HarnessResult, ModelBasis, ModelUsage, ProviderInfo,
    SessionUsage, empty_tokens,
};

use crate::attribution::account_from_metadata;
use crate::pricing::estimate_cost;
use crate::sqlite::open_readonly;
use crate::sqlite_identity::{identity_columns, identity_metadata};

/// One `sessions` row (TS `Row`, crush.ts:18-29, plus the identity columns
/// already resolved to an account).
struct Row {
    id: String,
    title: Option<String>,
    parent_session_id: Option<String>,
    cost: Option<f64>,
    prompt_tokens: Option<i64>,
    completion_tokens: Option<i64>,
    cache_read_tokens: Option<i64>,
    cache_write_tokens: Option<i64>,
    created_at: Option<SqlValue>,
    updated_at: Option<SqlValue>,
    account: Option<AccountRef>,
}

/// crush.ts:73-74 — `created_at`/`updated_at` are UNIX SECONDS (INTEGER or
/// REAL); ms = seconds × 1000. NULL is `?? 0` → 0. (A TEXT value would be
/// NaN in TS; the port reads any non-numeric as 0.)
fn seconds_to_ms(v: Option<&SqlValue>) -> i64 {
    match v {
        Some(SqlValue::Integer(i)) => i * 1000,
        Some(SqlValue::Real(f)) => (f * 1000.0) as i64,
        _ => 0,
    }
}

fn query_sessions(db: &Connection) -> Result<Vec<Row>, String> {
    let ident = identity_columns(db, "sessions")?;
    let sql = format!(
        "SELECT id, title, parent_session_id, cost, \
                prompt_tokens, completion_tokens, cache_read_tokens, cache_write_tokens, \
                created_at, updated_at, {ident} \
         FROM sessions"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(Row {
                id: row.get(0)?,
                title: row.get(1)?,
                parent_session_id: row.get(2)?,
                cost: row.get(3)?,
                prompt_tokens: row.get(4)?,
                completion_tokens: row.get(5)?,
                cache_read_tokens: row.get(6)?,
                cache_write_tokens: row.get(7)?,
                created_at: row.get(8)?,
                updated_at: row.get(9)?,
                account: account_from_metadata(
                    "crush",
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

fn result_for(path: &Path, installed: bool) -> HarnessResult {
    HarnessResult {
        id: HarnessId::new("crush"),
        name: "Crush".to_string(),
        installed,
        data_path: path.to_string_lossy().into_owned(),
        sessions: Vec::new(),
        error: None,
        coverage: None,
        quotas: None,
    }
}

/// Scan a single Crush database.
pub fn load(db_path: &Path) -> HarnessResult {
    let mut result = result_for(db_path, db_path.exists());
    if !result.installed {
        return result;
    }
    // TS try/catch: an unreadable database or missing table becomes the
    // harness error (crush.ts:81-83); the Connection closes on drop.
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
        tokens.input = r.prompt_tokens.unwrap_or(0);
        tokens.output = r.completion_tokens.unwrap_or(0);
        tokens.cache_read = r.cache_read_tokens.unwrap_or(0);
        tokens.cache_write = r.cache_write_tokens.unwrap_or(0);
        if tokens.input + tokens.output + tokens.cache_read + tokens.cache_write == 0 {
            continue;
        }
        // crush stores model on messages, not the session (crush.ts:62), so
        // pricing is always at the 'unknown' model: list price or nothing.
        let model = "unknown";
        // A self-reported aggregate cost wins when present and positive
        // (crush.ts:64); otherwise the estimate.
        let reported = r.cost.filter(|c| *c > 0.0);
        let cost = match reported {
            Some(c) => Some(c),
            None => estimate_cost(model, &tokens),
        };
        let session_cost_source = if reported.is_some() {
            CostSource::Reported
        } else if cost.is_none() {
            CostSource::Unknown
        } else {
            CostSource::Estimated
        };
        // The model part keeps the estimate-based label even when the
        // session's reported cost won (crush.ts:78 — faithful asymmetry).
        let model_cost_source = if cost.is_none() {
            CostSource::Unknown
        } else {
            CostSource::Estimated
        };
        // TS `r.title || (r.parent_session_id ? 'sub-agent' : r.id.slice(0, 8))`
        // (crush.ts:70) — a truthiness chain: a non-empty title, then the
        // sub-agent marker for a truthy parent id, then the first eight
        // characters of the id. (TS slices 8 UTF-16 units; chars is the
        // nearest safe cut.)
        let name = r
            .title
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| {
                if r.parent_session_id
                    .as_deref()
                    .is_some_and(|p| !p.is_empty())
                {
                    "sub-agent".to_string()
                } else {
                    r.id.chars().take(8).collect()
                }
            });
        result.sessions.push(SessionUsage {
            id: r.id,
            harness: HarnessId::new("crush"),
            account: r.account.clone(),
            model_basis: Some(ModelBasis::Unknown),
            name,
            project: String::new(),
            model: model.to_string(),
            started_at: seconds_to_ms(r.created_at.as_ref()),
            last_active_at: match r.updated_at {
                // TS `(r.updated_at ?? r.created_at ?? 0) * 1000` (crush.ts:74)
                Some(_) => seconds_to_ms(r.updated_at.as_ref()),
                None => seconds_to_ms(r.created_at.as_ref()),
            },
            tokens,
            cost_usd: cost,
            cost_source: session_cost_source,
            // no provider field: crush rows carry none (crush.ts:78)
            models: vec![ModelUsage {
                model: model.to_string(),
                provider: None,
                account: r.account,
                tokens,
                cost_usd: cost,
                cost_source: model_cost_source,
                api_calls: None,
            }],
            daily: None,
            day_basis: None,
            reported: None,
        });
    }
    result
}

#[derive(serde::Deserialize)]
struct ProjectRegistry {
    projects: Option<Vec<Project>>,
}

#[derive(serde::Deserialize)]
struct Project {
    path: PathBuf,
    data_dir: Option<PathBuf>,
}

fn load_projects(registry: &Path) -> HarnessResult {
    let mut result = result_for(registry, true);
    let contents = match std::fs::read(registry) {
        Ok(contents) => contents,
        Err(error) => {
            if error.kind() == ErrorKind::NotFound {
                result.installed = false;
            } else {
                result.error = Some(error.to_string());
            }
            return result;
        }
    };
    let registry: ProjectRegistry = match serde_json::from_slice(&contents) {
        Ok(registry) => registry,
        Err(error) => {
            result.error = Some(error.to_string());
            return result;
        }
    };
    let mut databases = HashSet::new();
    let mut session_ids = HashSet::new();
    for project in registry.projects.unwrap_or_default() {
        if !project.path.is_absolute() {
            continue;
        }
        let data_dir = project
            .data_dir
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(".crush"));
        let path = project.path.join(data_dir).join("crush.db");
        let canonical = match path.canonicalize() {
            Ok(canonical) => canonical,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                result.error.get_or_insert_with(|| error.to_string());
                continue;
            }
        };
        if !databases.insert(canonical) {
            continue;
        }
        let project_result = load(&path);
        if let Some(error) = project_result.error {
            result.error.get_or_insert(error);
        }
        for mut session in project_result.sessions {
            if session_ids.insert(session.id.clone()) {
                session.project = project.path.to_string_lossy().into_owned();
                result.sessions.push(session);
            }
        }
    }
    result
}

pub fn collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    let path = Path::new(&info.data_path);
    Ok(if path.ends_with("projects.json") {
        load_projects(path)
    } else {
        load(path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use tokenwhor_core::types::total_tokens;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tokenwhor-crush-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn db_path(&self) -> PathBuf {
            let path = self.0.join(".local/share/crush/crush.db");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            path
        }
    }

    /// The TS e2e fixture schema (backend.test.ts:875-878).
    fn fixture_db(path: &Path) -> Connection {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE sessions(id TEXT,title TEXT,parent_session_id TEXT,cost REAL,
                 prompt_tokens INTEGER,completion_tokens INTEGER,cache_read_tokens INTEGER,
                 cache_write_tokens INTEGER,created_at REAL,updated_at REAL,account_id TEXT);",
        )
        .unwrap();
        db
    }

    fn insert(db: &Connection, values: &str) {
        db.execute_batch(&format!(
            "INSERT INTO sessions(id,title,parent_session_id,cost,prompt_tokens,completion_tokens,cache_read_tokens,cache_write_tokens,created_at,updated_at,account_id) VALUES {values};"
        ))
        .unwrap();
    }

    fn collect_at(path: &Path) -> HarnessResult {
        collect(&ProviderInfo::new(
            "crush",
            "Crush",
            &path.to_string_lossy(),
        ))
        .unwrap()
    }

    #[test]
    fn collects_the_e2e_fixture_session() {
        // Ported from the TS "all 18 collectors" e2e row (backend.test.ts:875-878):
        // a zero reported cost (which does NOT win), seconds-based timestamps.
        let root = TempDir::new("fixture");
        let path = root.db_path();
        let db = fixture_db(&path);
        insert(
            &db,
            "('s','fixture',NULL,0,100,0,0,0,1700000000.0,1700000000.0,'a')",
        );
        drop(db);

        let result = collect_at(&path);
        assert!(result.installed);
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 1);
        let s = &result.sessions[0];
        assert_eq!(s.id, "s");
        assert_eq!(s.name, "fixture");
        assert_eq!(s.model, "unknown");
        assert_eq!(s.model_basis, Some(ModelBasis::Unknown));
        assert_eq!(s.tokens.input, 100);
        assert_eq!(total_tokens(&s.tokens), 100);
        assert_eq!(s.models.len(), 1);
        assert!(
            s.models[0].provider.is_none(),
            "crush rows carry no provider"
        );
        assert!(s.models[0].account.is_some());
        // cost 0 is not > 0: the estimate runs, 'unknown' has no price
        assert_eq!(s.cost_usd, None);
        assert_eq!(s.cost_source, CostSource::Unknown);
        assert_eq!(s.started_at, 1_700_000_000_000);
        assert_eq!(s.last_active_at, 1_700_000_000_000);
        assert_eq!(s.day_basis, None);
        assert!(s.daily.is_none());
    }

    #[test]
    fn a_reported_cost_wins_the_session_but_the_model_part_keeps_the_estimate_label() {
        // crush.ts:64,77-78 — the session carries the reported cost as
        // 'reported', while the model part keeps the estimate-based label
        // (faithful asymmetry).
        let root = TempDir::new("reported");
        let path = root.db_path();
        let db = fixture_db(&path);
        insert(
            &db,
            "('reported',NULL,NULL,2.5,1000,0,0,0,1700000000.0,1700000000.0,NULL),
             ('zero-cost',NULL,NULL,0,1000,0,0,0,NULL,NULL,NULL),
             ('negative',NULL,NULL,-1,1000,0,0,0,NULL,NULL,NULL)",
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
        let reported = by_id("reported");
        assert_eq!(reported.cost_usd, Some(2.5));
        assert_eq!(reported.cost_source, CostSource::Reported);
        assert_eq!(reported.models[0].cost_usd, Some(2.5));
        assert_eq!(reported.models[0].cost_source, CostSource::Estimated);
        // zero and negative costs are not > 0: estimation, 'unknown' model
        // has no price → unknown
        for id in ["zero-cost", "negative"] {
            let s = by_id(id);
            assert_eq!(s.cost_usd, None, "{id}");
            assert_eq!(s.cost_source, CostSource::Unknown, "{id}");
        }
    }

    #[test]
    fn naming_falls_back_to_sub_agent_then_the_id_slice() {
        // crush.ts:70 — title wins; a truthy parent_session_id marks a
        // sub-agent; an empty parent id falls to the id slice.
        let root = TempDir::new("names");
        let path = root.db_path();
        let db = fixture_db(&path);
        insert(
            &db,
            "('titled','my title',NULL,0,10,0,0,0,NULL,NULL,NULL),
             ('subby','','p1',0,10,0,0,0,NULL,NULL,NULL),
             ('empty-parent','','',0,10,0,0,0,NULL,NULL,NULL),
             ('unnamed',NULL,NULL,0,10,0,0,0,NULL,NULL,NULL)",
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
        assert_eq!(by_id("titled").name, "my title");
        assert_eq!(by_id("subby").name, "sub-agent");
        assert_eq!(by_id("empty-parent").name, "empty-pa", "'' parent is falsy");
        assert_eq!(by_id("unnamed").name, "unnamed");
    }

    #[test]
    fn zero_token_rows_are_skipped_and_updated_falls_back_to_created() {
        // crush.ts:61 — an all-zero token row produces no session;
        // crush.ts:74 — updated_at ?? created_at, INTEGER or REAL seconds.
        let root = TempDir::new("rows");
        let path = root.db_path();
        let db = fixture_db(&path);
        db.execute_batch(
            "INSERT INTO sessions VALUES('zero',NULL,NULL,NULL,0,0,0,0,NULL,NULL,NULL);
             INSERT INTO sessions VALUES('ints','int-row',NULL,NULL,10,5,0,0,1700000000,1700000100,NULL);
             INSERT INTO sessions VALUES('no-updated','kept',NULL,NULL,10,0,0,0,1700000000,NULL,NULL);",
        )
        .unwrap();
        drop(db);

        let result = collect_at(&path);
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 2, "the zero row is skipped");
        let by_id = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        let ints = by_id("ints");
        assert_eq!(ints.started_at, 1_700_000_000_000);
        assert_eq!(ints.last_active_at, 1_700_000_100_000);
        let kept = by_id("no-updated");
        assert_eq!(kept.started_at, 1_700_000_000_000);
        assert_eq!(kept.last_active_at, 1_700_000_000_000);
    }

    #[test]
    fn a_missing_database_reports_uninstalled_and_a_missing_table_fails_visibly() {
        // crush.ts:39,43 — the early return happens before any open; a
        // database without the sessions table surfaces as the error.
        let root = TempDir::new("missing");
        let result = collect_at(&root.0.join("absent/crush.db"));
        assert!(!result.installed);
        assert!(result.error.is_none());
        assert!(result.sessions.is_empty());

        let path = root.0.join(".local/share/crush/other.db");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let fresh = Connection::open(&path).unwrap();
        fresh
            .execute_batch("CREATE TABLE unrelated(x INTEGER);")
            .unwrap();
        drop(fresh);
        let failed = collect_at(&path);
        assert!(
            failed.error.is_some(),
            "a missing sessions table fails visibly"
        );
        assert!(failed.sessions.is_empty());
    }
}
