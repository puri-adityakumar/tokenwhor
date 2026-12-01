//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/cline.ts`.
//!
//! Cline — `~/.cline/data/sessions/<id>/<id>.json` (meta) plus
//! `<id>.messages.json` (one per-session directory). Each message carries a
//! per-request DELTA in `metrics` (accumulated into the model bucket, with
//! only the delta reaching the day buckets — cline.ts:77-80), attribution via
//! `modelInfo.provider` over the meta fallbacks, and a REPORTED cost in
//! `metrics.cost` that is preferred over estimation (cline.ts:87).

use std::path::{Path, PathBuf};

use serde_json::Value;
use tokenwhor_core::types::{
    DayBasis, HarnessId, HarnessResult, ModelBasis, ProviderInfo, SessionUsage, empty_tokens,
};

use crate::attribution::{account_from_metadata, truthy, upstream_from_metadata};
use crate::files::map_files;
use crate::providers::jsonl_agents::parse_iso_like;
use crate::usage_buckets::UsageBuckets;

/// cline.ts:14 — a finite number as-is, everything else 0 (no clamp at 0;
/// only the usage-buckets layer decides what a negative would mean).
fn num(v: Option<&Value>) -> i64 {
    match v.and_then(Value::as_f64) {
        Some(f) if f.is_finite() => f as i64,
        _ => 0,
    }
}

/// cline.ts:25-32 — epoch ms from a value that may be a number, an ISO
/// string, or absent: cline's `meta.started_at` is an ISO *string*, so
/// passing it through as a number produced NaN spans (the bug the helper
/// fixed). A number is kept as-is (no clamp); an unparsable string is 0.
fn to_ms(v: Option<&Value>) -> i64 {
    match v {
        Some(v) if v.is_number() => v.as_f64().filter(|f| f.is_finite()).unwrap_or(0.0) as i64,
        Some(Value::String(s)) => parse_iso_like(s).unwrap_or(0),
        _ => 0,
    }
}

/// `basename(dir)` — the session id doubles as the file-stem of the two
/// files inside the directory (cline.ts:50).
fn basename(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The first value of the TS `a ?? b ?? c` chains (cline.ts:75-76,94,103)
/// that is present, non-null and a string: `??` skips only null/undefined,
/// so an empty string IS picked (it keys a distinct model bucket rather than
/// falling through). (The TS would carry a raw non-string into the field;
/// the port falls through instead — no fixture writes one.)
fn chain_str<'a>(values: &[Option<&'a Value>]) -> Option<&'a str> {
    values
        .iter()
        .flatten()
        .filter(|v| !v.is_null())
        .find_map(|v| v.as_str())
}

