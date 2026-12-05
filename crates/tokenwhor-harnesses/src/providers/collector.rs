//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/collector.ts`.
//! This is the child half of the scan's subprocess isolation: the binary runs
//! itself as `tokenwhor-rs --collect <id>`, this resolves the id and prints
//! one JSON envelope to stdout.

use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};

use tokenwhor_core::types::HarnessResult;

use super::registry::find_provider;

fn emit(json: &str) {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = lock.write_all(json.as_bytes());
    let _ = lock.flush();
}

fn emit_error(message: &str) -> i32 {
    emit(&serde_json::to_string(&serde_json::json!({ "error": message })).unwrap());
    1
}

/// Resolve `<id>` and run its collector in-process (TS collector.ts:3-9).
/// Returns the child's exit code. A panicking or failing collector becomes
/// `{"error":"Harness collector failed"}` + exit 1, so the parent scan
/// reports that harness as failed without touching its siblings.
pub fn run(id: &str) -> i32 {
    let Some(mut provider) = find_provider(id) else {
        return emit_error("Unknown harness");
    };
    if let Ok(path) = std::env::var("TOKENWHOR_COLLECT_PATH") {
        provider.info.data_path = path;
    }
    let Some(collect) = provider.collect else {
        // The infra is ported; the 18 collectors land one per module. zcode is
        // registered so far — the rest report this until their port.
        return emit_error("Harness collector not yet ported");
    };
    let collected: Result<HarnessResult, String> =
        catch_unwind(AssertUnwindSafe(|| collect(&provider.info)))
            .unwrap_or_else(|_| Err("collector panicked".to_string()));
    match collected {
        Ok(result) => {
            emit(
                &serde_json::to_string(&serde_json::json!({ "result": result }))
                    .expect("HarnessResult is serializable"),
            );
            0
        }
        Err(_) => emit_error("Harness collector failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_harness_ids_are_reported_not_panicked() {
        // The envelope is the contract with the parent scan; assert via a
        // captured child process in the cli integration tests. Here: exit.
        assert_eq!(run("definitely-not-a-harness"), 1);
    }
}
