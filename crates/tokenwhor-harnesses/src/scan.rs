//! Ported 1:1 from the TS repo's `packages/harnesses/src/scan.ts`.
//!
//! Process isolation survives collector panics and interrupts synchronous
//! I/O: each collector runs as `tokenwhor-rs --collect <id>` child printing
//! one JSON envelope to stdout, and the parent SIGKILLs it past the
//! per-harness deadline.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokenwhor_core::normalize::normalize_result;
use tokenwhor_core::types::{CoverageStatus, HarnessCoverage, HarnessResult, ProviderInfo};

use crate::providers::registry::Provider;

/// 15s per harness (TS `DEFAULT_SCAN_TIMEOUT`, scan.ts:7).
pub const DEFAULT_SCAN_TIMEOUT: u64 = 15_000;

/// Bounded parallelism width (TS `Math.min(4, providers.length)`, scan.ts:52):
/// do not open every harness's databases and file trees at once.
pub const SCAN_PARALLELISM: usize = 4;

/// The child command to spawn. The default self-execs this binary as
/// `tokenwhor-rs --collect <id>` (`process.execPath` + collector.ts in TS);
/// tests inject stand-ins the way TS's `collectorUrl` parameter does.
#[derive(Debug, Clone)]
pub struct CollectorCmd {
    pub program: String,
    pub args: Vec<String>,
}

impl CollectorCmd {
    /// `current_exe --collect <id>` — the production collector hook. `None`
    /// when the executable path cannot be determined (the spawn would have
    /// nothing to run; the TS `process.execPath` is always known).
    pub fn default_for(harness_id: &str) -> Option<CollectorCmd> {
        let program = std::env::current_exe().ok()?;
        Some(CollectorCmd {
            program: program.to_string_lossy().into_owned(),
            args: vec!["--collect".to_string(), harness_id.to_string()],
        })
    }
}

/// The child's stdout envelope (TS collector.ts:5-9).
#[derive(Deserialize)]
struct Envelope {
    result: Option<HarnessResult>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// A per-harness failure result (TS `failure`, scan.ts:22). Timeout failures
/// carry a zeroed `timeout` coverage so the status survives normalization;
/// every other failure gets its status computed by `normalize_result`.
fn failure(provider: &ProviderInfo, message: &str, timeout: bool) -> HarnessResult {
    HarnessResult {
        id: provider.id.clone(),
        name: provider.name.clone(),
        data_path: provider.data_path.clone(),
        installed: std::path::Path::new(&provider.data_path).exists(),
        sessions: Vec::new(),
        error: Some(message.to_string()),
        coverage: if timeout {
            Some(HarnessCoverage {
                status: CoverageStatus::Timeout,
                scanned_at: now_ms(),
                fresh_sessions: 0,
                retained_sessions: 0,
                skipped_records: 0,
                provider_tokens: 0,
                account_tokens: 0,
                model_tokens: 0,
                last_observed_at: None,
                history_error: None,
            })
        } else {
            None
        },
        quotas: None,
    }
}

/// Resolve one harness, isolated in a child process (TS `collectHarness`,
/// scan.ts:11). Only an invalid timeout is a caller error; a crashing,
/// stalling, or unreachable collector is a per-harness failure result.
pub fn collect_harness(provider: &Provider, timeout_ms: u64) -> Result<HarnessResult, String> {
    let cmd = CollectorCmd::default_for(provider.info.id.as_str());
    match cmd {
        Some(cmd) => collect_harness_with(provider, timeout_ms, cmd),
        // process.execPath was unresolvable — TS cannot represent this; the
        // closest branch is the spawn failure.
        None => Ok(normalize_result(
            failure(
                &provider.info,
                "Harness collector process could not start",
                false,
            ),
            &provider.info,
        )),
    }
}

/// [`collect_harness`] with an explicit child command (the TS `collectorUrl`
/// injection point, scan.ts:13).
pub fn collect_harness_with(
    provider: &Provider,
    timeout_ms: u64,
    cmd: CollectorCmd,
) -> Result<HarnessResult, String> {
    if timeout_ms == 0 {
        return Err("Scan timeout must be positive".to_string());
    }
    let mut child = match Command::new(&cmd.program)
        .args(&cmd.args)
        .env("TOKENWHOR_COLLECT_PATH", &provider.info.data_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => {
            return Ok(normalize_result(
                failure(
                    &provider.info,
                    "Harness collector process could not start",
                    false,
                ),
                &provider.info,
            ));
        }
    };

    // Drain stdout on a side thread so the deadline can fire while the child
    // is mid-write; invalid UTF-8 is replaced lossily, like Response.text().
    let mut stdout = child.stdout.take().expect("stdout piped above");
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    // TS waits for BOTH the full stdout and the exit (`Promise.all([output,
    // spawned.exited])`) with the timer racing both: success requires a
    // complete envelope AND exit 0 before the deadline. A child that writes
    // its output and then hangs still misses the deadline.
    let output = match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(bytes) => {
            let mut exited_cleanly = None;
            while exited_cleanly.is_none() {
                if Instant::now() >= deadline {
                    break;
                }
                match child.try_wait() {
                    Ok(Some(status)) => exited_cleanly = Some(status.success()),
                    Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                    Err(_) => exited_cleanly = Some(false),
                }
            }
            match exited_cleanly {
                Some(true) => bytes,
                // exited, but not cleanly (non-zero code or signal)
                Some(false) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(normalize_result(
                        failure(&provider.info, "Harness collector process failed", false),
                        &provider.info,
                    ));
                }
                // deadline passed waiting for the exit the envelope promised
                None => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(normalize_result(
                        failure(
                            &provider.info,
                            &format!("Scan exceeded {timeout_ms}ms"),
                            true,
                        ),
                        &provider.info,
                    ));
                }
            }
        }
        Err(_) => {
            // Deadline passed (or the reader died): SIGKILL, exactly like the
            // TS timer's `child.kill('SIGKILL')`.
            let _ = child.kill();
            let _ = child.wait();
            return Ok(normalize_result(
                failure(
                    &provider.info,
                    &format!("Scan exceeded {timeout_ms}ms"),
                    true,
                ),
                &provider.info,
            ));
        }
    };
    drop(reader.join());

    let text = String::from_utf8_lossy(&output);
    let raw: Envelope = match serde_json::from_str(&text) {
        Ok(envelope) => envelope,
        Err(_) => {
            return Ok(normalize_result(
                failure(&provider.info, "Invalid harness collector result", false),
                &provider.info,
            ));
        }
    };
    let result = raw
        .result
        .unwrap_or_else(|| failure(&provider.info, "Invalid harness collector result", false));
    Ok(normalize_result(result, &provider.info))
}

