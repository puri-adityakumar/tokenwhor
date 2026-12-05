use std::{fs, io, path::Path};

use tokenwhor_core::types::{HarnessId, HarnessResult, TokenBreakdown, total_tokens};
use tokenwhor_store::legacy::{ImportRows, import_result};
use tokenwhor_store::{HistoryDb, StoreError, read_backup_file, read_legacy_sqlite};

fn read_rows(path: &Path) -> Result<ImportRows, StoreError> {
    // A JSON suffix identifies a backup. Other sources are legacy SQLite.
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        || path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(".json"))
    {
        read_backup_file(path)
    } else {
        read_legacy_sqlite(path)
    }
}

fn invalid_data(message: &str) -> StoreError {
    io::Error::new(io::ErrorKind::InvalidData, message).into()
}

fn verify_source(path: &Path, destination: &Path) -> Result<(), StoreError> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(invalid_data("Import source must be a regular file.")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(StoreError::MissingSource(path.to_path_buf()));
        }
        Err(e) => return Err(e.into()),
    }
    if let Ok(destination) = destination.canonicalize()
        && path.canonicalize()? == destination
    {
        return Err(invalid_data(
            "Import source is the active history database.",
        ));
    }
    Ok(())
}

fn checked_sum<'a>(
    tokens: impl IntoIterator<Item = &'a TokenBreakdown>,
) -> Result<i64, StoreError> {
    tokens
        .into_iter()
        .flat_map(|t| [t.input, t.output, t.cache_read, t.cache_write, t.reasoning])
        .try_fold(0i64, |sum, count| {
            if count >= 0 {
                sum.checked_add(count)
            } else {
                None
            }
        })
        .ok_or_else(|| invalid_data("Import contains negative or overflowing token counts."))
}

fn validate_rows(rows: &ImportRows) -> Result<(), StoreError> {
    let sessions = rows.values().flat_map(|bucket| &bucket.sessions);
    checked_sum(sessions.map(|session| &session.tokens))?;
    for (id, bucket) in rows {
        if id.trim().is_empty() || id.chars().any(char::is_control) {
            return Err(invalid_data("Import contains an invalid harness ID."));
        }
        for session in &bucket.sessions {
            checked_sum(session.models.iter().map(|model| &model.tokens))?;
            checked_sum(session.daily.iter().flatten().map(|day| &day.tokens))?;
        }
    }
    Ok(())
}

pub struct ImportSummary {
    pub sessions: usize,
    pub harnesses: Vec<HarnessId>,
    pub tokens: i128,
}
pub fn import(path: &Path) -> Result<ImportSummary, (i32, StoreError)> {
    let destination = tokenwhor_store::history_db_path();
    import_to(path, &destination)
}

pub(crate) fn prepare(path: &Path, destination: &Path) -> Result<Vec<HarnessResult>, StoreError> {
    verify_source(path, destination)?;
    let rows = read_rows(path)?;
    validate_rows(&rows)?;
    Ok(rows
        .into_iter()
        .filter(|(_, bucket)| !bucket.sessions.is_empty() || !bucket.quotas.is_empty())
        .map(|(id, bucket)| import_result(id, bucket))
        .collect())
}

fn import_to(path: &Path, destination: &Path) -> Result<ImportSummary, (i32, StoreError)> {
    let results = prepare(path, destination).map_err(|e| (2, e))?;
    if results.is_empty() {
        return Ok(ImportSummary {
            sessions: 0,
            harnesses: Vec::new(),
            tokens: 0,
        });
    }
    let db = HistoryDb::open(destination).map_err(|e| (1, e))?;
    let sessions = results.iter().map(|r| r.sessions.len()).sum();
    let harnesses = results.iter().map(|r| r.id.clone()).collect();
    let merged = db.merge_all(results, true).map_err(|e| (1, e))?;
    let tokens = merged
        .iter()
        .flat_map(|r| &r.sessions)
        .map(|s| i128::from(total_tokens(&s.tokens)))
        .sum();
    Ok(ImportSummary {
        sessions,
        harnesses,
        tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_backup_buckets_do_not_create_a_store() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("empty.JSON");
        let destination = dir.path().join("history.sqlite");
        fs::write(
            &source,
            r#"{"version":1,"deviceId":"fixture","exportedAt":"","harnesses":{"codex":{"sessions":[],"quotas":[]}}}"#,
        )
        .unwrap();
        let summary = import_to(&source, &destination).unwrap();
        assert_eq!(summary.sessions, 0);
        assert!(summary.harnesses.is_empty());
        assert!(!destination.exists());
    }

    #[test]
    fn overflowing_backup_fails_before_creating_a_store() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("bad.json");
        let destination = dir.path().join("history.sqlite");
        let mut session = tokenwhor_core::testing::s(100);
        session.harness = HarnessId::new("codex");
        session.tokens.input = i64::MAX;
        session.tokens.output = 1;
        let backup = serde_json::json!({
            "version": 1,
            "deviceId": "fixture",
            "exportedAt": "",
            "harnesses": {
                "codex": {
                    "sessions": [["fixture", {"session": session, "observedAt": 1}]],
                    "quotas": []
                }
            }
        });
        fs::write(&source, serde_json::to_vec(&backup).unwrap()).unwrap();
        let (code, err) = import_to(&source, &destination).err().unwrap();
        assert_eq!(code, 2);
        assert!(err.to_string().contains("overflowing token counts"));
        assert!(!destination.exists());
    }

    #[test]
    fn import_rejects_the_active_database_as_a_source() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("history.sqlite");
        fs::write(&destination, b"fixture").unwrap();
        let (code, err) = import_to(&destination, &destination).err().unwrap();
        assert_eq!(code, 2);
        assert!(err.to_string().contains("active history database"));
        assert_eq!(fs::read(destination).unwrap(), b"fixture");
    }
}
