//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/gemini.ts`.
//!
//! Gemini CLI — `~/.gemini/tmp/**/session-*.json | chat-*.json` (depth ≤ 3).
//! Each chat file is one session whose `messages[]` carry per-request
//! `tokens`. Gemini folds cache into input like OpenAI, so `input` is
//! decremented by the cached portion and `cacheRead` carries it
//! (gemini.ts:62-63); `thoughts` become the separate reasoning bucket
//! (gemini.ts:65) and `normalize` folds them back out of output exactly as
//! for every other collector.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tokenwhor_core::types::{
    DayBasis, HarnessId, HarnessResult, ModelBasis, ProviderInfo, SessionUsage, empty_tokens,
};

use crate::attribution::{account_from_metadata, upstream_from_metadata};
use crate::providers::jsonl_agents::parse_iso_like;
use crate::usage_buckets::UsageBuckets;

/// TS `Date.parse(v ?? '')` as an Option — `None` is the NaN case.
///
/// gemini.ts:54 branches on `!Number.isNaN(ts)` rather than `|| 0`, so a
/// pre-1970 parse is KEPT there (startedAt can go negative), unlike
/// jsonl-agents.ts:27. The `?? ''` means an absent field parses the empty
/// string, which `Date.parse` rejects.
fn date_parse(raw: Option<&Value>) -> Option<i64> {
    let s = raw.and_then(Value::as_str)?;
    parse_iso_like(s)
}

/// gemini.ts's `num` (gemini.ts:92-94): a finite number as-is, everything
/// else 0. Unlike jsonl-agents.ts:9 there is NO clamp at 0 — only the
/// input-minus-cached difference is clamped (gemini.ts:62).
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

