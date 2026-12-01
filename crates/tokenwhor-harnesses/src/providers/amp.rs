//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/amp.ts`.
//!
//! Amp — `~/.config/amp/threads/*.json` (flat, `.json` only): one thread file
//! per session, with a `usage_ledger` (or `usageLedger`) array correlating
//! token deltas to entries. Each ledger entry may carry its tokens under
//! `tokens`, `usage`, or inline on the entry itself (amp.ts:33).

use std::path::{Path, PathBuf};

use serde_json::Value;
use tokenwhor_core::types::{
    DayBasis, HarnessId, HarnessResult, ModelBasis, ProviderInfo, SessionUsage, empty_tokens,
};

use crate::attribution::{account_from_metadata, first_present, truthy, upstream_from_metadata};
use crate::providers::jsonl_agents::date_parse_ms;
use crate::usage_buckets::UsageBuckets;

/// amp.ts:17 — a finite number as-is, everything else 0 (no clamp at 0).
fn num(v: Option<&Value>) -> i64 {
    match v.and_then(Value::as_f64) {
        Some(f) if f.is_finite() => f as i64,
        _ => 0,
    }
}

/// `basename(path, '.json')` — only a trailing `.json` is stripped (the walk
/// only yields `.json` names, matching Node's suffix form).
fn basename_json(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    name.strip_suffix(".json").unwrap_or(&name).to_string()
}

/// TS `parseThread` (amp.ts:20-69): one thread file → at most one session.
/// An unparsable file is `None` — amp.ts has no skipped counter, so a bad
/// file is dropped silently.
fn parse_thread(path: &Path) -> Option<SessionUsage> {
    let bytes = std::fs::read(path).ok()?;
    // TS Bun.file(path).text() decodes UTF-8 lossily before JSON.parse.
    let j: Value = serde_json::from_slice(&bytes).ok()?;
    // TS `j.usage_ledger ?? j.usageLedger ?? []` (amp.ts:27).
    let ledger: &[Value] = first_present(&j, &["usage_ledger", "usageLedger"])
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut buckets = UsageBuckets::new();
    let mut saw = false;
    // TS `let model: string = j.model ?? ''` (amp.ts:30) — the '' default is
    // not nullish, which shapes every fallback below.
    let mut model = first_present(&j, &["model"])
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    for entry in ledger {
        // TS `entry.tokens ?? entry.usage ?? entry` (amp.ts:33) — an entry
        // without either field uses ITSELF as the usage object. (A bare
        // `null` entry would throw in TS and fail the whole load; the port
        // reads it as falsy and skips — no fixture writes one.)
        let u = entry
            .get("tokens")
            .filter(|v| !v.is_null())
            .or_else(|| entry.get("usage").filter(|v| !v.is_null()))
            .unwrap_or(entry);
        // TS `if (!u) continue` (amp.ts:34) — JS truthiness: `tokens: 0` is
        // not nullish so it WINS the chain and is then falsy → skipped.
        if !truthy(u) {
            continue;
        }
        saw = true;
        // TS `entry.model ?? model ?? 'unknown'` (amp.ts:36) — `??` skips
        // only null/undefined and model starts as `j.model ?? ''`, so the
        // 'unknown' branch is unreachable: a model-less entry keys on the
        // thread model, or on the empty string before any model is seen.
        // (A non-string entry.model falls through in the port; TS would
        // carry the raw value into the bucket key.)
        let m = first_present(entry, &["model"])
            .and_then(Value::as_str)
            .map_or_else(|| model.clone(), str::to_string);
        // TS `if (!model && entry.model) model = entry.model` (amp.ts:37) —
        // read AFTER this entry's own model was resolved.
        if model.is_empty()
            && let Some(s) = entry
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            model = s.to_string();
        }
        let mut b = empty_tokens();
        b.input += num(first_present(u, &["input", "input_tokens"]));
        b.output += num(first_present(u, &["output", "output_tokens"]));
        b.cache_read += num(first_present(
            u,
            &["cacheRead", "cache_read", "cache_read_input_tokens"],
        ));
        b.cache_write += num(first_present(
            u,
            &[
                "cacheWrite",
                "cache_creation",
                "cache_creation_input_tokens",
            ],
        ));
        b.reasoning += num(first_present(u, &["reasoning", "reasoning_tokens"]));
        // Entry-level metadata wins over thread-level (amp.ts:44-45); no
        // reported cost reaches the buckets, so pricing is estimated.
        let provider = upstream_from_metadata(entry).or_else(|| upstream_from_metadata(&j));
        let account =
            account_from_metadata("amp", entry).or_else(|| account_from_metadata("amp", &j));
        buckets.add(
            &m,
            provider.as_deref(),
            account,
            b,
            Some(date_parse_ms(first_present(entry, &["timestamp"]))),
            None,
        );
    }
    // TS `if (!saw) return null` (amp.ts:47) keys on ledger presence, not
    // bucket contents — an all-zero entry still yields a session.
    if !saw {
        return None;
    }

    let summary = buckets.summary();
    // A session account survives only when every model part agrees
    // (amp.ts:55); an empty model list also fails the size check.
    let accounts: std::collections::HashSet<Option<&str>> = summary
        .models
        .iter()
        .map(|m| m.account.as_ref().map(|a| a.id.as_str()))
        .collect();
    let session_account = if accounts.len() == 1 {
        summary.models.first().and_then(|m| m.account.clone())
    } else {
        None
    };
    // TS `Date.parse(j.created ?? j.createdAt ?? '') || 0` (amp.ts:51).
    let started_at = date_parse_ms(first_present(&j, &["created", "createdAt"]));
    // TS `model || models[0]?.model || 'unknown'` (amp.ts:59) — a TRUTHINESS
    // chain: an empty thread model falls to the first model part, and an
    // empty part name falls to 'unknown'.
    let model = if !model.is_empty() {
        model
    } else {
        summary
            .models
            .first()
            .map(|m| m.model.clone())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "unknown".to_string())
    };
    let day_basis = if summary.daily.is_some() {
        DayBasis::Request
    } else {
        DayBasis::Session
    };
    Some(SessionUsage {
        id: first_present(&j, &["id"])
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| basename_json(path)),
        harness: HarnessId::new("amp"),
        account: session_account,
        model_basis: Some(ModelBasis::Request),
        // TS `j.title ?? basename(path, '.json')` (amp.ts:57) — an empty
        // title is kept (?? skips only null/undefined).
        name: first_present(&j, &["title"])
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| basename_json(path)),
        project: first_present(&j, &["projectPath", "cwd"])
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        model,
        started_at,
        last_active_at: match date_parse_ms(first_present(&j, &["updated", "updatedAt"])) {
            0 => started_at,
            from_meta => from_meta,
        },
        tokens: summary.tokens,
        cost_usd: summary.cost_usd,
        cost_source: summary.cost_source,
        models: summary.models,
        daily: summary.daily,
        day_basis: Some(day_basis),
        reported: None,
    })
}

