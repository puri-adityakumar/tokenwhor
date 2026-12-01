//! `tokenwhor-rs sync`, ported from `apps/cli/src/commands/sync.ts` onto the
//! local SQLite store and the optional cloud transport.

use std::time::Instant;

use tokenwhor_core::format::fmt_tokens;
use tokenwhor_core::normalize::now_ms;
use tokenwhor_core::summary::summarize;
use tokenwhor_store::HistoryDb;
use tokenwhor_store::data_dir;
use tokenwhor_sync::client;

use crate::commands::device_name;
use crate::load::{load_all, merge_history};

/// `--scan-timeout=<ms>` is the only flag; `Number(scan)` semantics like the
/// TS tool (garbage means "not given").
fn scan_timeout(rest: &[String]) -> Option<u64> {
    let raw = rest
        .iter()
        .find(|a| a.starts_with("--scan-timeout="))?
        .strip_prefix("--scan-timeout=")?;
    raw.trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| n.ceil() as u64)
}

/// Scan every harness, merge into this machine's history, publish the
/// totals summary and refresh the local backup. The local merge/outbox is
/// transactional; a later backup or cloud failure leaves that history saved.
pub fn run_sync(rest: &[String]) -> i32 {
    if rest
        .iter()
        .any(|a| a == "--sources" || a.starts_with("--sources="))
    {
        eprintln!(
            "tokenwhor: sync always covers every harness, so the published totals are not partial"
        );
        return 2;
    }
    let started = Instant::now();
    let db = match HistoryDb::open(&tokenwhor_store::history_db_path()) {
        Ok(db) => db,
        Err(err) => {
            eprintln!("tokenwhor: sync failed: {err}");
            return 1;
        }
    };
    let harnesses = match load_all(None, scan_timeout(rest)) {
        Ok(harnesses) => merge_history(harnesses, &db, true),
        Err(err) => {
            eprintln!("tokenwhor: sync failed: {err}");
            return 1;
        }
    };
    if let Some(failure) = harnesses
        .iter()
        .find_map(|h| h.coverage.as_ref().and_then(|c| c.history_error.clone()))
    {
        eprintln!("tokenwhor: sync failed, nothing was saved: {failure}");
        return 1;
    }
    let summary = summarize(&harnesses, now_ms());
    let backup = (|| -> Result<std::path::PathBuf, tokenwhor_store::StoreError> {
        db.write_summary(&summary)?;
        let backup = db.export_backup(tokenwhor_store::backup::iso_now())?;
        tokenwhor_store::backup::write_backup(&backup, &tokenwhor_store::backup::backup_path())
    })();
    if let Err(err) = backup {
        eprintln!("tokenwhor: local history saved; summary or backup failed: {err}");
        return 1;
    }
    if !crate::load::offline_requested(rest.iter().any(|arg| arg == "--offline")) {
        match client::load_config(&data_dir()) {
            Ok(Some(config)) => {
                if let Err(err) = super::cloud::sync_cloud(&db, &config) {
                    eprintln!("tokenwhor: local history saved; cloud sync is pending: {err}");
                    return 1;
                }
            }
            Ok(None) => {}
            Err(err) => {
                eprintln!("tokenwhor: local history saved; cloud config could not be read: {err}");
                return 1;
            }
        }
    }
    let seconds = started.elapsed().as_secs_f32();
    let active = summary.by_harness.len();
    println!(
        "{} synced {} sessions, {} harnesses, {} tokens to {} in {seconds:.1}s",
        tokenwhor_store::backup::iso_now(),
        summary.sessions,
        active,
        fmt_tokens(summary.tokens as f64),
        device_name(),
    );
    if summary.harnesses_failed > 0 {
        let plural = if summary.harnesses_failed > 1 {
            "es"
        } else {
            ""
        };
        println!(
            "  {} harness{plural} failed to read; usage from earlier syncs is kept, but new usage there is missing until it recovers",
            summary.harnesses_failed
        );
    }
    if let Ok(path) = backup {
        println!("  backup: {}", path.display());
    }
    0
}
