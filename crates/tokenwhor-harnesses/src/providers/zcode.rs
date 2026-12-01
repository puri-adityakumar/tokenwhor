//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/zcode.ts`.
//!
//! ZCode (dev.zcode.app desktop app + bundled CLI) — `~/.zcode/cli/db/db.sqlite`.
//! `session` holds one row per chat (subagent sessions have `parent_id` set and
//! carry their own `model_usage` rows, so they count separately). `model_usage`
//! has one row per model request (19k+ on active machines) with full disjoint
//! token counts — rolled up per (session, provider, model). Provider ids are
//! either slugs ('fireworks') or opaque UUIDs resolved via
//! `~/.zcode/v2/provider_config.json` (e.g. 5217e4ba… -> gmi-cloud).
//!
//! The TS file also defines a `dayKey` helper that nothing calls (day keying
//! happens in SQL, `date(started_at/1000,'unixepoch','localtime')`); it is not
//! ported. `core`'s [`tokenwhor_core::types::local_day_key`] is the same logic
//! where a Rust caller needs it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use rusqlite::Connection;
use serde_json::Value as Json;
use sha2::{Digest, Sha256};
use tokenwhor_core::types::{
    AccountRef, CostSource, DayBasis, DaySlice, HarnessId, HarnessResult, ModelBasis, ModelUsage,
    ProviderInfo, SessionUsage, TokenBreakdown, add_tokens, empty_tokens, total_tokens,
};

use super::registry::home;
use crate::attribution::{account_from_metadata, js_to_string, truthy};
use crate::pricing::estimate_cost_classified;
use crate::sqlite::open_readonly;
use crate::sqlite_identity::{identity_columns, identity_metadata};

/// `~/.zcode/v2/provider_config.json` (TS `CONFIG_PATH`, zcode.ts:41). The
/// database path is the registry probe path (`info.data_path`) — the TS module
/// computes the identical `~/.zcode/cli/db/db.sqlite` constant itself.
fn config_path() -> PathBuf {
    let mut p = home();
    p.extend([".zcode", "v2", "provider_config.json"]);
    p
}

struct SessionRow {
    id: String,
    title: Option<String>,
    directory: Option<String>,
    time_created: Option<i64>,
    time_updated: Option<i64>,
    account: Option<AccountRef>,
}

/// One `(session, provider, model)` rollup of completed requests.
struct UsageRow {
    session_id: String,
    provider_id: String,
    model_id: String,
    tokens: TokenBreakdown,
    account: Option<AccountRef>,
}

/// One `(session, day, provider, model)` rollup for the per-day split.
struct DailyRow {
    session_id: String,
    provider_id: String,
    model_id: String,
    day: Option<String>,
    tokens: TokenBreakdown,
}

/// provider_config.json: canonical names for raw provider labels (TS
/// `CANONICAL`, zcode.ts:63) — align with the slugs other harnesses use so
/// multipliers + rollups merge.
fn canonical(name: &str) -> &str {
    match name {
        "fireworks ai" => "fireworks-ai",
        "gmi-cloud" => "gmi",
        "command-code" => "commandcode",
        _ => name,
    }
}

/// A raw UUID we could not resolve to a configured provider name (TS
/// `UNRESOLVED`, `/^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$/i`).
fn is_unresolved_uuid(id: &str) -> bool {
    let b = id.as_bytes();
    if b.len() != 36 || b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
        return false;
    }
    [&b[..8], &b[9..13], &b[14..18], &b[19..23], &b[24..]]
        .iter()
        .all(|g| g.iter().all(|c| c.is_ascii_hexdigit()))
}

/// JS truthiness + `String()` coercion for the provider-config rules live in
/// [`crate::attribution`] (`truthy`, `js_to_string`); the row-identity
/// metadata builder lives in [`crate::sqlite_identity`] (`identity_metadata`).
/// Opaque UUID -> human provider slug (gmi-cloud etc.), or an empty map when
/// there is no readable config (TS `loadProviderNames`, zcode.ts:73). A missing
/// file, unparsable JSON, or an unexpected shape all fall back to raw ids.
pub fn load_provider_names(config_path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(text) = std::fs::read_to_string(config_path) else {
        return map;
    };
    let Ok(cfg) = serde_json::from_str::<Json>(&text) else {
        return map;
    };
    let Some(rules) = cfg
        .pointer("/config/providerConfigRules/providerRules")
        .and_then(Json::as_array)
    else {
        return map;
    };
    for rule in rules {
        let (Some(id), Some(name)) = (rule.get("providerId"), rule.get("providerName")) else {
            continue;
        };
        if !truthy(id) || !truthy(name) {
            continue;
        }
        let Some(name) = js_to_string(name) else {
            continue;
        };
        // Non-string ids would be keyed by their JS value in the TS Map and
        // never match the string lookups this map serves, so only string ids
        // are inserted.
        if let Some(id) = id.as_str() {
            let lowered = name.to_lowercase();
            map.insert(id.to_string(), canonical(&lowered).to_string());
        }
    }
    map
}