/// The TS `load()` (amp.ts:75-92) — the collect half. `THREADS_DIR` is the
/// registry probe path (`info.data_path`); only its immediate `.json` files
/// are threads, never recursed. An unparsable thread file costs nothing (no
/// skipped counter).
pub fn collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    let threads_dir = PathBuf::from(info.data_path.as_str());
    let mut result = HarnessResult {
        id: info.id.clone(),
        name: info.name.clone(),
        installed: threads_dir.exists(),
        data_path: info.data_path.clone(),
        sessions: Vec::new(),
        error: None,
        coverage: None,
        quotas: None,
    };
    if !result.installed {
        return Ok(result);
    }
    // TS readdir(THREADS_DIR) — a failure reaches the outer catch and becomes
    // the harness error (amp.ts:88-90). (Node's String(err) is engine
    // specific; the port uses a fixed message.)
    let Ok(entries) = std::fs::read_dir(&threads_dir).map(|rd| rd.collect::<Result<Vec<_>, _>>())
    else {
        result.error = Some("Amp threads directory could not be read".to_string());
        return Ok(result);
    };
    let Ok(mut entries) = entries else {
        result.error = Some("Amp threads directory could not be read".to_string());
        return Ok(result);
    };
    // TS yields readdir order; sorted names keep the session order
    // deterministic (the files.rs walk made the same choice).
    entries.sort_by_key(|e| e.file_name());
    let files: Vec<PathBuf> = entries
        .into_iter()
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .map(|e| threads_dir.join(e.file_name()))
        .filter(|p| p.to_string_lossy().ends_with(".json"))
        .collect();
    for file in &files {
        if let Some(session) = parse_thread(file) {
            result.sessions.push(session);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokenwhor_core::types::{CostSource, total_tokens};

    const TS: &str = "2026-10-25T12:00:00.000Z";
    const MODEL: &str = "gpt-5";

    fn ts_ms() -> i64 {
        chrono::DateTime::parse_from_rfc3339(TS)
            .unwrap()
            .timestamp_millis()
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tokenwhor-amp-test-{tag}-{}", std::process::id()));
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

    fn threads_info(root: &TempDir) -> ProviderInfo {
        ProviderInfo::new(
            "amp",
            "Amp",
            &root.0.join(".config/amp/threads").to_string_lossy(),
        )
    }

    fn thread(root: &TempDir, name: &str, value: Value) {
        let dir = root.0.join(".config/amp/threads");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), value.to_string()).unwrap();
    }

    #[test]
    fn collects_the_e2e_fixture_session() {
        // Ported from the TS "all 18 collectors" e2e row (backend.test.ts:871-874):
        // thread-level identity metadata, a camelCase created/updatedAt pair,
        // and a ledger entry with its own model and inline tokens.
        let root = TempDir::new("fixture");
        thread(
            &root,
            "s.json",
            json!({
                "id": "s",
                "account_id": "a",
                "provider": "gmi",
                "createdAt": TS,
                "updatedAt": TS,
                "usage_ledger": [
                    { "model": MODEL, "timestamp": TS, "tokens": { "input": 100 } },
                ],
            }),
        );
        let result = collect(&threads_info(&root)).unwrap();
        assert!(result.installed);
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 1);
        let s = &result.sessions[0];
        assert_eq!(s.id, "s");
        assert_eq!(s.name, "s", "no title: the name is the basename");
        assert_eq!(s.model, MODEL, "the entry model seeds the thread model");
        assert_eq!(s.tokens.input, 100);
        assert_eq!(s.models[0].provider.as_deref(), Some("gmi"));
        assert!(
            s.models[0].account.is_some(),
            "thread account backs the row"
        );
        assert_eq!(s.started_at, ts_ms());
        assert_eq!(s.last_active_at, ts_ms());
        assert_eq!(s.day_basis, Some(DayBasis::Request));
        assert_eq!(s.daily.as_ref().map(Vec::len), Some(1));
    }

    #[test]
    fn ledger_entries_use_tokens_then_usage_then_themselves() {
        // amp.ts:33 — the nullish chain ends with the entry itself; a falsy
        // chain winner (`tokens: 0`) is skipped by the truthiness gate.
        let root = TempDir::new("chain");
        thread(
            &root,
            "chain.json",
            json!({
                "id": "chain",
                "usage_ledger": [
                    { "timestamp": TS, "tokens": { "input": 10 } },
                    { "timestamp": TS, "usage": { "input": 20 } },
                    { "timestamp": TS, "input": 30 },
                    { "timestamp": TS, "tokens": 0 },
                ],
            }),
        );
        let result = collect(&threads_info(&root)).unwrap();
        assert_eq!(result.sessions.len(), 1);
        let s = &result.sessions[0];
        assert_eq!(total_tokens(&s.tokens), 60);
        assert_eq!(s.models.len(), 1, "all three shapes key on the same bucket");
        assert_eq!(
            s.models[0].model, "",
            "no model anywhere: the empty-string key"
        );
        assert_eq!(s.model, "unknown", "the truthiness chain ends at 'unknown'");
    }

    #[test]
    fn the_camel_case_ledger_key_works_too() {
        // amp.ts:27 — usage_ledger ?? usageLedger.
        let root = TempDir::new("camel");
        thread(
            &root,
            "camel.json",
            json!({
                "id": "camel",
                "usageLedger": [
                    { "timestamp": TS, "model": "m", "tokens": { "input": 5 } },
                ],
            }),
        );
        let result = collect(&threads_info(&root)).unwrap();
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(total_tokens(&result.sessions[0].tokens), 5);
    }

    #[test]
    fn entry_model_wins_and_the_thread_model_falls_back() {
        // amp.ts:36-37 — the entry model wins; a model-less entry keys on the
        // thread model, which entries seed when j.model is absent (so both
        // entries collapse into one bucket), but stays distinct when j.model
        // presets it.
        let root = TempDir::new("models");
        thread(
            &root,
            "seeded.json",
            json!({
                "id": "seeded",
                "usage_ledger": [
                    { "timestamp": TS, "model": "entry-model", "tokens": { "input": 10 } },
                    { "timestamp": TS, "tokens": { "input": 20 } },
                ],
            }),
        );
        thread(
            &root,
            "preset.json",
            json!({
                "id": "preset",
                "model": "thread-model",
                "usage_ledger": [
                    { "timestamp": TS, "model": "entry-model", "tokens": { "input": 10 } },
                    { "timestamp": TS, "tokens": { "input": 20 } },
                ],
            }),
        );
        let result = collect(&threads_info(&root)).unwrap();
        let by_id = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        let seeded = by_id("seeded");
        assert_eq!(
            seeded.models.len(),
            1,
            "the seeded thread model merges the entries"
        );
        assert_eq!(seeded.models[0].model, "entry-model");
        assert_eq!(total_tokens(&seeded.tokens), 30);
        assert_eq!(seeded.model, "entry-model");
        let preset = by_id("preset");
        assert_eq!(
            preset.models.len(),
            2,
            "the preset thread model stays distinct"
        );
        assert!(preset.models.iter().any(|m| m.model == "entry-model"));
        assert!(preset.models.iter().any(|m| m.model == "thread-model"));
        assert_eq!(
            preset.model, "thread-model",
            "the truthiness chain keeps j.model"
        );
    }

    #[test]
    fn entry_metadata_beats_thread_metadata() {
        // amp.ts:44-45 — provider/account come from the entry first, then the
        // thread file.
        let root = TempDir::new("metadata");
        thread(
            &root,
            "meta.json",
            json!({
                "id": "meta",
                "provider": "gmi",
                "account_id": "thread-account",
                "usage_ledger": [
                    { "timestamp": TS, "model": "m", "provider": "openai", "account_id": "entry-account", "tokens": { "input": 10 } },
                    { "timestamp": TS, "model": "m", "tokens": { "input": 20 } },
                ],
            }),
        );
        let result = collect(&threads_info(&root)).unwrap();
        let s = &result.sessions[0];
        assert_eq!(s.models.len(), 2, "the attribution pairs stay distinct");
        let entry_row = s
            .models
            .iter()
            .find(|m| m.provider.as_deref() == Some("openai"))
            .expect("entry-attributed row");
        let entry_expected =
            account_from_metadata("amp", &json!({ "account_id": "entry-account" })).unwrap();
        assert_eq!(entry_row.account.as_ref(), Some(&entry_expected));
        let thread_row = s
            .models
            .iter()
            .find(|m| m.provider.as_deref() == Some("gmi"))
            .expect("thread-attributed row");
        let thread_expected =
            account_from_metadata("amp", &json!({ "account_id": "thread-account" })).unwrap();
        assert_eq!(thread_row.account.as_ref(), Some(&thread_expected));
    }

    #[test]
    fn timestamps_fall_back_to_file_metadata_then_started_at() {
        // amp.ts:51,61 — startedAt from created/createdAt; lastActiveAt from
        // updated/updatedAt and then the (fallback-equipped) startedAt.
        let root = TempDir::new("ts");
        let iso = "2026-10-24T08:00:00.000Z";
        let expected = chrono::DateTime::parse_from_rfc3339(iso)
            .unwrap()
            .timestamp_millis();
        thread(
            &root,
            "both.json",
            json!({
                "id": "both", "created": iso, "updated": TS,
                "usage_ledger": [{ "model": "m", "tokens": { "input": 1 } }],
            }),
        );
        thread(
            &root,
            "created-only.json",
            json!({
                "id": "created-only", "created": iso,
                "usage_ledger": [{ "model": "m", "tokens": { "input": 1 } }],
            }),
        );
        thread(
            &root,
            "neither.json",
            json!({
                "id": "neither",
                "usage_ledger": [{ "model": "m", "tokens": { "input": 1 } }],
            }),
        );
        let result = collect(&threads_info(&root)).unwrap();
        let by_id = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        let both = by_id("both");
        assert_eq!(both.started_at, expected);
        assert_eq!(both.last_active_at, ts_ms());
        assert_eq!(
            both.day_basis,
            Some(DayBasis::Session),
            "no ledger timestamps"
        );
        let created_only = by_id("created-only");
        assert_eq!(created_only.started_at, expected);
        assert_eq!(created_only.last_active_at, expected);
        let neither = by_id("neither");
        assert_eq!(neither.started_at, 0);
        assert_eq!(neither.last_active_at, 0);
    }

    #[test]
    fn unparsable_thread_files_are_dropped_silently() {
        // amp.ts:24-26 — parseThread returns null on a read or JSON error,
        // and amp.ts has no skipped counter, so no error surfaces.
        let root = TempDir::new("bad-json");
        thread(&root, "bad.json", json!("not even an object"));
        std::fs::write(root.0.join(".config/amp/threads/broken.json"), "not json").unwrap();
        thread(
            &root,
            "good.json",
            json!({
                "id": "good",
                "usage_ledger": [{ "timestamp": TS, "model": "m", "tokens": { "input": 10 } }],
            }),
        );
        let result = collect(&threads_info(&root)).unwrap();
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(result.sessions[0].id, "good");
    }

    #[test]
    fn a_missing_threads_dir_reports_uninstalled_and_non_json_files_are_ignored() {
        // amp.ts:83 — the early return happens before the readdir; amp.ts:85
        // keeps only `.json` files.
        let root = TempDir::new("missing");
        let result = collect(&ProviderInfo::new(
            "amp",
            "Amp",
            &root.0.join("absent/threads").to_string_lossy(),
        ))
        .unwrap();
        assert!(!result.installed);
        assert!(result.error.is_none());
        assert!(result.sessions.is_empty());

        std::fs::create_dir_all(root.0.join(".config/amp/threads")).unwrap();
        std::fs::write(root.0.join(".config/amp/threads/notes.txt"), "nope").unwrap();
        std::fs::write(root.0.join(".config/amp/threads/sub.json"), "{}").unwrap();
        let bare = collect(&threads_info(&root)).unwrap();
        assert!(bare.installed);
        assert!(bare.error.is_none());
        assert!(bare.sessions.is_empty());
    }

    #[test]
    fn a_seen_but_zero_token_entry_still_yields_the_session() {
        // amp.ts:47 gates on ledger presence (`saw`), not bucket contents:
        // an all-zero entry yields a session with NO model parts, and the
        // truthiness model chain ends at 'unknown'.
        let root = TempDir::new("zero");
        thread(
            &root,
            "zero.json",
            json!({
                "id": "zero",
                "usage_ledger": [{ "model": "m", "tokens": { "input": 0 } }],
            }),
        );
        let result = collect(&threads_info(&root)).unwrap();
        assert_eq!(result.sessions.len(), 1);
        let s = &result.sessions[0];
        assert!(s.models.is_empty());
        assert_eq!(total_tokens(&s.tokens), 0);
        // the entry model still seeds the thread model even though the zero
        // delta never reaches the buckets
        assert_eq!(s.model, "m");
        assert!(s.account.is_none());
        assert_eq!(s.day_basis, Some(DayBasis::Session));
        assert!(s.daily.is_none());
    }

    #[test]
    fn cache_and_reasoning_keys_resolve_and_costs_stay_estimated() {
        // amp.ts:41-45 — the snake_case cache aliases and reasoning keys; no
        // reported cost flows into the buckets.
        let root = TempDir::new("keys");
        thread(
            &root,
            "keys.json",
            json!({
                "id": "keys",
                "usage_ledger": [
                    { "timestamp": TS, "model": MODEL, "provider": "gmi", "usage": {
                        "input": 150, "output": 20, "cache_read": 7, "cache_creation": 3, "reasoning_tokens": 5,
                    } },
                ],
            }),
        );
        let result = collect(&threads_info(&root)).unwrap();
        let s = &result.sessions[0];
        assert_eq!(s.tokens.input, 150);
        assert_eq!(s.tokens.output, 20);
        assert_eq!(s.tokens.cache_read, 7);
        assert_eq!(s.tokens.cache_write, 3);
        assert_eq!(s.tokens.reasoning, 5);
        assert_eq!(s.models[0].cost_source, CostSource::Estimated);
    }
}