/// Scan every provider, preserving input order, with bounded parallelism
/// (TS `scanHarnesses`, scan.ts:38).
pub fn scan_harnesses(
    providers: &[Provider],
    timeout_ms: u64,
) -> Result<Vec<HarnessResult>, String> {
    if providers.is_empty() {
        return Ok(Vec::new());
    }
    let results: std::sync::Mutex<Vec<Option<HarnessResult>>> =
        std::sync::Mutex::new((0..providers.len()).map(|_| None).collect());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = SCAN_PARALLELISM.min(providers.len());
    let first_error = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| -> Result<(), String> {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if i >= providers.len() {
                            break;
                        }
                        let result = collect_harness(&providers[i], timeout_ms)?;
                        if let Ok(mut slots) = results.lock() {
                            slots[i] = Some(result);
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| match h.join() {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e),
                Err(_) => Some("scan worker panicked".to_string()),
            })
            .next()
    });
    if let Some(err) = first_error {
        return Err(err);
    }
    Ok(results
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .into_iter()
        .map(|r| r.expect("every provider slot filled"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::registry::Provider;

    fn p(id: &str) -> Provider {
        Provider::new(id, id, String::new())
    }

    #[cfg(unix)]
    fn sh(script: &str) -> CollectorCmd {
        CollectorCmd {
            program: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), script.to_string()],
        }
    }

    #[cfg(unix)]
    /// `sh -c '<script with $1>' <envelope>`: the envelope travels as a
    /// positional argument so no shell quoting ever mangles the JSON.
    fn sh_with(script: &str, arg: &str) -> CollectorCmd {
        CollectorCmd {
            program: "/bin/sh".to_string(),
            args: vec![
                "-c".to_string(),
                script.to_string(),
                "envelope".to_string(),
                arg.to_string(),
            ],
        }
    }

    #[cfg(unix)]
    fn print_envelope() -> CollectorCmd {
        sh_with("printf '%s' \"$1\"", &healthy_envelope())
    }

    #[cfg(unix)]
    fn healthy_envelope() -> String {
        // The TS fixture collector's healthy branch (collector-process.ts).
        r#"{"result":{"id":"droid","name":"Fixture","installed":true,"dataPath":"","sessions":[{"id":"healthy","harness":"droid","name":"","project":"","model":"m","startedAt":1,"lastActiveAt":1,"tokens":{"input":10,"output":0,"cacheRead":0,"cacheWrite":0,"reasoning":0},"costUsd":null,"costSource":"unknown","models":[]}],"coverage":null,"quotas":null}}"#.to_string()
    }

    #[cfg(unix)]
    #[test]
    fn hard_deadline_kills_a_hung_collector_while_siblings_succeed() {
        // Ported from the TS backend test (backend.test.ts:692). /bin/sleep
        // stands in for the fixture's synchronous busy-loop child.
        let start = Instant::now();
        let hung = collect_harness_with(&p("codex"), 150, sh("exec sleep 30")).unwrap();
        let healthy = collect_harness_with(&p("droid"), 5_000, print_envelope()).unwrap();
        assert_eq!(
            hung.coverage.as_ref().unwrap().status,
            CoverageStatus::Timeout
        );
        assert!(hung.error.as_deref().unwrap().contains("150ms"));
        assert_eq!(hung.sessions.len(), 0);
        assert_eq!(healthy.sessions.len(), 1);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn a_child_that_prints_then_hangs_still_misses_the_deadline() {
        // stdout is complete but exit never comes: TS `Promise.all([output,
        // exited])` must not resolve, and neither may this port block on
        // `wait()` past the deadline.
        let start = Instant::now();
        let result = collect_harness_with(
            &p("codex"),
            150,
            sh_with(
                "printf '%s' \"$1\"; exec 1>&-; exec sleep 30",
                &healthy_envelope(),
            ),
        )
        .unwrap();
        assert_eq!(
            result.coverage.as_ref().unwrap().status,
            CoverageStatus::Timeout
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn collector_crashes_and_malformed_responses_fail_per_harness() {
        // Ported from the TS backend test (backend.test.ts:703).
        let crashed = collect_harness_with(&p("pi"), 5_000, sh("exit 7")).unwrap();
        let malformed =
            collect_harness_with(&p("claude"), 5_000, sh("printf 'malformed response'")).unwrap();
        let killed = collect_harness_with(&p("goose"), 5_000, sh("kill -9 $$")).unwrap();
        for result in [&crashed, &malformed, &killed] {
            assert!(result.error.is_some());
            assert_eq!(result.sessions.len(), 0);
        }
        assert_eq!(
            crashed.error.as_deref(),
            Some("Harness collector process failed")
        );
        assert_eq!(
            malformed.error.as_deref(),
            Some("Invalid harness collector result")
        );
        // an empty-but-valid envelope has no result: invalid, not success
        let missing = collect_harness_with(&p("amp"), 5_000, sh("printf '{}'")).unwrap();
        assert_eq!(
            missing.error.as_deref(),
            Some("Invalid harness collector result")
        );
    }

    #[test]
    fn a_missing_program_and_an_invalid_timeout_are_distinct_failures() {
        let unspawnable = collect_harness_with(
            &p("grok"),
            5_000,
            CollectorCmd {
                program: "/no/such/collector".to_string(),
                args: vec![],
            },
        )
        .unwrap();
        assert_eq!(
            unspawnable.error.as_deref(),
            Some("Harness collector process could not start")
        );
        assert_eq!(
            collect_harness(&p("grok"), 0),
            Err("Scan timeout must be positive".to_string())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_healthy_result_is_normalized_against_the_provider_identity() {
        // The envelope claims id 'droid'; the scan of provider 'zcode' must
        // rebind id/name to the registry entry (normalize_result).
        let provider = Provider::new("zcode", "ZCode", String::new());
        let result = collect_harness_with(&provider, 5_000, print_envelope()).unwrap();
        assert_eq!(result.id.as_str(), "zcode");
        assert_eq!(result.name, "ZCode");
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(result.sessions[0].tokens.input, 10);
        assert!(result.error.is_none());
    }

    #[test]
    fn scan_harnesses_preserves_order_and_fails_per_harness() {
        // Through the real self-exec path. In the unit-test binary the child
        // is the test harness, which does not answer with a collector
        // envelope — so every harness fails, CONTAINED to that harness, and
        // the results keep the provider order. The success path of this same
        // wiring runs against the actual binary in the cli integration tests.
        let providers: Vec<Provider> = (0..6).map(|i| p(&format!("h{i}"))).collect();
        let results = scan_harnesses(&providers, 10_000).unwrap();
        assert_eq!(results.len(), 6);
        for (i, result) in results.iter().enumerate() {
            assert_eq!(result.id.as_str(), format!("h{i}"));
            assert!(result.error.is_some());
            assert_eq!(result.sessions.len(), 0);
        }
        // invalid timeout propagates before any spawn (TS throws from
        // collectHarness through scanHarnesses)
        assert_eq!(
            scan_harnesses(&providers, 0),
            Err("Scan timeout must be positive".to_string())
        );
        assert_eq!(scan_harnesses(&[], 5_000).unwrap().len(), 0);
    }
}
