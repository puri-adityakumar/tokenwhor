use crate::commands::device_name;
use std::path::PathBuf;
use tokenwhor_core::format::fmt_tokens;
use tokenwhor_store::StoreError;
/// Copy earlier history into this machine's store. The same retention rules
/// as a sync apply, so importing twice, or importing over newer data, never
/// lowers a count.
pub fn run_import(path: Option<PathBuf>) -> i32 {
    let path = path.unwrap_or_else(tokenwhor_store::legacy_history_path);
    let result = match tokenwhor_app::import::import(&path) {
        Ok(r) if r.harnesses.is_empty() => {
            println!("nothing to import: the file holds no history");
            return 0;
        }
        Ok(counts) => counts,
        Err((code, err @ StoreError::MissingSource(_))) => {
            eprintln!("tokenwhor: {err}");
            return code;
        }
        Err((code, err)) => {
            eprintln!("tokenwhor: could not import {}: {err}", path.display());
            return code;
        }
    };
    println!(
        "imported {} sessions across {} harnesses ({} tokens) into {}",
        result.sessions,
        result.harnesses.len(),
        fmt_tokens(result.tokens as f64),
        device_name(),
    );
    println!("source kept untouched: {}", path.display());
    println!("Run \"tokenwhor sync\" to refresh the published totals.");
    0
}
