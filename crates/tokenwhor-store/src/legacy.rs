//! Import sources: the legacy `history.sqlite` and backup `.json` files
//! (TS `apps/cli/src/commands/import.ts` reading through `lib/history.ts`).
//!
//! Source databases are never modified or deleted — "source kept untouched"
//! is part of the import contract. The same retention rules as a sync apply,
//! so importing twice, or importing over newer data, never lowers a count.

use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use rusqlite::{Connection, OpenFlags};
use tokenwhor_core::types::{
    CoverageStatus, HarnessCoverage, HarnessId, HarnessResult, QuotaSnapshot, SessionUsage,
};

use crate::StoreError;

/// What one harness holds in an import source: raw stored rows plus the
/// newest `observed_at` seen for that harness (TS `Rows`, import.ts:10).
/// Insertion-ordered so an import is deterministic (the TS Map kept the
/// source's row order; a hash map would not).
#[derive(Debug, Clone, Default)]
pub struct ImportBucket {
    pub sessions: Vec<SessionUsage>,
    pub quotas: Vec<QuotaSnapshot>,
    pub at: i64,
}

pub type ImportRows = IndexMap<String, ImportBucket>;

/// What an import did, for the CLI's report (TS import.ts:60-66).
#[derive(Debug, Clone)]
pub struct ImportOutcome {
    /// Session count in the SOURCE (before retention collapsed duplicates).
    pub source_sessions: usize,
    /// The merged view after the import was written.
    pub merged: Vec<HarnessResult>,
    pub source_path: PathBuf,
}

/// The old local database, opened read-only. Nothing in it is changed or
/// removed (TS `readSqlite`, import.ts:13, on the `history.ts` schema:
/// `user_version = 1`, no version table).
pub fn read_legacy_sqlite(path: &Path) -> Result<ImportRows, StoreError> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let mut rows: ImportRows = IndexMap::new();
    {
        let mut stmt = db.prepare("select harness, data, observed_at from sessions")?;
        let queried = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        for entry in queried {
            let (harness, data, observed_at) = entry?;
            let session: SessionUsage = serde_json::from_str(&data)?;
            let bucket = rows.entry(harness).or_default();
            bucket.sessions.push(session);
            bucket.at = bucket.at.max(observed_at);
        }
    }
    let mut stmt = db.prepare("select harness, data, observed_at from quotas")?;
    let queried = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    for entry in queried {
        let (harness, data, observed_at) = entry?;
        let quota: QuotaSnapshot = serde_json::from_str(&data)?;
        let bucket = rows.entry(harness).or_default();
        bucket.quotas.push(quota);
        bucket.at = bucket.at.max(observed_at);
    }
    Ok(rows)
}

/// A backup document back into import rows (TS `readBackup`, import.ts:28).
pub fn read_backup_file(path: &Path) -> Result<ImportRows, StoreError> {
    let raw = std::fs::read_to_string(path)?;
    let backup = crate::backup::parse_backup(&raw)?;
    let mut rows: ImportRows = IndexMap::new();
    for (harness, state) in backup.harnesses {
        let at = state
            .sessions
            .iter()
            .map(|(_, row)| row.observed_at)
            .chain(state.quotas.iter().map(|(_, row)| row.observed_at))
            .max()
            .unwrap_or(0)
            .max(0);
        rows.insert(
            harness,
            ImportBucket {
                sessions: state
                    .sessions
                    .into_iter()
                    .map(|(_, row)| row.session)
                    .collect(),
                quotas: state.quotas.into_iter().map(|(_, row)| row.quota).collect(),
                at,
            },
        );
    }
    Ok(rows)
}

/// Copy earlier history into this machine's store (TS `runImport`,
/// import.ts:44, minus the enrollment gate — there is no device roster to
/// enroll with any more).
///
/// Dispatch follows the TS rule exactly: a path ending in `.json` is a
/// backup, anything else a legacy SQLite database. A missing source is
/// [`StoreError::MissingSource`]; a source that holds no history is an empty
/// [`ImportOutcome`], not an error — "nothing to import" is exit-code 0 in
/// the TS tool.
pub fn import_into(db: &crate::HistoryDb, path: &Path) -> Result<ImportOutcome, StoreError> {
    if !path.exists() {
        return Err(StoreError::MissingSource(path.to_path_buf()));
    }
    let rows = if path.as_os_str().to_string_lossy().ends_with(".json") {
        read_backup_file(path)?
    } else {
        read_legacy_sqlite(path)?
    };
    let source_sessions: usize = rows.values().map(|bucket| bucket.sessions.len()).sum();
    if rows.is_empty() {
        return Ok(ImportOutcome {
            source_sessions,
            merged: Vec::new(),
            source_path: path.to_path_buf(),
        });
    }
    let results: Vec<HarnessResult> = rows
        .into_iter()
        .map(|(id, bucket)| import_result(id, bucket))
        .collect();
    let merged = db.merge_all(results, true)?;
    Ok(ImportOutcome {
        source_sessions,
        merged,
        source_path: path.to_path_buf(),
    })
}

/// Convert stored rows using the bucket ID as their harness identity.
/// An import has no live data path or scan coverage.
pub fn import_result(id: String, mut bucket: ImportBucket) -> HarnessResult {
    let harness = HarnessId(id.clone());
    for session in &mut bucket.sessions {
        session.harness = harness.clone();
    }
    for quota in &mut bucket.quotas {
        quota.harness = harness.clone();
    }
    HarnessResult {
        id: harness,
        name: id,
        data_path: String::new(),
        installed: false,
        sessions: bucket.sessions,
        error: None,
        coverage: Some(HarnessCoverage {
            status: CoverageStatus::Missing,
            scanned_at: if bucket.at != 0 {
                bucket.at
            } else {
                tokenwhor_core::normalize::now_ms()
            },
            fresh_sessions: 0,
            retained_sessions: 0,
            skipped_records: 0,
            provider_tokens: 0,
            account_tokens: 0,
            model_tokens: 0,
            last_observed_at: None,
            history_error: None,
        }),
        quotas: Some(bucket.quotas),
    }
}
