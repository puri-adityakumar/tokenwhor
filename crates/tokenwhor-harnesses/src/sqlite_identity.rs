//! Ported 1:1 from the TS repo's `packages/harnesses/src/sqlite-identity.ts`.

use rusqlite::Connection;
use rusqlite::types::Value as SqlValue;
use serde_json::Value as Json;

/// SQLite value -> JSON the way `bun:sqlite` rows reach
/// [`crate::attribution::account_from_metadata`]: NULL stays null (absent for
/// the `??` chain) and a BLOB becomes a non-string value so the identity chain
/// stops and the type check fails, exactly like a Buffer in TS.
pub(crate) fn sqlite_value_to_json(v: SqlValue) -> Json {
    match v {
        SqlValue::Null => Json::Null,
        SqlValue::Integer(i) => Json::from(i),
        SqlValue::Real(f) => serde_json::json!(f),
        SqlValue::Text(s) => Json::String(s),
        SqlValue::Blob(b) => Json::Array(b.into_iter().map(Json::from).collect()),
    }
}

/// The metadata object `accountFromMetadata` sees for one row: only the three
/// identity columns matter to its lookup chain. Shared by the SQLite-backed
/// collectors (zcode, zed).
pub(crate) fn identity_metadata(
    account_id: SqlValue,
    user_id: SqlValue,
    organization_id: SqlValue,
) -> Json {
    serde_json::json!({
        "account_id": sqlite_value_to_json(account_id),
        "user_id": sqlite_value_to_json(user_id),
        "organization_id": sqlite_value_to_json(organization_id),
    })
}

/// Optional identity columns, without making older harness schemas unreadable
/// (TS `identityColumns`, sqlite-identity.ts:4). The caller interpolates the
/// returned fragment into a SELECT; the `^[a-z_]+$` table check is what makes
/// that safe, so a malformed table name fails loudly instead of quietly
/// becoming an injection.
pub fn identity_columns(db: &Connection, table: &str) -> Result<String, String> {
    if table.is_empty() || !table.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
        return Err(format!("Invalid source table: {table}"));
    }
    let mut columns: Vec<String> = Vec::new();
    {
        let mut stmt = db
            .prepare(&format!("PRAGMA table_info({table})"))
            .map_err(|e| e.to_string())?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            columns.push(row.get::<_, String>(1).map_err(|e| e.to_string())?);
        }
    }
    let selected = ["account_id", "user_id", "organization_id"]
        .into_iter()
        .map(|name| {
            if columns.iter().any(|c| c == name) {
                name.to_string()
            } else {
                format!("NULL AS {name}")
            }
        });
    Ok(selected.collect::<Vec<_>>().join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_columns_are_optional_for_older_schemas() {
        // Ported from the TS backend test (backend.test.ts:116).
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE sessions(id TEXT)").unwrap();
        db.execute_batch("CREATE TABLE s(id TEXT)").unwrap();
        let frag = identity_columns(&db, "sessions").unwrap();
        assert_eq!(
            frag,
            "NULL AS account_id, NULL AS user_id, NULL AS organization_id"
        );
        // the fragment must be selectable as-is
        db.execute_batch(&format!("SELECT {frag} FROM sessions"))
            .unwrap();
        db.execute_batch("ALTER TABLE sessions ADD COLUMN account_id TEXT")
            .unwrap();
        let with_account = identity_columns(&db, "sessions").unwrap();
        assert!(with_account.starts_with("account_id"));
        assert!(with_account.contains("NULL AS user_id"));
        // an invalid table name is rejected before it reaches SQL
        assert!(identity_columns(&db, "sessions; DROP TABLE s").is_err());
        assert!(identity_columns(&db, "Sessions").is_err());
        assert!(identity_columns(&db, "").is_err());
    }

    #[test]
    fn row_values_reach_the_identity_chain_like_bun_rows() {
        // NULL is absent for the `??` chain; a string id hashes; a non-string
        // present value stops the chain without yielding an identity.
        use crate::attribution::account_from_metadata;
        let meta = identity_metadata(SqlValue::Text("a".into()), SqlValue::Null, SqlValue::Null);
        assert_eq!(
            account_from_metadata("codex", &meta).unwrap().id,
            "acct_9f3d158db9d9a176743b64bf"
        );
        let none = identity_metadata(SqlValue::Null, SqlValue::Null, SqlValue::Null);
        assert_eq!(account_from_metadata("codex", &none), None);
        let numeric = identity_metadata(
            SqlValue::Integer(42),
            SqlValue::Text("x".into()),
            SqlValue::Null,
        );
        // a present-but-non-string account_id stops the chain: user_id never wins
        assert_eq!(account_from_metadata("codex", &numeric), None);
        // a BLOB is present and non-string: same stop, no identity
        let blob = identity_metadata(
            SqlValue::Blob(vec![1, 2, 3]),
            SqlValue::Text("x".into()),
            SqlValue::Null,
        );
        assert_eq!(account_from_metadata("codex", &blob), None);
    }
}
