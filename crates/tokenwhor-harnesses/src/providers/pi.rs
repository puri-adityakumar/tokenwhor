//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/pi.ts`.
//!
//! Pi — `~/.pi/agent` (env `PI_AGENT_DIR`), whose `sessions/` subdir holds
//! the JSONL logs. Tiny by design: the whole collector is a `makeJsonlProvider`
//! call (pi.ts:6-12), so this module delegates to the shared
//! [`crate::providers::jsonl_agents`] collect half with pi's extractor and its
//! split probe paths — `installedPath` is the agent ROOT while the walk
//! targets `sessions/` (pi.ts:7).

use std::path::Path;

use serde_json::Value;
use tokenwhor_core::types::{HarnessResult, ProviderInfo};

use crate::attribution::truthy;
use crate::providers::jsonl_agents::{Extracted, collect_jsonl};

/// pi.ts:8-11 — `j.usage ?? j.message?.usage`, then the truthiness gate, with
/// `model: j.model ?? j.message?.model` (undefined flows through, and the
/// parse loop's `got.model || model` falls back to the line-level model).
fn extract_pi(j: &Value) -> Option<Extracted> {
    let usage = j.get("usage").filter(|v| !v.is_null()).or_else(|| {
        j.get("message")
            .and_then(|m| m.get("usage"))
            .filter(|v| !v.is_null())
    })?;
    truthy(usage).then(|| Extracted {
        usage: usage.clone(),
        model: j
            .get("model")
            .filter(|v| !v.is_null())
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                j.get("message")
                    .and_then(|m| m.get("model"))
                    .filter(|v| !v.is_null())
                    .and_then(Value::as_str)
                    .map(str::to_string)
            }),
    })
}