/// TS `parseClineSession` (cline.ts:49-113): one session directory → at most
/// one session. `Err(())` is the cline.ts:58 throw
/// ('Cline session could not be read') — both files must read and parse.
/// The unit error is deliberate: the caller only counts skipped sessions.
#[allow(clippy::result_unit_err)]
pub fn parse_cline_session(dir: &Path) -> Result<Option<SessionUsage>, ()> {
    let id = basename(dir);
    // cline.ts:53-59 — a missing or unparsable meta/messages file fails the
    // whole session (the caller counts one skipped session).
    let read_json = |name: String| -> Result<Value, ()> {
        let bytes = std::fs::read(dir.join(name)).map_err(|_| ())?;
        serde_json::from_slice(&bytes).map_err(|_| ())
    };
    let meta = read_json(format!("{id}.json"))?;
    let raw_messages = read_json(format!("{id}.messages.json"))?;
    // TS `messages = Array.isArray(m) ? m : m.messages ?? []` (cline.ts:56) —
    // the file may be a bare array or wrap one. (A non-array object without a
    // messages array would be non-iterable in TS and throw; the port reads it
    // as empty — no fixture writes one.)
    let messages: &[Value] = match &raw_messages {
        Value::Array(items) => items,
        other => other
            .get("messages")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
    };

    let mut buckets = UsageBuckets::new();
    let mut started_at = 0i64;
    let mut last_active_at = 0i64;
    let mut saw = false;

    for msg in messages {
        let msg_ts = to_ms(msg.get("ts"));
        if msg_ts != 0 {
            if started_at == 0 || msg_ts < started_at {
                started_at = msg_ts;
            }
            if msg_ts > last_active_at {
                last_active_at = msg_ts;
            }
        }
        let Some(metrics) = msg.get("metrics") else {
            continue;
        };
        // TS `if (!metrics) continue` (cline.ts:73) — JS truthiness: an
        // empty metrics object still marks the session as seen.
        if !truthy(metrics) {
            continue;
        }
        saw = true;
        // TS `msg.modelInfo?.id ?? meta.metadata?.model ?? meta.model ?? 'unknown'`
        // (cline.ts:75).
        let model = chain_str(&[
            msg.get("modelInfo").and_then(|mi| mi.get("id")),
            meta.get("metadata").and_then(|md| md.get("model")),
            meta.get("model"),
        ])
        .map_or_else(|| "unknown".to_string(), str::to_string);
        // TS `msg.modelInfo?.provider ?? meta.metadata?.provider ?? meta.provider`
        // (cline.ts:76), fed to upstreamFromMetadata as `{ provider: prov }`
        // (cline.ts:87) — an absent prov is a null field, which the lookup
        // chain skips like undefined.
        let prov = chain_str(&[
            msg.get("modelInfo").and_then(|mi| mi.get("provider")),
            meta.get("metadata").and_then(|md| md.get("provider")),
            meta.get("provider"),
        ]);
        let prov_meta = serde_json::json!({
            "provider": prov.map(Value::from).unwrap_or(Value::Null)
        });
        let provider = upstream_from_metadata(&prov_meta);
        // Per-message DELTA. `metrics` is a delta, so it accumulates into the
        // model bucket, but the DAY buckets get the delta itself — passing
        // the running bucket re-adds every prior message and inflates day
        // totals quadratically (cline.ts:77-80).
        let mut delta = empty_tokens();
        delta.input = num(metrics.get("inputTokens"));
        delta.output = num(metrics.get("outputTokens"));
        delta.cache_read = num(metrics.get("cacheReadTokens"));
        delta.cache_write = num(metrics.get("cacheWriteTokens"));
        let account =
            account_from_metadata("cline", msg).or_else(|| account_from_metadata("cline", &meta));
        // metrics.cost is the harness's own figure — preferred over
        // estimation whenever it is finite and non-negative (cline.ts:87;
        // UsageBuckets.add applies the gate).
        let reported_cost = metrics.get("cost").and_then(Value::as_f64);
        buckets.add(
            &model,
            provider.as_deref(),
            account,
            delta,
            Some(msg_ts),
            reported_cost,
        );
    }

    if !saw {
        return Ok(None);
    }

    let summary = buckets.summary();
    // TS `meta.cwd ?? meta.workspace_root ?? ''` (cline.ts:94).
    let project = chain_str(&[meta.get("cwd"), meta.get("workspace_root")])
        .unwrap_or("")
        .to_string();
    // A session account survives only when every model part agrees
    // (cline.ts:95,99); an empty model list also fails the size check.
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
    // TS `meta.prompt?.slice(0, 60) || project.split('/').filter(Boolean).pop() || id`
    // (cline.ts:101) — a truthiness chain: the first non-empty of the prompt
    // head, the last non-empty project segment, and the id. (TS slices 60
    // UTF-16 units; chars is the nearest safe cut.)
    let prompt_head: String = chain_str(&[meta.get("prompt")])
        .unwrap_or("")
        .chars()
        .take(60)
        .collect();
    let name = if !prompt_head.is_empty() {
        prompt_head
    } else {
        let last_segment = project
            .split('/')
            .rfind(|segment| !segment.is_empty())
            .unwrap_or("")
            .to_string();
        if !last_segment.is_empty() {
            last_segment
        } else {
            id.clone()
        }
    };
    // TS `meta.metadata?.model ?? meta.model ?? models[0]?.model ?? 'unknown'`
    // (cline.ts:103).
    let model = chain_str(&[
        meta.get("metadata").and_then(|md| md.get("model")),
        meta.get("model"),
    ])
    .map_or_else(
        || {
            summary
                .models
                .first()
                .map(|m| m.model.clone())
                .unwrap_or_else(|| "unknown".to_string())
        },
        str::to_string,
    );
    // TS `toMs(meta.started_at) || startedAt` (cline.ts:104); lastActiveAt
    // then falls back to that fallback-equipped startedAt (cline.ts:105).
    let started_at = match to_ms(meta.get("started_at")) {
        0 => started_at,
        from_meta => from_meta,
    };
    let last_active_at = if last_active_at != 0 {
        last_active_at
    } else {
        started_at
    };
    let day_basis = if summary.daily.is_some() {
        DayBasis::Request
    } else {
        DayBasis::Session
    };
    Ok(Some(SessionUsage {
        id,
        harness: HarnessId::new("cline"),
        account: session_account,
        model_basis: Some(ModelBasis::Request),
        name,
        project,
        model,
        started_at,
        last_active_at,
        tokens: summary.tokens,
        cost_usd: summary.cost_usd,
        cost_source: summary.cost_source,
        models: summary.models,
        daily: summary.daily,
        day_basis: Some(day_basis),
        reported: None,
    }))
}

