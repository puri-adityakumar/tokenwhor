//! `tokenwhor-rs import [file]`, ported from `apps/cli/src/commands/import.ts`
//! onto the local store: `.json` backups and the legacy `history.sqlite`,
//! both read-only at the source. The enrollment gate is gone with the device
//! roster; everything else — dispatch rule, messages, exit codes — is 1:1.

use std::path::{Path, PathBuf};

use tokenwhor_core::format::fmt_tokens;
use tokenwhor_core::normalize::now_ms;
use tokenwhor_core::types::{
    CoverageStatus, HarnessCoverage, HarnessId, HarnessResult, total_tokens,
};
use tokenwhor_store::legacy::{ImportBucket, ImportRows};
use tokenwhor_store::{HistoryDb, StoreError, read_backup_file, read_legacy_sqlite};

use crate::commands::device_name;

/// One import bucket as the `HarnessResult` the merge consumes (TS
/// import.ts:56): not installed, no data path, coverage `missing`, counts
/// zeroed — the stored rows are the whole story, and normalization would
/// invent facts about a source that was never scanned.
fn import_result(id: String, bucket: ImportBucket) -> HarnessResult {
    HarnessResult {
        id: HarnessId(id.clone()),
        name: id,
        data_path: String::new(),
        installed: false,
        sessions: bucket.sessions,
        error: None,
        coverage: Some(HarnessCoverage {
            status: CoverageStatus::Missing,
            scanned_at: if bucket.at != 0 { bucket.at } else { now_ms() },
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

fn read_rows(path: &Path) -> Result<ImportRows, StoreError> {
    // the TS dispatch rule: `.json` suffix is a backup, anything else a
    // legacy SQLite database
    if path.as_os_str().to_string_lossy().ends_with(".json") {
        read_backup_file(path)
    } else {
        read_legacy_sqlite(path)
    }
}

/// Copy earlier history into this machine's store. The same retention rules
/// as a sync apply, so importing twice, or importing over newer data, never
/// lowers a count.
pub fn run_import(rest: &[String]) -> i32 {
    let path: PathBuf = rest
        .iter()
        .find(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .unwrap_or_else(tokenwhor_store::legacy_history_path);
    if !path.exists() {
        eprintln!("tokenwhor: nothing to import at {}", path.display());
        return 2;
    }
    let rows = match read_rows(&path) {
        Ok(rows) => rows,
        Err(err) => {
            eprintln!("tokenwhor: could not read {}: {err}", path.display());
            return 2;
        }
    };
    let results: Vec<HarnessResult> = rows
        .into_iter()
        .map(|(id, b)| import_result(id, b))
        .collect();
    let sessions: usize = results.iter().map(|r| r.sessions.len()).sum();
    let db = match HistoryDb::open(&tokenwhor_store::history_db_path()) {
        Ok(db) => db,
        Err(err) => {
            eprintln!("tokenwhor: import failed, nothing was saved: {err}");
            return 1;
        }
    };
    if results.is_empty() {
        println!("nothing to import: the file holds no history");
        return 0;
    }
    let merged = match db.merge_all(results, true) {
        Ok(merged) => merged,
        Err(err) => {
            eprintln!("tokenwhor: import failed, nothing was saved: {err}");
            return 1;
        }
    };
    let tokens: i64 = merged
        .iter()
        .flat_map(|r| r.sessions.iter())
        .map(|s| total_tokens(&s.tokens))
        .sum();
    println!(
        "imported {sessions} sessions across {} harnesses ({} tokens) into {}",
        merged.len(),
        fmt_tokens(tokens as f64),
        device_name(),
    );
    println!("source kept untouched: {}", path.display());
    println!("Run \"tokenwhor sync\" to refresh the published totals.");
    0
}
