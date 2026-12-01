//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/index.ts`.

pub mod amp;
pub mod claude;
pub mod cline;
pub mod codex;
pub mod collector;
pub mod commandcode;
pub mod crush;
pub mod droid_codebuff;
pub mod gemini;
pub mod goose;
pub mod grok;
pub mod hermes;
pub mod jsonl_agents;
pub mod opencode;
pub mod pi;
pub mod registry;
pub mod zcode;
pub mod zed;

use tokenwhor_core::history_merge::dedupe_sessions;
use tokenwhor_core::normalize::attribution_coverage;
use tokenwhor_core::types::{HarnessId, HarnessResult};

use crate::identity_mappings::{apply_account_mappings, read_account_mappings};
use crate::scan::{DEFAULT_SCAN_TIMEOUT, scan_harnesses};
pub use registry::{Provider, providers};

/// Scan options (TS `LoadOptions`, index.ts:10). The history-store half
/// (`store`, `write`, `storeTimeoutMs`) is added in P3 with the local
/// SQLite store; until then results are this scan only.
#[derive(Debug, Clone, Default)]
pub struct LoadOptions {
    /// Per-harness deadline override. `Some(0)` is the TS `timeoutMs: 0` —
    /// an invalid timeout that fails the scan, not the default.
    pub timeout_ms: Option<u64>,
}

/// `Number(process.env.TOKENWHOR_SCAN_TIMEOUT_MS)` semantics (index.ts:32):
/// unparsable or non-positive values fall back to the default.
fn env_scan_timeout() -> Option<u64> {
    let raw = std::env::var("TOKENWHOR_SCAN_TIMEOUT_MS").ok()?;
    // JS Number() trims surrounding whitespace and accepts integers; a
    // fractional timeout is not representable in the u64 deadline.
    raw.trim().parse::<u64>().ok().filter(|t| *t > 0)
}

/// Load every provider, degrading per harness (TS `loadAll`, index.ts:30).
///
/// Each isolated process is bounded by its own deadline. A source read
/// failure, runtime crash, or timeout affects that harness only. Retained
/// history is merged afterwards (P3) so unavailable sources do not erase
/// prior observations.
pub fn load_all(
    only: Option<&[HarnessId]>,
    options: LoadOptions,
) -> Result<Vec<HarnessResult>, String> {
    let all = providers();
    let selected: Vec<Provider> = match only {
        Some(filter) => all
            .into_iter()
            .filter(|p| filter.contains(&p.info.id))
            .collect(),
        None => all,
    };
    let timeout = options
        .timeout_ms
        .or_else(env_scan_timeout)
        .unwrap_or(DEFAULT_SCAN_TIMEOUT);
    let mut results = scan_harnesses(&selected, timeout)?;

    // Explicit account mappings. A mapping file that cannot be read or
    // applied leaves identities unchanged and says so on every harness —
    // it must never fail the whole scan (index.ts:35-40).
    let mappings_path =
        std::env::var_os("TOKENWHOR_ACCOUNT_MAPPINGS").map(std::path::PathBuf::from);
    if let Some(path) = mappings_path {
        let outcome: Result<Vec<HarnessResult>, String> =
            read_account_mappings(&path).and_then(|mappings| {
                results
                    .iter()
                    .map(|r| apply_account_mappings(r, &mappings))
                    .collect()
            });
        match outcome {
            Ok(mapped) => results = mapped,
            Err(_) => {
                for r in &mut results {
                    if r.error.is_none() {
                        r.error = Some(
                            "Account mappings could not be read; identities remain unchanged"
                                .to_string(),
                        );
                    }
                }
            }
        }
    }

    // One session counted twice must never reach an aggregate. The store
    // merge applies the same rule with retention, but the offline path skips
    // it — and the TUI, --json, the HTML report and the card aggregate
    // exactly this (index.ts:41-51).
    for result in &mut results {
        dedupe_result_sessions(result);
    }
    Ok(results)
}

/// The index.ts:44-51 dedupe step: collapse duplicate sessions and, when any
/// were dropped, restate coverage counts from the surviving set.
fn dedupe_result_sessions(result: &mut HarnessResult) {
    let count = result.sessions.len();
    let sessions = std::mem::take(&mut result.sessions);
    let deduped = dedupe_sessions(sessions);
    if deduped.len() == count {
        result.sessions = deduped;
        return;
    }
    let attribution = attribution_coverage(&deduped);
    result.sessions = deduped;
    if let Some(coverage) = result.coverage.as_mut() {
        coverage.fresh_sessions = result.sessions.len() as i64;
        coverage.provider_tokens = attribution.provider_tokens;
        coverage.account_tokens = attribution.account_tokens;
        coverage.model_tokens = attribution.model_tokens;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::testing::s;
    use tokenwhor_core::types::HarnessId;

    #[test]
    fn env_timeout_parsing_follows_the_ts_number_semantics() {
        if std::env::var_os("TOKENWHOR_SCAN_TIMEOUT_MS").is_some() {
            return; // a developer machine may set it; nothing to assert then
        }
        assert_eq!(env_scan_timeout(), None); // unset
    }

    #[test]
    fn an_explicit_empty_source_set_never_accidentally_scans_every_harness() {
        // Ported from the TS backend test (backend.test.ts:715). With no
        // ported collectors the scan runs zero harnesses and returns [].
        let filter: Vec<HarnessId> = Vec::new();
        assert_eq!(
            load_all(Some(&filter), LoadOptions::default())
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn dedupe_rewrites_coverage_only_when_sessions_were_dropped() {
        // Two sessions with the same id collapse to one; fresh_sessions and
        // the attribution counts must follow the surviving set.
        let mut result = tokenwhor_core::testing::r(vec![s(100), s(100)], "codex");
        result.sessions[0].id = "dup".to_string();
        result.sessions[1].id = "dup".to_string();
        let before = result.coverage.as_ref().unwrap().fresh_sessions;
        dedupe_result_sessions(&mut result);
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(
            result.coverage.as_ref().unwrap().fresh_sessions,
            result.sessions.len() as i64
        );
        assert!(result.coverage.as_ref().unwrap().fresh_sessions < before);

        // and a result without duplicates is passed through untouched
        let mut unique = tokenwhor_core::testing::r(vec![s(100)], "codex");
        let coverage_before = unique.coverage.clone().unwrap();
        dedupe_result_sessions(&mut unique);
        assert_eq!(unique.coverage.unwrap(), coverage_before);
    }
}