/// TS `findChatFiles` (gemini.ts:17-32): recurse at most three levels below
/// `dir`, collecting `.json` files whose name starts with `session-` or
/// `chat-`. A directory that cannot be read is pruned, not an error
/// (gemini.ts:20-24), and symlinks are neither directories nor files
/// (`withFileTypes` does not follow them), so they are skipped.
///
/// Unlike the TS readdir order, entries are visited sorted by name — the
/// files.rs walk made the same determinism choice — so identical inputs
/// produce identical `--json` session order.
fn find_chat_files(dir: &Path, depth: u32) -> Vec<PathBuf> {
    if depth > 3 {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(dir).map(|rd| rd.collect::<Result<Vec<_>, _>>()) else {
        return Vec::new();
    };
    let Ok(mut entries) = entries else {
        return Vec::new();
    };
    entries.sort_by_key(|e| e.file_name());
    let mut out = Vec::new();
    for entry in entries {
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        let path = dir.join(entry.file_name());
        if file_type.is_dir() {
            out.extend(find_chat_files(&path, depth + 1));
        } else if file_type.is_file() {
            let name = entry.file_name();
            if let Some(name) = name.to_str()
                && name.ends_with(".json")
                && (name.starts_with("session-") || name.starts_with("chat-"))
            {
                out.push(path);
            }
        }
    }
    out
}

/// TS `parseChat` (gemini.ts:34-90): one chat file → at most one session.
/// An unparsable file is `None` — gemini.ts has no skipped counter, so a bad
/// file is dropped silently.
fn parse_chat(path: &Path) -> Option<SessionUsage> {
    let bytes = std::fs::read(path).ok()?;
    // TS Bun.file(path).text() decodes UTF-8 lossily before JSON.parse.
    let j: Value = serde_json::from_slice(&bytes).ok()?;
    let messages: &[Value] = match j.get("messages") {
        // TS `j.messages ?? []` (gemini.ts:41) — null counts as absent. A
        // non-array would throw a TypeError in TS and fail the whole load;
        // the port reads it as absent instead (no fixture writes one).
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    let mut buckets = UsageBuckets::new();
    let mut started_at = 0i64;
    let mut last_active_at = 0i64;
    let mut primary = String::new();
    let mut saw = false;

    for m in messages {
        let Some(t) = m.get("tokens") else {
            continue;
        };
        // TS `if (!t) continue` (gemini.ts:50) — JS truthiness: null, false,
        // 0 and '' are skipped; every object/array (even empty) counts as
        // seen, even when every token number is absent or zero.
        let truthy_tokens = match t {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
            Value::String(s) => !s.is_empty(),
            Value::Array(_) | Value::Object(_) => true,
        };
        if !truthy_tokens {
            continue;
        }
        saw = true;
        // TS `m.model ?? primary ?? 'unknown'` (gemini.ts:52) — ?? skips only
        // null/undefined and primary starts as '', which is not nullish, so
        // the 'unknown' branch is unreachable: a model-less message keys on
        // the empty string until some message sets primary. (A non-string
        // m.model falls through in the port; TS would carry the raw value
        // into the bucket key.)
        let model = match m
            .get("model")
            .filter(|v| !v.is_null())
            .and_then(Value::as_str)
        {
            Some(s) => s.to_string(),
            None => primary.clone(),
        };
        // TS `if (!primary && m.model) primary = m.model` (gemini.ts:53) — a
        // truthy string model seeds primary; it is read AFTER this message's
        // own model was resolved.
        if primary.is_empty()
            && let Some(s) = m
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            primary = s.to_string();
        }
        // TS `if (!Number.isNaN(ts))` (gemini.ts:55) — a valid parse always
        // participates, unlike jsonl-agents' ts > 0 gate.
        let ts = date_parse(m.get("timestamp"));
        if let Some(ts) = ts {
            if started_at == 0 || ts < started_at {
                started_at = ts;
            }
            if ts > last_active_at {
                last_active_at = ts;
            }
        }
        // Gemini folds cache into input: decrement input by the cached
        // portion and carry it in cacheRead (gemini.ts:62-63).
        let input = num(t.get("input"));
        let cached = num(t.get("cached"));
        let mut b = empty_tokens();
        b.input += (input - cached).max(0);
        b.cache_read += cached;
        b.output += num(t.get("output"));
        b.reasoning += num(t.get("thoughts"));
        // Message metadata wins over file-level metadata (gemini.ts:66-67);
        // no reported cost reaches the buckets, so pricing is estimated.
        let provider = upstream_from_metadata(m).or_else(|| upstream_from_metadata(&j));
        let account =
            account_from_metadata("gemini", m).or_else(|| account_from_metadata("gemini", &j));
        // TS passes the raw ts (possibly NaN); DayBuckets drops ts <= 0, so
        // the NaN → 0 collapse is invisible there.
        buckets.add(
            &model,
            provider.as_deref(),
            account,
            b,
            Some(ts.unwrap_or(0)),
            None,
        );
    }
    // TS `if (!saw) return null` (gemini.ts:69) keys on message presence, not
    // bucket contents — an all-zero message still yields a session, possibly
    // with no model parts at all (unlike jsonl-agents' empty-summary gate).
    if !saw {
        return None;
    }

    let summary = buckets.summary();
    // A session account survives only when every model part agrees
    // (gemini.ts:76); an empty model list also fails the size check.
    let accounts: HashSet<Option<&str>> = summary
        .models
        .iter()
        .map(|m| m.account.as_ref().map(|a| a.id.as_str()))
        .collect();
    let session_account = if accounts.len() == 1 {
        summary.models.first().and_then(|m| m.account.clone())
    } else {
        None
    };
    // gemini.ts:81-82 — with no message timestamps, startedAt falls back to
    // j.startTime and lastActiveAt to j.lastUpdated and then to the
    // (fallback-equipped) startedAt.
    let started_at = if started_at != 0 {
        started_at
    } else {
        date_parse(j.get("startTime")).unwrap_or(0)
    };
    let last_active_at = if last_active_at != 0 {
        last_active_at
    } else {
        match date_parse(j.get("lastUpdated")) {
            Some(ts) => ts,
            None => started_at,
        }
    };
    let day_basis = if summary.daily.is_some() {
        DayBasis::Request
    } else {
        DayBasis::Session
    };
    Some(SessionUsage {
        id: j
            .get("sessionId")
            .filter(|v| !v.is_null())
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| basename_json(path)),
        harness: HarnessId::new("gemini"),
        account: session_account,
        model_basis: Some(ModelBasis::Request),
        name: basename_json(path),
        project: String::new(),
        model: if primary.is_empty() {
            "unknown".to_string()
        } else {
            primary
        },
        started_at,
        last_active_at,
        tokens: summary.tokens,
        cost_usd: summary.cost_usd,
        cost_source: summary.cost_source,
        models: summary.models,
        daily: summary.daily,
        day_basis: Some(day_basis),
        reported: None,
    })
}