/// The collector registered in [`super::registry`] — the TS `piProvider`'s
/// `load()` (pi.ts:6-12). The registry probe path is the SESSIONS dir
/// (`<PI_DIR>/sessions`, pi.ts:7); `installed` probes the agent root
/// (`existsSync(opts.installedPath ?? opts.dir)` with installedPath = PI_DIR).
pub fn pi_collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    // TS installedPath = PI_DIR = the sessions dir's parent (pi.ts:5-7).
    let installed_path = Path::new(info.data_path.as_str())
        .parent()
        .map(Path::to_path_buf);
    collect_jsonl(info, installed_path.as_deref(), extract_pi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
    use tokenwhor_core::types::{DayBasis, HarnessId, ModelBasis, total_tokens};

    const TS: &str = "2026-10-25T12:00:00.000Z";
    const MODEL: &str = "gpt-5";

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tokenwhor-pi-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `<root>/.pi/agent` with `sessions/` created; returns the sessions dir,
    /// which is the registry probe path.
    fn agent_dir(root: &TempDir) -> PathBuf {
        let sessions = root.0.join(".pi/agent/sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        sessions
    }

    fn info_for(sessions_dir: &Path) -> ProviderInfo {
        ProviderInfo::new("pi", "Pi", &sessions_dir.to_string_lossy())
    }

    fn write_log(sessions_dir: &Path, name: &str, rows: &[Value]) {
        // one JSON string per line, the TS `jsonl()` helper (backend.test.ts:43)
        let text = rows
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(sessions_dir.join(name), format!("{text}\n")).unwrap();
    }

    #[test]
    fn collects_the_e2e_fixture_session() {
        // Ported from the TS "all 18 collectors" e2e row (backend.test.ts:870):
        // top-level usage/model/provider/account on one JSONL line.
        let root = TempDir::new("fixture");
        let sessions = agent_dir(&root);
        write_log(
            &sessions,
            "s.jsonl",
            &[json!({
                "timestamp": TS, "account_id": "a", "provider": "gmi",
                "model": MODEL, "usage": { "input_tokens": 100 },
            })],
        );

        let result = pi_collect(&info_for(&sessions)).unwrap();
        assert!(result.installed, "the agent root exists");
        assert_eq!(
            result.data_path,
            sessions.to_string_lossy(),
            "the probe path is the sessions dir"
        );
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 1);
        let s = &result.sessions[0];
        assert_eq!(s.id, "s", "relative path minus the extension");
        assert_eq!(s.harness.as_str(), "pi");
        assert_eq!(s.model, MODEL);
        assert_eq!(s.tokens.input, 100);
        assert_eq!(s.models[0].provider.as_deref(), Some("gmi"));
        assert!(s.models[0].account.is_some());
        assert_eq!(s.model_basis, Some(ModelBasis::Request));
        assert_eq!(s.day_basis, Some(DayBasis::Request));
    }

    #[test]
    fn installed_probes_the_agent_root_even_without_sessions() {
        // pi.ts:5-7 — installedPath is the agent root while the walk targets
        // sessions/: a root without a sessions dir is installed but empty.
        let root = TempDir::new("root-only");
        std::fs::create_dir_all(root.0.join(".pi/agent")).unwrap();
        let result = pi_collect(&info_for(&root.0.join(".pi/agent/sessions"))).unwrap();
        assert!(result.installed, "the agent root exists");
        assert!(result.error.is_none());
        assert!(result.sessions.is_empty());

        // and neither existing: uninstalled
        let absent = TempDir::new("absent");
        let result = pi_collect(&info_for(&absent.0.join(".pi/agent/sessions"))).unwrap();
        assert!(!result.installed);
        assert!(result.sessions.is_empty());
    }

    #[test]
    fn message_usage_and_model_are_fallbacks_for_the_top_level() {
        // pi.ts:9-10 — usage ?? message.usage and model ?? message.model.
        let root = TempDir::new("fallback");
        let sessions = agent_dir(&root);
        write_log(
            &sessions,
            "wrapped.jsonl",
            &[json!({
                "timestamp": TS,
                "message": { "model": MODEL, "usage": { "input_tokens": 10 } },
            })],
        );

        let result = pi_collect(&info_for(&sessions)).unwrap();
        assert_eq!(result.sessions.len(), 1);
        let s = &result.sessions[0];
        assert_eq!(s.id, "wrapped");
        assert_eq!(s.model, MODEL);
        assert_eq!(total_tokens(&s.tokens), 10);
    }

    #[test]
    fn a_falsy_usage_is_skipped_and_empty_logs_yield_nothing() {
        // pi.ts:10 — the truthiness gate: a null/zero usage (even via
        // message.usage) never marks a session; a log without any usage row
        // yields no session at all.
        let root = TempDir::new("gates");
        let sessions = agent_dir(&root);
        write_log(
            &sessions,
            "zero.jsonl",
            &[
                json!({ "timestamp": TS, "usage": 0 }),
                json!({ "timestamp": TS, "message": { "usage": null } }),
            ],
        );
        write_log(
            &sessions,
            "empty.jsonl",
            &[json!({ "timestamp": TS, "model": "m" })],
        );

        let result = pi_collect(&info_for(&sessions)).unwrap();
        assert!(result.error.is_none());
        assert!(result.sessions.is_empty());
    }

    #[test]
    fn provider_model_account_splits_hold_for_pi() {
        // The TS loop case (backend.test.ts:593-602) runs the same rows for
        // pi; the collect-level split follows from the shared parse.
        let root = TempDir::new("splits");
        let sessions = agent_dir(&root);
        write_log(
            &sessions,
            "splits.jsonl",
            &[
                json!({ "timestamp": TS, "provider": "gmi", "account_id": "a", "model": "m", "usage": { "input_tokens": 100 } }),
                json!({ "timestamp": TS, "provider": "openai", "account_id": "b", "model": "m", "usage": { "input_tokens": 50 } }),
            ],
        );

        let result = pi_collect(&info_for(&sessions)).unwrap();
        let s = &result.sessions[0];
        assert_eq!(s.models.len(), 2);
        assert_eq!(total_tokens(&s.tokens), 150);
        assert!(
            s.account.is_none(),
            "two distinct accounts: no session account"
        );
        assert_eq!(s.harness, HarnessId::new("pi"));
    }
}