/// Resolve a provider id to something displayable (TS `resolveProvider`,
/// zcode.ts:96).
///
/// Unresolved UUIDs used to leak straight into the provider view as a raw id.
/// They still get a distinct bucket (so tokens are not merged into the wrong
/// upstream) but are labelled as unidentified rather than shown as noise.
pub fn resolve_provider(raw_id: &str, names: &HashMap<String, String>) -> String {
    if let Some(named) = names.get(raw_id) {
        return named.clone();
    }
    if is_unresolved_uuid(raw_id) {
        let digest = Sha256::digest(raw_id.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        return format!("unidentified-{}", &hex[..12]);
    }
    raw_id.to_string()
}

/// `^\d{4}-\d{2}-\d{2}$` — the shape test daily rows pass before keying (TS
/// zcode.ts:182). SQLite `date()` only emits well-formed days, so this is a
/// guard, not a calendar validation.
fn is_day_shaped(day: &str) -> bool {
    let b = day.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..].iter().all(u8::is_ascii_digit)
}

fn query_sessions(db: &Connection) -> Result<Vec<SessionRow>, String> {
    let ident = identity_columns(db, "session")?;
    let sql =
        format!("SELECT id, title, directory, time_created, time_updated, {ident} FROM session");
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(SessionRow {
                id: row.get(0)?,
                title: row.get(1)?,
                directory: row.get(2)?,
                time_created: row.get(3)?,
                time_updated: row.get(4)?,
                account: account_from_metadata(
                    "zcode",
                    &identity_metadata(row.get(5)?, row.get(6)?, row.get(7)?),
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

/// The five disjoint SUMs, `?? 0` for all-NULL groups (TS zcode.ts:140-150).
const USAGE_SUMS: &str = "SUM(input_tokens) AS input_tokens, \
                          SUM(output_tokens) AS output_tokens, \
                          SUM(reasoning_tokens) AS reasoning_tokens, \
                          SUM(cache_read_input_tokens) AS cache_read_input_tokens, \
                          SUM(cache_creation_input_tokens) AS cache_creation_input_tokens";

fn tokens_of(
    input: Option<i64>,
    output: Option<i64>,
    reasoning: Option<i64>,
    cache_read: Option<i64>,
    cache_write: Option<i64>,
) -> TokenBreakdown {
    TokenBreakdown {
        input: input.unwrap_or(0),
        output: output.unwrap_or(0),
        reasoning: reasoning.unwrap_or(0),
        cache_read: cache_read.unwrap_or(0),
        cache_write: cache_write.unwrap_or(0),
    }
}

/// Per (session, provider, model[, identity]) rollup of completed requests
/// (TS zcode.ts:138-150).
fn query_usage(db: &Connection) -> Result<Vec<UsageRow>, String> {
    let ident = identity_columns(db, "model_usage")?;
    let sql = format!(
        "SELECT session_id, provider_id, model_id, {USAGE_SUMS}, {ident} \
         FROM model_usage \
         WHERE status = 'completed' \
         GROUP BY session_id, provider_id, model_id, account_id, user_id, organization_id"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(UsageRow {
                session_id: row.get(0)?,
                provider_id: row.get(1)?,
                model_id: row.get(2)?,
                tokens: tokens_of(
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ),
                account: account_from_metadata(
                    "zcode",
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

/// ...and separately per (session, day, provider, model) so a session that ran
/// for weeks has its tokens land on the days they were actually spent instead
/// of collapsing onto its last-active day (TS zcode.ts:152-168).
fn query_daily(db: &Connection) -> Result<Vec<DailyRow>, String> {
    let ident = identity_columns(db, "model_usage")?;
    let sql = format!(
        "SELECT session_id, provider_id, model_id, \
                date(started_at / 1000, 'unixepoch', 'localtime') AS day, \
                {USAGE_SUMS}, {ident} \
         FROM model_usage \
         WHERE status = 'completed' AND started_at IS NOT NULL AND started_at > 0 \
         GROUP BY session_id, day, provider_id, model_id, account_id, user_id, organization_id"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(DailyRow {
                session_id: row.get(0)?,
                provider_id: row.get(1)?,
                model_id: row.get(2)?,
                day: row.get(3)?,
                tokens: tokens_of(
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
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

/// `s.title || directory-last-segment || id.slice(0, 12)` (TS zcode.ts:263).
/// An empty title and empty segments are falsy; `slice` counts UTF-16 units,
/// which for these ASCII ids is `chars().take(12)`.
fn session_name(s: &SessionRow) -> String {
    if let Some(title) = s.title.as_deref().filter(|t| !t.is_empty()) {
        return title.to_string();
    }
    if let Some(dir) = s
        .directory
        .as_deref()
        .and_then(|d| d.split('/').rfind(|seg| !seg.is_empty()))
    {
        return dir.to_string();
    }
    s.id.chars().take(12).collect()
}

/// The TS `load()` body. Errors land in `result.error` — a failed read is that
/// harness's error, never a crash of the scan (TS zcode.ts:276).
fn collect_into(
    db_path: &Path,
    config_path: &Path,
    result: &mut HarnessResult,
) -> Result<(), String> {
    let db = open_readonly(db_path).map_err(|e| e.to_string())?;
    let names = load_provider_names(config_path);

    let sessions = query_sessions(&db)?;
    if sessions.is_empty() {
        return Ok(());
    }
    let rows = query_usage(&db)?;
    let daily_rows = query_daily(&db)?;

    let mut by_session: HashMap<String, Vec<UsageRow>> = HashMap::new();
    for r in rows {
        by_session.entry(r.session_id.clone()).or_default().push(r);
    }

    // session -> day -> `${provider}\0${model}` -> tokens (TS zcode.ts:180-202).
    // The pkey ignores the identity dimension, so requests on the same
    // (day, provider, model) merge even when they ran under different accounts.
    let mut daily_by_session: HashMap<String, IndexMap<String, IndexMap<String, TokenBreakdown>>> =
        HashMap::new();
    for r in daily_rows {
        let day = match r.day.as_deref().filter(|d| is_day_shaped(d)) {
            Some(day) => day.to_string(),
            None => continue,
        };
        let pkey = format!(
            "{}\u{0}{}",
            resolve_provider(&r.provider_id, &names),
            r.model_id
        );
        let by_key = daily_by_session
            .entry(r.session_id.clone())
            .or_default()
            .entry(day)
            .or_default();
        let merged = by_key
            .get(&pkey)
            .map(|prev| add_tokens(prev, &r.tokens))
            .unwrap_or(r.tokens);
        by_key.insert(pkey, merged);
    }

    for s in &sessions {
        let parts = match by_session.get(&s.id) {
            Some(parts) if !parts.is_empty() => parts,
            _ => continue,
        };

        let mut models: Vec<ModelUsage> = Vec::new();
        let mut total = empty_tokens();
        for p in parts {
            let tokens = p.tokens;
            if total_tokens(&tokens) == 0 {
                continue;
            }

            // UUID provider ids -> configured slug (gmi-cloud, command-code, …)
            let provider = resolve_provider(&p.provider_id, &names);
            // Estimation prices output EXCLUDING reasoning — the buckets are
            // disjoint, but vendors that fold reasoning into output bill it at
            // the output price (TS zcode.ts:222).
            let priced = TokenBreakdown {
                output: (tokens.output - tokens.reasoning).max(0),
                ..tokens
            };
            let estimate = estimate_cost_classified(Some(&provider), &p.model_id, &priced);
            models.push(ModelUsage {
                model: p.model_id.clone(),
                provider: Some(provider),
                account: p.account.clone().or_else(|| s.account.clone()),
                tokens,
                cost_usd: estimate.cost_usd,
                cost_source: estimate.cost_source,
                api_calls: None,
            });
            total = add_tokens(&total, &tokens);
        }
        if models.is_empty() {
            continue;
        }

        // session cost = sum of known model costs (day/harness/grand rollups
        // use this). All-zero KNOWN costs stay `Some(0)`; only a fully
        // unknown bill becomes null (TS zcode.ts:232-242).
        let mut known = 0.0;
        let mut has_unknown = false;
        let mut weakest_src = CostSource::Reported;
        for m in &models {
            match m.cost_usd {
                None => has_unknown = true,
                Some(cost) => known += cost,
            }
            weakest_src = weakest_src.weakest(m.cost_source);
        }
        let cost_usd = if known == 0.0 && has_unknown {
            None
        } else {
            Some(known)
        };
        let cost_source = if cost_usd.is_none() {
            CostSource::Unknown
        } else {
            weakest_src
        };

        // per-day slices from the per-request rows, when we have them
        let mut daily: Option<Vec<DaySlice>> = None;
        if let Some(by_day) = daily_by_session.get(&s.id)
            && !by_day.is_empty()
        {
            let mut slices: Vec<DaySlice> = by_day
                .iter()
                .map(|(day, by_key)| DaySlice {
                    day: day.clone(),
                    tokens: by_key
                        .values()
                        .fold(empty_tokens(), |acc, t| add_tokens(&acc, t)),
                    cost_usd: None,
                    exact: None,
                })
                .filter(|d| total_tokens(&d.tokens) > 0)
                .collect();
            slices.sort_by(|a, b| a.day.cmp(&b.day));
            if !slices.is_empty() {
                daily = Some(slices);
            }
        }
        let day_basis = if daily.is_some() {
            DayBasis::Request
        } else {
            DayBasis::Session
        };

        result.sessions.push(SessionUsage {
            id: s.id.clone(),
            harness: HarnessId::new("zcode"),
            account: s.account.clone(),
            model_basis: Some(ModelBasis::Request),
            name: session_name(s),
            project: s.directory.clone().unwrap_or_default(),
            model: models[0].model.clone(),
            started_at: s.time_created.unwrap_or(0),
            last_active_at: s.time_updated.or(s.time_created).unwrap_or(0),
            tokens: total,
            cost_usd,
            cost_source,
            models,
            daily,
            day_basis: Some(day_basis),
            reported: None,
        });
    }
    Ok(())
}

/// Scan the ZCode database at `db_path` (TS `zcodeProvider.load()`, zcode.ts:115).
pub fn load(db_path: &Path, config_path: &Path) -> HarnessResult {
    let mut result = HarnessResult {
        id: HarnessId::new("zcode"),
        name: "ZCode".to_string(),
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
    if let Err(err) = collect_into(db_path, config_path, &mut result) {
        result.error = Some(err);
    }
    result
}

/// The collector registered in [`super::registry`] (the TS `load()` half of
/// `zcodeProvider`). Like the TS, it never fails the harness: a read error
/// becomes `result.error`.
pub fn collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    Ok(load(Path::new(&info.data_path), &config_path()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use tokenwhor_core::normalize::normalize_result;
    use tokenwhor_core::types::{CoverageStatus, local_day_key};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tokenwhor-zcode-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The exact backend-fixture schema (TS backend.test.ts:859): identity
    /// columns present on both tables, `now` in epoch ms.
    const FIXTURE_SCHEMA: &str = "CREATE TABLE session(id TEXT,title TEXT,directory TEXT,time_created INTEGER,time_updated INTEGER,account_id TEXT);
        CREATE TABLE model_usage(session_id TEXT,provider_id TEXT,model_id TEXT,input_tokens INTEGER,output_tokens INTEGER,reasoning_tokens INTEGER,
        cache_read_input_tokens INTEGER,cache_creation_input_tokens INTEGER,status TEXT,started_at INTEGER,account_id TEXT);";

    fn fixture_db(path: &Path, schema: &str, inserts: &str) {
        let db = Connection::open(path).unwrap();
        db.execute_batch(&format!("{schema}{inserts}")).unwrap();
    }

    fn write_config(dir: &TempDir, body: &str) -> PathBuf {
        let path = dir.path("provider_config.json");
        std::fs::write(&path, body).unwrap();
        path
    }

    const NOW: i64 = 1_700_000_000_000;

    #[test]
    fn unresolved_connections_do_not_collapse_or_expose_raw_ids() {
        // Ported from the TS backend test (backend.test.ts:106).
        let empty = HashMap::new();
        let a = resolve_provider("00000000-0000-0000-0000-000000000001", &empty);
        let b = resolve_provider("00000000-0000-0000-0000-000000000002", &empty);
        assert_ne!(a, b);
        assert!(a.starts_with("unidentified-"));
        assert!(!a.contains("00000000"), "the raw id must not leak: {a}");
        assert_eq!(
            a,
            format!(
                "unidentified-{}",
                &Sha256::digest(b"00000000-0000-0000-0000-000000000001")
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()[..12]
            )
        );
        // non-UUID raw ids pass through untouched (the zai plan slug on this
        // machine is one), and uppercase UUIDs are still UUIDs (regex /i)
        assert_eq!(
            resolve_provider("account:zai-start-plan", &empty),
            "account:zai-start-plan"
        );
        assert_eq!(resolve_provider("fireworks", &empty), "fireworks");
        assert!(
            resolve_provider("ABCDEF01-0000-0000-0000-000000000003", &empty)
                .starts_with("unidentified-")
        );
        assert!(!resolve_provider("not-a-uuid", &empty).starts_with("unidentified-"));
        // an unidentified provider must not count as attribution coverage
        let mut session = tokenwhor_core::testing::s(100);
        session.models[0].provider = Some(a);
        let result = tokenwhor_core::testing::r_with(vec![session], "codex", |_| {});
        assert_eq!(result.coverage.as_ref().unwrap().provider_tokens, 0);
    }

    #[test]
    fn provider_names_come_from_the_config_through_the_canonical_table() {
        let dir = TempDir::new("names");
        let config = write_config(
            &dir,
            r#"{"schemaVersion":1,"config":{"providerConfigRules":{"providerRules":[
                {"providerId":"5217e4ba-1111-2222-3333-444444444444","providerName":"Fireworks AI"},
                {"providerId":"uuid-2","providerName":"GMI-Cloud"},
                {"providerId":"uuid-3","providerName":"command-code"},
                {"providerId":"slug-1","providerName":"Custom Gateway"},
                {"providerId":"empty-name","providerName":""},
                {"providerName":"no id"}
            ]}}}"#,
        );
        let names = load_provider_names(&config);
        // lowercase + canonicalized so multipliers and rollups merge
        assert_eq!(
            names
                .get("5217e4ba-1111-2222-3333-444444444444")
                .map(String::as_str),
            Some("fireworks-ai")
        );
        assert_eq!(names.get("uuid-2").map(String::as_str), Some("gmi"));
        assert_eq!(names.get("uuid-3").map(String::as_str), Some("commandcode"));
        // unknown names pass through lowercased
        assert_eq!(
            names.get("slug-1").map(String::as_str),
            Some("custom gateway")
        );
        // falsy id or name drops the rule
        assert!(!names.contains_key("empty-name"));
        // and resolution prefers the configured name over the raw id
        let uuid = "5217e4ba-1111-2222-3333-444444444444";
        assert_eq!(resolve_provider(uuid, &names), "fireworks-ai");
        // a config that cannot be read or parsed falls back to raw ids
        assert!(load_provider_names(&dir.path("missing.json")).is_empty());
        let garbage = write_config(&dir, "{not json");
        assert!(load_provider_names(&garbage).is_empty());
        let shapeless = write_config(&dir, "{}");
        assert!(load_provider_names(&shapeless).is_empty());
    }

    #[test]
    fn the_backend_fixture_session_scans_to_one_ok_session_of_100_tokens() {
        // Ported from the TS loadAll integration fixture (backend.test.ts:859):
        // same schema, same single completed request, asserted the way the TS
        // loop asserts every harness (installed/status/sessions/tokens/
        // accountTokens).
        let dir = TempDir::new("fixture");
        let db_path = dir.path("db.sqlite");
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "INSERT INTO session VALUES('s','fixture','', {NOW},{NOW},'a');
                 INSERT INTO model_usage VALUES('s','gmi','gpt-5',100,0,0,0,0,'completed',{NOW},'a');"
            ),
        );
        let config = dir.path("provider_config.json"); // absent -> raw ids
        let raw = load(&db_path, &config);
        assert!(raw.installed);
        assert!(raw.error.is_none());
        assert_eq!(raw.id.as_str(), "zcode");
        assert_eq!(raw.name, "ZCode");

        let info = ProviderInfo::new("zcode", "ZCode", &db_path.to_string_lossy());
        let result = normalize_result(raw, &info);
        assert_eq!(result.coverage.as_ref().unwrap().status, CoverageStatus::Ok);
        assert_eq!(result.sessions.len(), 1);
        let session = &result.sessions[0];
        assert_eq!(total_tokens(&session.tokens), 100);
        assert_eq!(result.coverage.as_ref().unwrap().account_tokens, 100);
        assert_eq!(result.coverage.as_ref().unwrap().provider_tokens, 100);
        assert_eq!(result.coverage.as_ref().unwrap().model_tokens, 100);
        // per-request model basis, per-request day attribution
        assert_eq!(session.model_basis, Some(ModelBasis::Request));
        assert_eq!(session.day_basis, Some(DayBasis::Request));
        let daily = session.daily.as_ref().unwrap();
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].day, local_day_key(NOW));
        assert_eq!(daily[0].tokens.input, 100);
        // session identity + per-model identity both come from account_id='a'
        assert!(session.account.is_some());
        assert_eq!(session.models[0].account, session.account);
        // 'gmi' passthrough + gpt-5 list price at the gmi 0.3 multiplier
        assert_eq!(session.models[0].provider.as_deref(), Some("gmi"));
        assert_eq!(session.models[0].cost_source, CostSource::Estimated);
        assert!((session.models[0].cost_usd.unwrap() - 100.0 * 1.25 / 1e6 * 0.3).abs() < 1e-12);
        assert_eq!(session.cost_source, CostSource::Estimated);
        assert!((session.cost_usd.unwrap() - 100.0 * 1.25 / 1e6 * 0.3).abs() < 1e-12);
        // the fixture title wins over the empty directory
        assert_eq!(session.name, "fixture");
        assert_eq!(session.project, "");
        assert_eq!(session.started_at, NOW);
        assert_eq!(session.last_active_at, NOW);
    }

    #[test]
    fn requests_roll_up_per_session_provider_model_and_stay_disjoint() {
        let dir = TempDir::new("rollup");
        let db_path = dir.path("db.sqlite");
        // minimal schema without identity columns: identityColumns must
        // NULL-fill so the older-schema read still works
        fixture_db(
            &db_path,
            "CREATE TABLE session(id TEXT,title TEXT,directory TEXT,time_created INTEGER,time_updated INTEGER);
             CREATE TABLE model_usage(session_id TEXT,provider_id TEXT,model_id TEXT,input_tokens INTEGER,output_tokens INTEGER,reasoning_tokens INTEGER,
               cache_read_input_tokens INTEGER,cache_creation_input_tokens INTEGER,status TEXT,started_at INTEGER);",
            &format!(
                "INSERT INTO session VALUES('s','title','/work/proj',1,2);
                 INSERT INTO model_usage VALUES('s','gmi','glm-4.5',10,20,0,30,40,'completed',{NOW});
                 INSERT INTO model_usage VALUES('s','gmi','glm-4.5',1,2,3,4,5,'completed',{NOW});
                 INSERT INTO model_usage VALUES('s','11111111-2222-3333-4444-555555555555','glm-4.5',7,0,0,0,0,'completed',{NOW});"
            ),
        );
        let result = load(&db_path, &dir.path("none.json"));
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 1);
        let session = &result.sessions[0];
        // two buckets: named gmi + one unidentified UUID provider
        assert_eq!(session.models.len(), 2);
        let gmi = session
            .models
            .iter()
            .find(|m| m.provider.as_deref() == Some("gmi"))
            .unwrap();
        assert_eq!(gmi.tokens.input, 11);
        assert_eq!(gmi.tokens.output, 22);
        assert_eq!(gmi.tokens.reasoning, 3);
        assert_eq!(gmi.tokens.cache_read, 34);
        assert_eq!(gmi.tokens.cache_write, 45);
        let unidentified = session
            .models
            .iter()
            .find(|m| {
                m.provider
                    .as_deref()
                    .unwrap_or_default()
                    .starts_with("unidentified-")
            })
            .unwrap();
        assert_eq!(unidentified.tokens.input, 7);
        assert!(unidentified.provider.as_deref().unwrap().len() > "unidentified-".len());
        // grand conservation: the session total is the disjoint sum of its parts
        assert_eq!(
            total_tokens(&session.tokens),
            session
                .models
                .iter()
                .map(|m| total_tokens(&m.tokens))
                .sum::<i64>()
        );
        assert_eq!(total_tokens(&session.tokens), 11 + 22 + 3 + 34 + 45 + 7);
        // no account identity anywhere in this older schema
        assert!(session.account.is_none());
        assert!(session.models.iter().all(|m| m.account.is_none()));
        // title wins over directory
        assert_eq!(session.name, "title");
        assert_eq!(session.project, "/work/proj");
        assert_eq!(session.last_active_at, 2);
    }

    #[test]
    fn only_completed_requests_count() {
        let dir = TempDir::new("status");
        let db_path = dir.path("db.sqlite");
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "INSERT INTO session VALUES('s','t','',1,2,'a');
                 INSERT INTO model_usage VALUES('s','gmi','gpt-5',100,0,0,0,0,'completed',{NOW},NULL);
                 INSERT INTO model_usage VALUES('s','gmi','gpt-5',500,0,0,0,0,'cancelled',{NOW},NULL);
                 INSERT INTO model_usage VALUES('s','gmi','gpt-5',900,0,0,0,0,'error',{NOW},NULL);"
            ),
        );
        let result = load(&db_path, &dir.path("none.json"));
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(result.sessions[0].tokens.input, 100);
    }

    #[test]
    fn per_request_days_land_on_the_day_they_were_spent() {
        let dir = TempDir::new("daily");
        let db_path = dir.path("db.sqlite");
        let day1 = NOW;
        let day3 = NOW + 2 * 86_400_000;
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "INSERT INTO session VALUES('s','t','',1,2,NULL);
                 INSERT INTO model_usage VALUES('s','gmi','gpt-5',100,0,0,0,0,'completed',{day1},NULL);
                 INSERT INTO model_usage VALUES('s','gmi','gpt-5',50,0,0,0,0,'completed',{day3},NULL);
                 INSERT INTO model_usage VALUES('s','gmi','gpt-5',25,0,0,0,0,'completed',NULL,NULL);
                 INSERT INTO model_usage VALUES('s','gmi','gpt-5',10,0,0,0,0,'completed',0,NULL);"
            ),
        );
        let result = load(&db_path, &dir.path("none.json"));
        let session = &result.sessions[0];
        // all four requests count toward the session total...
        assert_eq!(session.tokens.input, 185);
        assert_eq!(session.models.len(), 1);
        // ...but only the timestamped ones land on days; the NULL and 0
        // started_at rows are dropped by the day query, never dumped on an
        // arbitrary day (aggregate() re-bases the remainder on last-active)
        let daily = session.daily.as_ref().unwrap();
        assert_eq!(daily.len(), 2);
        assert_eq!(daily[0].day, local_day_key(day1));
        assert_eq!(daily[0].tokens.input, 100);
        assert_eq!(daily[1].day, local_day_key(day3));
        assert_eq!(daily[1].tokens.input, 50);
        assert_eq!(session.day_basis, Some(DayBasis::Request));

        // a session with no timestamped rows at all falls back to session basis
        let db2 = dir.path("db2.sqlite");
        fixture_db(
            &db2,
            FIXTURE_SCHEMA,
            "INSERT INTO session VALUES('s2','t','',1,2,NULL);
             INSERT INTO model_usage VALUES('s2','gmi','gpt-5',100,0,0,0,0,'completed',NULL,NULL);",
        );
        let session2 = &load(&db2, &dir.path("none.json")).sessions[0];
        assert_eq!(session2.tokens.input, 100);
        assert!(session2.daily.is_none());
        assert_eq!(session2.day_basis, Some(DayBasis::Session));
    }

    #[test]
    fn session_cost_follows_the_known_cost_floor_rules() {
        let dir = TempDir::new("cost");
        let cases: &[(&str, &str)] = &[
            // every model priced -> sum, weakest source
            ("all-known", "INSERT INTO model_usage VALUES('all-known','gmi','glm-4.5',1000000,0,0,0,0,'completed',NULL,NULL);"),
            // no model has a price -> null + unknown
            ("all-unknown", "INSERT INTO model_usage VALUES('all-unknown','gmi','mystery-model',1000000,0,0,0,0,'completed',NULL,NULL);"),
            // known (non-zero) next to unknown -> the known sum, poisoned source
            ("mixed", "INSERT INTO model_usage VALUES('mixed','gmi','glm-4.5',1000000,0,0,0,0,'completed',NULL,NULL);
                       INSERT INTO model_usage VALUES('mixed','gmi','mystery-model',1000000,0,0,0,0,'completed',NULL,NULL);"),
            // a KNOWN zero-cost plan is 0, not null (zai subscription)
            ("zero-known", "INSERT INTO model_usage VALUES('zero-known','account:zai-start-plan','glm-4.5',1000000,0,0,0,0,'completed',NULL,NULL);"),
        ];
        let db_path = dir.path("db.sqlite");
        let mut schema = FIXTURE_SCHEMA.to_string();
        let mut inserts = String::new();
        for (id, insert) in cases {
            schema.push_str(&format!(
                "\nINSERT INTO session VALUES('{id}','t','',1,2,NULL);"
            ));
            inserts.push_str(insert);
        }
        fixture_db(&db_path, &schema, &inserts);
        let result = load(&db_path, &dir.path("none.json"));
        let by_id = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        // glm-4.5 at gmi: 1M input * $0.6 * 0.3 = $0.18
        let known = by_id("all-known");
        assert_eq!(known.cost_source, CostSource::Estimated);
        assert!((known.cost_usd.unwrap() - 0.18).abs() < 1e-12);
        // unpriceable model: estimate is null -> hasUnknown && known==0 -> null
        let unknown = by_id("all-unknown");
        assert_eq!(unknown.cost_usd, None);
        assert_eq!(unknown.cost_source, CostSource::Unknown);
        assert_eq!(unknown.models[0].cost_usd, None);
        // mixed: keep the known sum, but the weakest source wins
        let mixed = by_id("mixed");
        assert!((mixed.cost_usd.unwrap() - 0.18).abs() < 1e-12);
        assert_eq!(mixed.cost_source, CostSource::Unknown);
        // a fully-known zero bill is Some(0.0) with the estimated label
        let zero = by_id("zero-known");
        assert_eq!(zero.cost_usd, Some(0.0));
        assert_eq!(zero.cost_source, CostSource::Estimated);
        assert_eq!(zero.models[0].cost_usd, Some(0.0));
    }

    #[test]
    fn per_request_accounts_split_parts_and_fall_back_to_the_session_account() {
        let dir = TempDir::new("accounts");
        let db_path = dir.path("db.sqlite");
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "INSERT INTO session VALUES('s','t','',1,2,'sess');
                 INSERT INTO model_usage VALUES('s','gmi','gpt-5',100,0,0,0,0,'completed',{NOW},'row-a');
                 INSERT INTO model_usage VALUES('s','gmi','gpt-5',50,0,0,0,0,'completed',{NOW},'row-b');
                 INSERT INTO model_usage VALUES('s','gmi','gpt-5',25,0,0,0,0,'completed',{NOW},NULL);"
            ),
        );
        let result = load(&db_path, &dir.path("none.json"));
        let session = &result.sessions[0];
        assert_eq!(session.tokens.input, 175);
        // the identity dimension is part of the GROUP BY: three parts
        assert_eq!(session.models.len(), 3);
        let account = |id: &str| {
            account_from_metadata("zcode", &serde_json::json!({ "account_id": id })).unwrap()
        };
        let mut accounts: Vec<&AccountRef> = session
            .models
            .iter()
            .map(|m| m.account.as_ref().unwrap())
            .collect();
        accounts.sort_by_key(|a| a.id.clone());
        // row identities win; the NULL row falls back to the session identity
        assert!(accounts.contains(&&account("row-a")));
        assert!(accounts.contains(&&account("row-b")));
        assert!(accounts.contains(&&account("sess")));
        // the session-level account is the session row's own identity
        assert_eq!(session.account.as_ref().unwrap(), &account("sess"));
    }

    #[test]
    fn session_names_fall_back_from_title_to_directory_to_id() {
        let dir = TempDir::new("names-fallback");
        let db_path = dir.path("db.sqlite");
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "INSERT INTO session VALUES('titled','the title','/a/b',1,2,NULL);
                 INSERT INTO session VALUES('dir-only','','/work/proj/nested/',1,2,NULL);
                 INSERT INTO session VALUES('bare','','',1,2,NULL);
                 INSERT INTO session VALUES('no-dir','x',NULL,1,2,NULL);
                 INSERT INTO model_usage VALUES('titled','gmi','gpt-5',1,0,0,0,0,'completed',{NOW},NULL);
                 INSERT INTO model_usage VALUES('dir-only','gmi','gpt-5',1,0,0,0,0,'completed',{NOW},NULL);
                 INSERT INTO model_usage VALUES('bare','gmi','gpt-5',1,0,0,0,0,'completed',{NOW},NULL);
                 INSERT INTO model_usage VALUES('no-dir','gmi','gpt-5',1,0,0,0,0,'completed',{NOW},NULL);"
            ),
        );
        let result = load(&db_path, &dir.path("none.json"));
        let name = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap()
                .name
                .clone()
        };
        assert_eq!(name("titled"), "the title");
        // trailing slash and root segments are filtered away by filter(Boolean)
        assert_eq!(name("dir-only"), "nested");
        assert_eq!(name("bare"), "bare"); // id.slice(0, 12) of a short id
        assert_eq!(name("no-dir"), "x");
        let long = "session_0123456789abcdef";
        assert_eq!(long.chars().take(12).collect::<String>(), "session_0123");
    }

    #[test]
    fn sessions_without_usage_or_with_only_zero_requests_are_skipped() {
        let dir = TempDir::new("skip");
        let db_path = dir.path("db.sqlite");
        fixture_db(
            &db_path,
            FIXTURE_SCHEMA,
            &format!(
                "INSERT INTO session VALUES('no-rows','t','',1,2,NULL);
                 INSERT INTO session VALUES('zero-only','t','',1,2,NULL);
                 INSERT INTO session VALUES('real','t','',1,2,NULL);
                 INSERT INTO model_usage VALUES('zero-only','gmi','gpt-5',0,0,0,0,0,'completed',{NOW},NULL);
                 INSERT INTO model_usage VALUES('real','gmi','gpt-5',5,0,0,0,0,'completed',{NOW},NULL);"
            ),
        );
        let result = load(&db_path, &dir.path("none.json"));
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(result.sessions[0].id, "real");

        // an installed database with no session rows returns early, cleanly
        let empty = dir.path("empty.sqlite");
        fixture_db(&empty, FIXTURE_SCHEMA, "");
        let empty_result = load(&empty, &dir.path("none.json"));
        assert!(empty_result.installed);
        assert!(empty_result.error.is_none());
        assert!(empty_result.sessions.is_empty());
    }

    #[test]
    fn not_installed_and_foreign_databases_fail_visibly() {
        let dir = TempDir::new("errors");
        let missing = load(&dir.path("missing.sqlite"), &dir.path("none.json"));
        assert!(!missing.installed);
        assert!(missing.sessions.is_empty());
        assert!(missing.error.is_none());

        let foreign = dir.path("foreign.sqlite");
        std::fs::write(&foreign, "this is not a database".repeat(20)).unwrap();
        let result = load(&foreign, &dir.path("none.json"));
        assert!(result.installed);
        assert!(result.sessions.is_empty());
        assert!(result.error.is_some(), "the read failure must be visible");

        // a database without the expected tables is an error, not an empty ok
        let no_tables = dir.path("no-tables.sqlite");
        fixture_db(&no_tables, "CREATE TABLE unrelated(x INTEGER);", "");
        let result = load(&no_tables, &dir.path("none.json"));
        assert!(result.error.is_some());
    }

    #[test]
    fn the_registered_collector_scans_the_probe_path() {
        // exactly the TS registry wiring: the ported collectors so far are
        // zcode, the jsonl-agents ids (qwen/kimi share one TS module, and pi
        // delegates to the same collect half), gemini, zed, the droid-codebuff
        // pair, opencode, cline, commandcode, hermes, claude, codex, amp,
        // goose, crush, and grok
        let wired_ids = [
            "zcode",
            "qwen",
            "kimi",
            "gemini",
            "zed",
            "droid",
            "codebuff",
            "opencode",
            "cline",
            "commandcode",
            "hermes",
            "claude",
            "codex",
            "amp",
            "goose",
            "crush",
            "grok",
            "pi",
        ];
        let all = super::super::registry::providers();
        for provider in &all {
            let wired = provider.collect.is_some();
            assert_eq!(
                wired,
                wired_ids.contains(&provider.info.id.as_str()),
                "{} wired={wired}",
                provider.info.id
            );
        }
        let zcode = super::super::registry::find_provider("zcode").unwrap();
        let result = zcode.collect.unwrap()(&zcode.info).unwrap();
        assert_eq!(result.id.as_str(), "zcode");
        assert_eq!(result.name, "ZCode");
        // probe path unchanged from the infra port
        assert!(zcode.info.data_path.ends_with(".zcode/cli/db/db.sqlite"));
    }

    /// Read-only validation against the live `~/.zcode/cli/db/db.sqlite` on
    /// this machine (the ask's live-data check). The database is LIVE — the
    /// app writes while we read — so per-session figures are asserted within
    /// the bounds of a snapshot taken before and after the collector's own
    /// snapshot; grand-total conservation is asserted inside one snapshot.
    #[test]
    #[ignore = "validates against the live ~/.zcode database on this machine"]
    fn live_database_scans_and_matches_direct_sql() {
        let db_path = {
            let mut p = home();
            p.extend([".zcode", "cli", "db", "db.sqlite"]);
            p
        };
        if !db_path.exists() {
            eprintln!("no live zcode database at {} — skipping", db_path.display());
            return;
        }
        let sql_buckets = |db: &Connection| -> HashMap<String, TokenBreakdown> {
            let mut stmt = db
                .prepare(
                    "SELECT session_id, SUM(input_tokens), SUM(output_tokens), SUM(reasoning_tokens), \
                            SUM(cache_read_input_tokens), SUM(cache_creation_input_tokens) \
                     FROM model_usage WHERE status = 'completed' GROUP BY session_id",
                )
                .unwrap();
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        tokens_of(
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                        ),
                    ))
                })
                .unwrap();
            rows.map(|r| r.unwrap()).collect()
        };
        let before = {
            let db = open_readonly(&db_path).unwrap();
            sql_buckets(&db)
        };
        let result = load(&db_path, &config_path());
        let after = {
            let db = open_readonly(&db_path).unwrap();
            sql_buckets(&db)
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
        let mut grand = 0i64;
        let zero = empty_tokens();
        for session in &result.sessions {
            let lower = before.get(&session.id).unwrap_or(&zero);
            let upper = after
                .get(&session.id)
                .unwrap_or_else(|| panic!("session {} vanished from the live db", session.id));
            assert!(
                ge(&session.tokens, lower),
                "session {} tokens {:?} below the pre-scan snapshot {:?}",
                session.id,
                session.tokens,
                lower
            );
            assert!(
                ge(upper, &session.tokens),
                "session {} tokens {:?} above the post-scan snapshot {:?}",
                session.id,
                session.tokens,
                upper
            );
            // conservation inside the collector's own snapshot: the parts sum
            // to the session total, buckets are non-negative
            assert!(tokenwhor_core::types::is_disjoint(&session.tokens));
            assert_eq!(
                total_tokens(&session.tokens),
                session
                    .models
                    .iter()
                    .map(|m| total_tokens(&m.tokens))
                    .sum::<i64>(),
                "session {} parts must sum to its total",
                session.id
            );
            if let Some(daily) = &session.daily {
                let daily_sum: i64 = daily.iter().map(|d| total_tokens(&d.tokens)).sum();
                assert!(
                    daily_sum <= total_tokens(&session.tokens),
                    "session {} daily {} exceeds its total {}",
                    session.id,
                    daily_sum,
                    total_tokens(&session.tokens)
                );
                let mut sorted = daily.clone();
                sorted.sort_by(|a, b| a.day.cmp(&b.day));
                assert_eq!(*daily, sorted, "daily slices are day-sorted");
            }
            grand += total_tokens(&session.tokens);
        }
        let before_total: i64 = before.values().map(total_tokens).sum();
        let after_total: i64 = after.values().map(total_tokens).sum();
        assert!(grand >= before_total && grand <= after_total);
        eprintln!(
            "live zcode: {} sessions, {} tokens (sql snapshot [{}, {}])",
            result.sessions.len(),
            grand,
            before_total,
            after_total
        );
    }
}