/// The TS `load()` (gemini.ts:100-118) — the collect half. `GEMINI_DIR` is the
/// registry probe path (`info.data_path`); the walk targets the `tmp` subdir
/// (TS `TMP_DIR`, gemini.ts:15). An unparsable chat file costs nothing (no
/// skipped counter), and the TS try/catch around the walk has no reachable
/// thrower since both readdir and JSON errors are caught inside.
pub fn collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    let dir = PathBuf::from(info.data_path.as_str());
    let tmp = dir.join("tmp");
    let mut result = HarnessResult {
        id: info.id.clone(),
        name: info.name.clone(),
        installed: dir.exists(),
        data_path: info.data_path.clone(),
        sessions: Vec::new(),
        error: None,
        coverage: None,
        quotas: None,
    };
    if !result.installed {
        return Ok(result);
    }
    result.sessions = find_chat_files(&tmp, 0)
        .iter()
        .filter_map(|path| parse_chat(path))
        .collect();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokenwhor_core::types::total_tokens;

    const TS: &str = "2026-10-25T12:00:00.000Z";
    const MODEL: &str = "gpt-5";

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "tokenwhor-gemini-test-{tag}-{}",
                std::process::id()
            ));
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

    fn info_for(root: &TempDir) -> ProviderInfo {
        ProviderInfo::new(
            "gemini",
            "Gemini CLI",
            &root.0.join(".gemini").to_string_lossy(),
        )
    }

    fn chat(root: &TempDir, rel: &str) -> PathBuf {
        let path = root.0.join(".gemini").join("tmp").join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    #[test]
    fn collects_the_e2e_fixture_session() {
        // Ported from the TS "all 18 collectors read isolated fixture sources"
        // e2e row (backend.test.ts:848-851): file-level identity metadata,
        // per-message model and tokens.
        let root = TempDir::new("fixture");
        std::fs::write(
            chat(&root, "fixture/session-s.json"),
            json!({
                "sessionId": "s",
                "account_id": "a",
                "provider": "gmi",
                "messages": [
                    { "timestamp": TS, "model": MODEL, "tokens": { "input": 100, "output": 0 } },
                ],
            })
            .to_string(),
        )
        .unwrap();

        let result = collect(&info_for(&root)).unwrap();
        assert!(result.installed);
        assert!(result.error.is_none());
        assert_eq!(result.data_path, root.0.join(".gemini").to_string_lossy());
        assert_eq!(result.sessions.len(), 1);
        let s = &result.sessions[0];
        assert_eq!(s.id, "s");
        assert_eq!(
            s.name, "session-s",
            "the name is the basename, not the sessionId"
        );
        assert_eq!(s.harness.as_str(), "gemini");
        assert_eq!(s.model, MODEL);
        assert_eq!(s.tokens.input, 100);
        assert_eq!(s.model_basis, Some(ModelBasis::Request));
        assert_eq!(s.day_basis, Some(DayBasis::Request));
        assert_eq!(s.daily.as_ref().map(Vec::len), Some(1));
        assert_eq!(s.models.len(), 1);
        // file-level metadata backs both attribution dimensions
        assert_eq!(s.models[0].provider.as_deref(), Some("gmi"));
        assert!(s.models[0].account.is_some());
        let expected_ts = chrono::DateTime::parse_from_rfc3339(TS)
            .unwrap()
            .timestamp_millis();
        assert_eq!(s.started_at, expected_ts);
        assert_eq!(s.last_active_at, expected_ts);
    }

    #[test]
    fn walks_tmp_to_depth_three_and_only_takes_session_or_chat_json() {
        // gemini.ts:17-32 — depth > 3 is pruned, and only session-*/chat-*.json
        // names qualify; unreadable directories prune their subtree.
        let root = TempDir::new("walk");
        let tmp = root.0.join(".gemini/tmp");
        for rel in ["fixture", "other", "a/b/c", "a/b/c/d"] {
            std::fs::create_dir_all(tmp.join(rel)).unwrap();
        }
        for (rel, name) in [
            ("fixture", "session-s.json"),
            ("a/b/c", "session-c.json"),
            ("other", "chat-x.json"),
            ("a/b/c/d", "session-deep.json"),
        ] {
            // each file carries one token-bearing message so parse_chat
            // yields a session named after the file
            std::fs::write(
                tmp.join(rel).join(name),
                json!({
                    "sessionId": name.trim_end_matches(".json"),
                    "messages": [
                        { "timestamp": TS, "model": "m", "tokens": { "input": 1 } },
                    ],
                })
                .to_string(),
            )
            .unwrap();
        }
        std::fs::write(tmp.join("other/notes.json"), "{}").unwrap();
        std::fs::write(tmp.join("other/session-notes.txt"), "{}").unwrap();

        let result = collect(&info_for(&root)).unwrap();
        assert!(result.installed);
        assert!(
            result.error.is_none(),
            "an unreadable directory is pruned, not an error"
        );
        let mut ids: Vec<&str> = result.sessions.iter().map(|s| s.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, vec!["chat-x", "session-c", "session-s"]);
    }

    #[test]
    fn cached_tokens_are_split_out_of_input_and_thoughts_become_reasoning() {
        // Written (no dedicated TS unit case): gemini.ts:62-65 — cache rides
        // inside input and is split out; thoughts are the reasoning bucket.
        let root = TempDir::new("cached");
        std::fs::write(
            chat(&root, "fixture/session-c.json"),
            json!({
                "sessionId": "c",
                "messages": [
                    { "timestamp": TS, "model": MODEL, "tokens": { "input": 150, "cached": 50, "output": 20, "thoughts": 5 } },
                ],
            })
            .to_string(),
        )
        .unwrap();
        let result = collect(&info_for(&root)).unwrap();
        let s = &result.sessions[0];
        assert_eq!(s.tokens.input, 100);
        assert_eq!(s.tokens.cache_read, 50);
        assert_eq!(s.tokens.output, 20);
        assert_eq!(s.tokens.reasoning, 5);
        assert_eq!(s.models[0].tokens, s.tokens);
    }

    #[test]
    fn model_falls_back_to_primary_then_the_empty_string_not_unknown() {
        // gemini.ts:52-53 — `??` skips only null/undefined and primary starts
        // as '', so a model-less first message keys on the empty string and
        // the 'unknown' branch is unreachable; primary is set by the first
        // truthy string model.
        let root = TempDir::new("primary");
        std::fs::write(
            chat(&root, "fixture/session-p.json"),
            json!({
                "sessionId": "p",
                "messages": [
                    { "timestamp": TS, "tokens": { "input": 10 } },
                    { "timestamp": TS, "model": "m1", "tokens": { "input": 20 } },
                ],
            })
            .to_string(),
        )
        .unwrap();
        let result = collect(&info_for(&root)).unwrap();
        let s = &result.sessions[0];
        assert_eq!(
            s.models.len(),
            2,
            "the empty-string key is a distinct bucket"
        );
        assert_eq!(s.models[0].model, "m1");
        assert_eq!(s.models[1].model, "");
        assert_eq!(total_tokens(&s.tokens), 30);
        assert_eq!(s.model, "m1");
    }

    #[test]
    fn a_seen_but_zero_token_message_still_yields_the_session() {
        // gemini.ts:69 gates on message presence (`saw`), not bucket contents:
        // an all-zero message yields a session with NO model parts and the
        // 'session' day basis — unlike jsonl-agents' empty-summary gate.
        let root = TempDir::new("zero");
        std::fs::write(
            chat(&root, "fixture/session-z.json"),
            json!({
                "sessionId": "z",
                "messages": [
                    { "timestamp": TS, "model": "m", "tokens": { "input": 0 } },
                ],
            })
            .to_string(),
        )
        .unwrap();
        let result = collect(&info_for(&root)).unwrap();
        assert_eq!(result.sessions.len(), 1);
        let s = &result.sessions[0];
        assert!(s.models.is_empty());
        assert_eq!(total_tokens(&s.tokens), 0);
        assert_eq!(s.model, "m", "primary is still seeded by the message model");
        assert!(s.account.is_none());
        assert_eq!(s.day_basis, Some(DayBasis::Session));
        assert!(s.daily.is_none());
    }

    #[test]
    fn timestamps_fall_back_to_file_metadata_then_each_other() {
        // gemini.ts:81-82 — startedAt || Date.parse(j.startTime) || 0;
        // lastActiveAt || Date.parse(j.lastUpdated) || startedAt.
        let root = TempDir::new("fallback");
        let ts1 = "2026-10-24T08:00:00.000Z";
        let ts2 = "2026-10-25T09:30:00.000Z";
        let parse = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s)
                .unwrap()
                .timestamp_millis()
        };

        // both metadata fields present, no message timestamps
        std::fs::write(
            chat(&root, "fixture/session-a.json"),
            json!({
                "sessionId": "a", "startTime": ts1, "lastUpdated": ts2,
                "messages": [{ "model": "m", "tokens": { "input": 1 } }],
            })
            .to_string(),
        )
        .unwrap();
        // only startTime: lastActiveAt falls back to the computed startedAt
        std::fs::write(
            chat(&root, "fixture/session-b.json"),
            json!({
                "sessionId": "b", "startTime": ts1,
                "messages": [{ "model": "m", "tokens": { "input": 1 } }],
            })
            .to_string(),
        )
        .unwrap();
        // no metadata at all
        std::fs::write(
            chat(&root, "fixture/session-n.json"),
            json!({
                "sessionId": "n",
                "messages": [{ "model": "m", "tokens": { "input": 1 } }],
            })
            .to_string(),
        )
        .unwrap();

        let result = collect(&info_for(&root)).unwrap();
        let by_id = |id: &str| {
            result
                .sessions
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        let a = by_id("a");
        assert_eq!(a.started_at, parse(ts1));
        assert_eq!(a.last_active_at, parse(ts2));
        assert_eq!(a.day_basis, Some(DayBasis::Session));
        let b = by_id("b");
        assert_eq!(b.started_at, parse(ts1));
        assert_eq!(b.last_active_at, parse(ts1));
        let n = by_id("n");
        assert_eq!(n.started_at, 0);
        assert_eq!(n.last_active_at, 0);
    }

    #[test]
    fn unparsable_chat_files_are_dropped_silently() {
        // gemini.ts:36-40 — parseChat returns null on a read or JSON error,
        // and gemini.ts has no skipped counter, so no error surfaces.
        let root = TempDir::new("bad-json");
        std::fs::write(chat(&root, "fixture/session-bad.json"), "not json").unwrap();
        std::fs::write(
            chat(&root, "fixture/session-good.json"),
            json!({
                "sessionId": "good",
                "messages": [{ "timestamp": TS, "model": "m", "tokens": { "input": 10 } }],
            })
            .to_string(),
        )
        .unwrap();

        let result = collect(&info_for(&root)).unwrap();
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(result.sessions[0].id, "good");
    }

    #[test]
    fn a_missing_gemini_dir_reports_uninstalled_and_tmp_prunes_to_nothing() {
        // gemini.ts:108 — the early return happens before any walk; a present
        // .gemini without tmp/ is installed but finds nothing (the readdir
        // error prunes, gemini.ts:20-24).
        let root = TempDir::new("missing");
        let result = collect(&ProviderInfo::new(
            "gemini",
            "Gemini CLI",
            &root.0.join("absent").to_string_lossy(),
        ))
        .unwrap();
        assert!(!result.installed);
        assert!(result.error.is_none());
        assert!(result.sessions.is_empty());

        std::fs::create_dir_all(root.0.join(".gemini")).unwrap();
        let bare = collect(&info_for(&root)).unwrap();
        assert!(bare.installed);
        assert!(bare.error.is_none());
        assert!(bare.sessions.is_empty());
    }

    #[test]
    fn symlinked_directories_are_not_traversed() {
        // withFileTypes reports symlinks as neither file nor directory
        // (gemini.ts:27-29), so a linked directory is skipped.
        let root = TempDir::new("symlink");
        let real = root.0.join(".gemini/tmp/real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(
            real.join("session-real.json"),
            json!({
                "sessionId": "real",
                "messages": [{ "timestamp": TS, "model": "m", "tokens": { "input": 10 } }],
            })
            .to_string(),
        )
        .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, root.0.join(".gemini/tmp/link")).unwrap();

        let result = collect(&info_for(&root)).unwrap();
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(result.sessions[0].id, "real");
    }
}