/// The TS `load()` (cline.ts:119-140) — the collect half. `SESSIONS_DIR` is
/// the registry probe path (`info.data_path`); only its immediate
/// subdirectories are sessions, never recursed. An unreadable session
/// directory costs one skipped session
/// (`${skipped} Cline session(s) could not be read`, cline.ts:134).
pub fn collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    let sessions_dir = PathBuf::from(info.data_path.as_str());
    let mut result = HarnessResult {
        id: info.id.clone(),
        name: info.name.clone(),
        installed: sessions_dir.exists(),
        data_path: info.data_path.clone(),
        sessions: Vec::new(),
        error: None,
        coverage: None,
        quotas: None,
    };
    if !result.installed {
        return Ok(result);
    }
    // TS readdir(SESSIONS_DIR, { withFileTypes: true }) — a failure reaches
    // the outer catch and becomes the harness error (cline.ts:135-137).
    let Ok(entries) = std::fs::read_dir(&sessions_dir).map(|rd| rd.collect::<Result<Vec<_>, _>>())
    else {
        result.error = Some("Cline sessions directory could not be read".to_string());
        return Ok(result);
    };
    let Ok(mut entries) = entries else {
        result.error = Some("Cline sessions directory could not be read".to_string());
        return Ok(result);
    };
    entries.sort_by_key(|e| e.file_name());
    let dirs: Vec<PathBuf> = entries
        .into_iter()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| sessions_dir.join(e.file_name()))
        .collect();
    let mut skipped = 0usize;
    // TS Promise.all(dirs.map(parseClineSession).map(p => p.catch(...))) —
    // results land in directory order either way; the Rust map_files caps
    // concurrency at 8 like the crate's other walks.
    let parsed: Vec<Result<Option<SessionUsage>, ()>> = map_files(dirs, parse_cline_session, 8);
    for outcome in parsed {
        match outcome {
            Ok(Some(session)) => result.sessions.push(session),
            Ok(None) => {}
            Err(()) => skipped += 1,
        }
    }
    if skipped > 0 {
        result.error = Some(format!("{skipped} Cline session(s) could not be read"));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokenwhor_core::types::{CostSource, total_tokens};

    const NOW: i64 = 1_700_000_000_000;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tokenwhor-cline-test-{tag}-{}", std::process::id()));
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

    /// A sessions root with one session directory `<id>/` whose meta and
    /// messages files are written from the given JSON values.
    fn session_dir(root: &TempDir, id: &str, meta: Value, messages: Value) -> PathBuf {
        let dir = root.0.join("sessions").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}.json")), meta.to_string()).unwrap();
        std::fs::write(
            dir.join(format!("{id}.messages.json")),
            messages.to_string(),
        )
        .unwrap();
        dir
    }

    fn sessions_info(root: &TempDir) -> ProviderInfo {
        ProviderInfo::new("cline", "Cline", &root.0.join("sessions").to_string_lossy())
    }

    #[test]
    fn same_model_usage_under_different_providers_and_accounts_is_separated() {
        // Ported from the TS backend test (backend.test.ts:579-591).
        let root = TempDir::new("splits");
        let dir = session_dir(
            &root,
            "cline-session",
            json!({}),
            json!([
                { "ts": NOW, "account_id": "a", "modelInfo": { "id": "m", "provider": "gmi" }, "metrics": { "inputTokens": 100, "cost": 0 } },
                { "ts": NOW, "account_id": "b", "modelInfo": { "id": "m", "provider": "openai" }, "metrics": { "inputTokens": 50, "cost": 1 } },
            ]),
        );
        let session = parse_cline_session(&dir).unwrap().expect("session");
        assert_eq!(session.models.len(), 2);
        assert_eq!(session.cost_usd, Some(1.0));
        let gmi = session
            .models
            .iter()
            .find(|m| m.provider.as_deref() == Some("gmi"))
            .unwrap();
        assert_eq!(gmi.cost_source, CostSource::Reported);
        // and both rows are reported-cost, summed into the session
        let openai = session
            .models
            .iter()
            .find(|m| m.provider.as_deref() == Some("openai"))
            .unwrap();
        assert_eq!(openai.cost_source, CostSource::Reported);
        assert_eq!(total_tokens(&session.tokens), 150);
        // two accounts: no session-level account (cline.ts:95,99)
        assert!(session.account.is_none());
    }

    #[test]
    fn collects_the_e2e_fixture_session() {
        // Ported from the TS "all 18 collectors" e2e rows (backend.test.ts:852-855):
        // file-level account only, message-level modelInfo and a zero
        // reported cost.
        let root = TempDir::new("fixture");
        session_dir(
            &root,
            "s",
            json!({ "account_id": "a" }),
            json!([
                { "ts": NOW, "modelInfo": { "id": "gpt-5", "provider": "gmi" }, "metrics": { "inputTokens": 100, "cost": 0 } },
            ]),
        );
        let result = collect(&sessions_info(&root)).unwrap();
        assert!(result.installed);
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 1);
        let s = &result.sessions[0];
        assert_eq!(s.id, "s");
        assert_eq!(s.name, "s", "no prompt and no cwd: the name is the id");
        assert_eq!(s.model, "gpt-5");
        assert_eq!(s.models[0].provider.as_deref(), Some("gmi"));
        assert!(s.models[0].account.is_some(), "meta account backs the row");
        assert_eq!(s.models[0].cost_source, CostSource::Reported);
        assert_eq!(s.models[0].cost_usd, Some(0.0));
        assert_eq!(s.started_at, NOW);
        assert_eq!(s.last_active_at, NOW);
        assert_eq!(s.day_basis, Some(DayBasis::Request));
    }

    #[test]
    fn model_info_attribution_beats_the_meta_fallbacks() {
        // cline.ts:75-76 — the message's modelInfo wins; messages without one
        // fall to meta.metadata, then meta, and the session model mirrors the
        // meta chain independently of the bucket parts (cline.ts:103).
        let root = TempDir::new("attribution");
        session_dir(
            &root,
            "attr",
            json!({
                "metadata": { "model": "meta-model", "provider": "meta-prov" },
                "model": "meta-model-2",
                "provider": "meta-prov-2",
            }),
            json!([
                { "ts": NOW, "modelInfo": { "id": "msg-model", "provider": "msg-prov" }, "metrics": { "inputTokens": 10 } },
                { "ts": NOW, "metrics": { "inputTokens": 20 } },
            ]),
        );
        let result = collect(&sessions_info(&root)).unwrap();
        let s = &result.sessions[0];
        assert_eq!(s.models.len(), 2, "message and meta models stay distinct");
        let msg_row = s
            .models
            .iter()
            .find(|m| m.model == "msg-model")
            .expect("message modelInfo row");
        assert_eq!(msg_row.provider.as_deref(), Some("msg-prov"));
        let meta_row = s
            .models
            .iter()
            .find(|m| m.model == "meta-model")
            .expect("meta fallback row");
        assert_eq!(meta_row.provider.as_deref(), Some("meta-prov"));
        assert_eq!(
            s.model, "meta-model",
            "the session model follows the meta chain"
        );
    }

    #[test]
    fn reported_cost_is_preferred_and_a_negative_falls_back_to_estimation() {
        let root = TempDir::new("cost");
        session_dir(
            &root,
            "cost",
            json!({}),
            json!([
                { "ts": NOW, "modelInfo": { "id": "gpt-5", "provider": "gmi" }, "metrics": { "inputTokens": 1_000_000, "cost": 2.5 } },
                { "ts": NOW, "modelInfo": { "id": "gpt-5", "provider": "openai" }, "metrics": { "inputTokens": 1_000_000 } },
                { "ts": NOW, "modelInfo": { "id": "gpt-5", "provider": "fireworks-ai" }, "metrics": { "inputTokens": 1_000_000, "cost": -1 } },
            ]),
        );
        let result = collect(&sessions_info(&root)).unwrap();
        let s = &result.sessions[0];
        let by_provider = |p: &str| {
            s.models
                .iter()
                .find(|m| m.provider.as_deref() == Some(p))
                .unwrap()
        };
        let reported = by_provider("gmi");
        assert_eq!(reported.cost_source, CostSource::Reported);
        assert_eq!(reported.cost_usd, Some(2.5));
        // no cost at all: estimated from list price
        assert_eq!(by_provider("openai").cost_source, CostSource::Estimated);
        // a negative reported figure is not a cost: estimation wins
        assert_eq!(
            by_provider("fireworks-ai").cost_source,
            CostSource::Estimated
        );
    }

    #[test]
    fn day_buckets_get_the_per_message_delta_not_the_running_bucket() {
        // cline.ts:77-80 — the delta reaches the day buckets; passing the
        // running bucket inflated day totals quadratically.
        let root = TempDir::new("delta");
        session_dir(
            &root,
            "delta",
            json!({}),
            json!([
                { "ts": NOW, "modelInfo": { "id": "m" }, "metrics": { "inputTokens": 100 } },
                { "ts": NOW, "modelInfo": { "id": "m" }, "metrics": { "inputTokens": 50 } },
            ]),
        );
        let result = collect(&sessions_info(&root)).unwrap();
        let s = &result.sessions[0];
        assert_eq!(s.tokens.input, 150);
        let daily = s.daily.as_ref().expect("timestamped rows");
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].tokens.input, 150, "exactly the summed deltas");
    }

    #[test]
    fn timestamps_accept_numbers_iso_strings_and_fall_back_to_meta() {
        // cline.ts:25-32 — toMs exists because meta.started_at is an ISO
        // string; cline.ts:104-105 — meta.started_at || message start, and
        // lastActiveAt || that startedAt.
        let root = TempDir::new("ts");
        let iso = "2026-10-24T08:00:00.000Z";
        let expected = chrono::DateTime::parse_from_rfc3339(iso)
            .unwrap()
            .timestamp_millis();
        // meta.started_at (ISO string) with untimed messages
        session_dir(
            &root,
            "a",
            json!({ "started_at": iso }),
            json!([
                { "modelInfo": { "id": "m" }, "metrics": { "inputTokens": 1 } },
            ]),
        );
        // numeric epoch ts in the messages
        session_dir(
            &root,
            "b",
            json!({}),
            json!([
                { "ts": NOW, "modelInfo": { "id": "m" }, "metrics": { "inputTokens": 1 } },
            ]),
        );
        // an unparsable string ts behaves like absence
        session_dir(
            &root,
            "c",
            json!({}),
            json!([
                { "ts": "garbage", "modelInfo": { "id": "m" }, "metrics": { "inputTokens": 1 } },
            ]),
        );
        let result = collect(&sessions_info(&root)).unwrap();
        let by_id = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        let a = by_id("a");
        assert_eq!(a.started_at, expected);
        assert_eq!(
            a.last_active_at, expected,
            "lastActiveAt falls back to startedAt"
        );
        assert_eq!(a.day_basis, Some(DayBasis::Session));
        let b = by_id("b");
        assert_eq!(b.started_at, NOW);
        assert_eq!(b.day_basis, Some(DayBasis::Request));
        let c = by_id("c");
        assert_eq!(c.started_at, 0);
        assert_eq!(c.last_active_at, 0);
    }

    #[test]
    fn name_follows_prompt_then_project_then_id() {
        // cline.ts:101 — the truthiness chain over prompt[:60], the last
        // non-empty project segment, and the id.
        let root = TempDir::new("names");
        let long_prompt =
            "a very long prompt that definitely exceeds the sixty character limit of the slice"
                .to_string();
        session_dir(
            &root,
            "one",
            json!({ "prompt": long_prompt, "cwd": "/home/u/proj" }),
            json!([{ "modelInfo": { "id": "m" }, "metrics": { "inputTokens": 1 } }]),
        );
        session_dir(
            &root,
            "two",
            json!({ "cwd": "/home/u/proj" }),
            json!([{ "modelInfo": { "id": "m" }, "metrics": { "inputTokens": 1 } }]),
        );
        session_dir(
            &root,
            "three",
            json!({ "workspace_root": "/double/slash//ends/in/slash/" }),
            json!([{ "modelInfo": { "id": "m" }, "metrics": { "inputTokens": 1 } }]),
        );
        let result = collect(&sessions_info(&root)).unwrap();
        let by_id = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        let one = by_id("one");
        assert_eq!(one.name.chars().count(), 60);
        assert!(one.name.starts_with("a very long prompt"));
        assert_eq!(one.project, "/home/u/proj");
        let two = by_id("two");
        assert_eq!(two.name, "proj");
        let three = by_id("three");
        assert_eq!(three.project, "/double/slash//ends/in/slash/");
        assert_eq!(
            three.name, "slash",
            "empty segments are filtered before pop"
        );
    }

    #[test]
    fn unreadable_session_directories_are_counted_and_others_survive() {
        // cline.ts:132-134 — a throw counts one skipped session and surfaces
        // as `${skipped} Cline session(s) could not be read`.
        let root = TempDir::new("skipped");
        std::fs::create_dir_all(root.0.join("sessions/broken")).unwrap();
        session_dir(
            &root,
            "good",
            json!({}),
            json!([
                { "ts": NOW, "modelInfo": { "id": "m" }, "metrics": { "inputTokens": 10 } },
            ]),
        );
        let result = collect(&sessions_info(&root)).unwrap();
        assert_eq!(
            result.error.as_deref(),
            Some("1 Cline session(s) could not be read")
        );
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(result.sessions[0].id, "good");
    }

    #[test]
    fn messages_may_be_a_wrapped_object_and_rows_without_metrics_are_skipped() {
        // cline.ts:56 — the messages file may wrap the array; cline.ts:73-74 —
        // a message without a truthy metrics object never marks saw, so a
        // session with none yields null without an error.
        let root = TempDir::new("wrapped");
        let dir = root.0.join("sessions/wrapped");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("wrapped.json"), json!({}).to_string()).unwrap();
        std::fs::write(
            dir.join("wrapped.messages.json"),
            json!({ "messages": [
                { "ts": NOW, "modelInfo": { "id": "m" }, "metrics": { "inputTokens": 5 } },
            ] })
            .to_string(),
        )
        .unwrap();
        session_dir(
            &root,
            "empty",
            json!({}),
            json!([{ "ts": NOW, "modelInfo": { "id": "m" } }]),
        );
        let result = collect(&sessions_info(&root)).unwrap();
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(result.sessions[0].id, "wrapped");
        assert_eq!(total_tokens(&result.sessions[0].tokens), 5);
    }

    #[test]
    fn a_missing_sessions_dir_reports_uninstalled_and_files_are_not_sessions() {
        // cline.ts:127 — the early return happens before the readdir; only
        // subdirectories are sessions (cline.ts:130).
        let root = TempDir::new("missing");
        let result = collect(&ProviderInfo::new(
            "cline",
            "Cline",
            &root.0.join("absent").to_string_lossy(),
        ))
        .unwrap();
        assert!(!result.installed);
        assert!(result.error.is_none());
        assert!(result.sessions.is_empty());

        std::fs::create_dir_all(root.0.join("sessions")).unwrap();
        std::fs::write(root.0.join("sessions/stray.json"), "{}").unwrap();
        let bare = collect(&sessions_info(&root)).unwrap();
        assert!(bare.installed);
        assert!(bare.error.is_none());
        assert!(bare.sessions.is_empty(), "a stray file is not a session");
    }
}
