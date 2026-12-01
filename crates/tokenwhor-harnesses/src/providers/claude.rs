//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/claude.ts`.
//!
//! Claude Code — `~/.claude/projects/**/*.jsonl`, one JSON line per request:
//! `{ sessionId, timestamp, requestId?, uuid?, message: { id, model, usage } }`.
//! Unlike the JSONL-agents collector, `parseClaudeText` accumulates into ONE
//! map shared across every file (claude.ts:14) — a session's lines may be
//! spread over many project files — and the map's insertion order is the
//! session order in `--json`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde_json::Value;
use tokenwhor_core::types::{
    CostSource, DayBasis, HarnessId, HarnessResult, ModelBasis, ProviderInfo, SessionUsage,
    empty_tokens,
};

use crate::attribution::{account_from_metadata, truthy, upstream_from_metadata};
use crate::files::walk_files;
use crate::providers::jsonl_agents::{date_parse_ms, num};
use crate::usage_buckets::UsageBuckets;

/// TS `ClaudeSession` (claude.ts:12) — one session's partial header, its
/// per-request bucket accumulator, and the request signatures already seen.
pub struct ClaudeSession {
    pub session: SessionUsage,
    pub buckets: UsageBuckets,
    pub seen: HashSet<String>,
}

/// TS `parseClaudeText` (claude.ts:14-49): fold one file's text into the
/// SHARED session map and return the skipped-record count. `acc` is mutated
/// in place (the TS version returns the same map it was handed); sessions
/// appear in first-seen order (an IndexMap, where the TS used a Map).
pub fn parse_claude_text(
    text: &str,
    acc: &mut IndexMap<String, ClaudeSession>,
    project: &str,
) -> usize {
    let mut skipped = 0usize;
    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(j) = serde_json::from_str::<Value>(line) else {
            skipped += 1;
            continue;
        };
        // TS `const u = j.message?.usage, id = j.sessionId ?? j.session_id;`
        // then `if (!u || typeof id !== 'string') continue;` (claude.ts:20-21)
        // — both checks skip SILENTLY (no skipped count): a truthy usage
        // (any object, even empty) and a string session id are required.
        let Some(u) = j
            .get("message")
            .and_then(|m| m.get("usage"))
            .filter(|v| truthy(v))
        else {
            continue;
        };
        // TS `j.sessionId ?? j.session_id` — a non-string pick fails the
        // typeof check in TS; the port falls through to the next chain
        // position instead (no fixture writes one).
        let Some(id) = j
            .get("sessionId")
            .filter(|v| !v.is_null())
            .and_then(Value::as_str)
            .or_else(|| {
                j.get("session_id")
                    .filter(|v| !v.is_null())
                    .and_then(Value::as_str)
            })
        else {
            continue;
        };
        let entry = acc.entry(id.to_string()).or_insert_with(|| ClaudeSession {
            session: SessionUsage {
                id: id.to_string(),
                harness: HarnessId::new("claude"),
                account: None,
                model_basis: Some(ModelBasis::Request),
                name: "Claude session".to_string(),
                project: project.to_string(),
                model: "unknown".to_string(),
                started_at: 0,
                last_active_at: 0,
                tokens: empty_tokens(),
                cost_usd: None,
                cost_source: CostSource::Unknown,
                models: Vec::new(),
                daily: None,
                day_basis: None,
                reported: None,
            },
            buckets: UsageBuckets::new(),
            seen: HashSet::new(),
        });
        // TS `Date.parse(j.timestamp ?? '') || 0` (claude.ts:31).
        let ts = date_parse_ms(j.get("timestamp"));
        let account = account_from_metadata("claude", j.get("message").unwrap_or(&Value::Null))
            .or_else(|| account_from_metadata("claude", &j));
        // Scope request replay detection to the recorded account.
        // TS `JSON.stringify([j.requestId ?? null, j.message.id ?? j.uuid ?? null,
        // j.timestamp ?? null, u])` (claude.ts:32).
        let signature = serde_json::to_string(&serde_json::json!([
            j.get("requestId")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or(Value::Null),
            j.get("message")
                .and_then(|m| m.get("id"))
                .filter(|v| !v.is_null())
                .or_else(|| j.get("uuid").filter(|v| !v.is_null()))
                .cloned()
                .unwrap_or(Value::Null),
            j.get("timestamp")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or(Value::Null),
            u,
            account.as_ref().map(|a| &a.id),
        ]))
        .unwrap_or_default();
        // The dedupe check precedes the timestamp updates (claude.ts:33-38):
        // a repeated record never moves startedAt/lastActiveAt.
        if !entry.seen.insert(signature) {
            continue;
        }
        if ts > 0 {
            entry.session.started_at = if entry.session.started_at != 0 {
                entry.session.started_at.min(ts)
            } else {
                ts
            };
            entry.session.last_active_at = entry.session.last_active_at.max(ts);
        }
        let mut tokens = empty_tokens();
        tokens.input = num(u.get("input_tokens"));
        tokens.output = num(u.get("output_tokens"));
        tokens.cache_read = num(u.get("cache_read_input_tokens"));
        tokens.cache_write = num(u.get("cache_creation_input_tokens"));
        let provider = upstream_from_metadata(j.get("message").unwrap_or(&Value::Null))
            .or_else(|| upstream_from_metadata(&j));
        // TS `j.message.model ?? 'unknown'` — an empty string model is kept
        // (?? skips only null/undefined).
        let model = j
            .get("message")
            .and_then(|m| m.get("model"))
            .filter(|v| !v.is_null())
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        // No reported cost reaches the buckets — pricing is estimated.
        entry
            .buckets
            .add(model, provider.as_deref(), account, tokens, Some(ts), None);
    }
    skipped
}

/// The TS `load()` (claude.ts:53-75) — the collect half. `installed` probes
/// the CLAUDE_DIR root (claude.ts:9,54) while the walk targets its `projects`
/// subdir (claude.ts:10,55) — the registry probe path IS the projects dir, so
/// the root is its parent. An unreadable record surfaces as
/// `${skipped} Claude record(s) could not be read` (claude.ts:73).
pub fn collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    let projects_dir = PathBuf::from(info.data_path.as_str());
    let claude_dir = projects_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| projects_dir.clone());
    let mut result = HarnessResult {
        id: info.id.clone(),
        name: info.name.clone(),
        installed: claude_dir.exists(),
        data_path: info.data_path.clone(),
        sessions: Vec::new(),
        error: None,
        coverage: None,
        quotas: None,
    };
    if !projects_dir.exists() {
        return Ok(result);
    }
    // TS parses files concurrently into the shared map, so session order
    // followed promise-completion order; the port folds the files in sorted
    // walk order instead, making session order deterministic — the same
    // trade the files.rs walk documented.
    let files = match walk_files(&projects_dir, |name| name.ends_with(".jsonl")) {
        Ok(files) => files,
        Err(_) => {
            // TS: the walk generator throwing reaches the outer catch →
            // skipped++ → the skipped-record error (claude.ts:72-73).
            result
                .error
                .get_or_insert("1 Claude record(s) could not be read".to_string());
            return Ok(result);
        }
    };
    let mut acc = IndexMap::new();
    let mut skipped = 0usize;
    for path in &files {
        match std::fs::read(path) {
            // TS Bun.file(path).text() decodes UTF-8 lossily before the parse.
            Ok(bytes) => {
                skipped += parse_claude_text(&String::from_utf8_lossy(&bytes), &mut acc, "")
            }
            Err(_) => skipped += 1,
        }
    }
    for entry in acc.values() {
        let summary = entry.buckets.summary();
        // A session account survives only when every model part agrees
        // (claude.ts:65,68); an empty model list also fails the size check.
        let accounts: HashSet<Option<&str>> = summary
            .models
            .iter()
            .map(|m| m.account.as_ref().map(|a| a.id.as_str()))
            .collect();
        let account = if accounts.len() == 1 {
            summary.models.first().and_then(|m| m.account.clone())
        } else {
            None
        };
        let day_basis = if summary.daily.is_some() {
            DayBasis::Request
        } else {
            DayBasis::Session
        };
        // TS `{...entry.session, ...summary, model: summary.models[0]?.model
        // ?? 'unknown', account, dayBasis}` (claude.ts:66-71) — the summary
        // overrides the header's placeholder tokens/cost/models.
        result.sessions.push(SessionUsage {
            id: entry.session.id.clone(),
            harness: HarnessId::new("claude"),
            account,
            model_basis: Some(ModelBasis::Request),
            name: entry.session.name.clone(),
            project: entry.session.project.clone(),
            model: summary
                .models
                .first()
                .map(|m| m.model.clone())
                .unwrap_or_else(|| "unknown".to_string()),
            started_at: entry.session.started_at,
            last_active_at: entry.session.last_active_at,
            tokens: summary.tokens,
            cost_usd: summary.cost_usd,
            cost_source: summary.cost_source,
            models: summary.models,
            daily: summary.daily,
            day_basis: Some(day_basis),
            reported: None,
        });
    }
    if skipped > 0 {
        result.error = Some(format!("{skipped} Claude record(s) could not be read"));
    }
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
                "tokenwhor-claude-test-{tag}-{}",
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

    fn jsonl(rows: &[Value]) -> String {
        rows.iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    }

    /// backend.test.ts:47 — `usage(input, output = 0, reasoning = 0)`.
    fn usage(input: i64) -> Value {
        json!({
            "input_tokens": input,
            "output_tokens": 0,
            "reasoning_output_tokens": 0,
            "cached_input_tokens": 0,
        })
    }

    fn row(session_id: &str, message_id: &str, input: i64) -> Value {
        json!({
            "sessionId": session_id,
            "timestamp": TS,
            "message": { "id": message_id, "model": MODEL, "usage": usage(input) },
        })
    }

    #[test]
    fn daily_amounts_are_deltas_not_running_model_buckets() {
        // Ported from the TS backend test (backend.test.ts:569-577).
        let mut acc = IndexMap::new();
        let skipped = parse_claude_text(
            &jsonl(&[row("c", "1", 100), row("c", "2", 50)]),
            &mut acc,
            "",
        );
        assert_eq!(skipped, 0);
        let entry = acc.get("c").expect("session c accumulated");
        let summary = entry.buckets.summary();
        assert_eq!(summary.daily.as_ref().unwrap()[0].tokens.input, 150);
        assert_eq!(summary.tokens.input, 150);
    }

    #[test]
    fn collects_the_e2e_fixture_session() {
        // Ported from the TS "all 18 collectors" e2e row (backend.test.ts:844-847):
        // top-level identity metadata, message-level model and usage.
        let root = TempDir::new("fixture");
        let project = root.0.join(".claude/projects/fixture");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("s.jsonl"),
            jsonl(&[json!({
                "sessionId": "s",
                "timestamp": TS,
                "account_id": "a",
                "provider": "gmi",
                "message": { "id": "request", "model": MODEL, "usage": usage(100) },
            })]),
        )
        .unwrap();

        let result = collect(&ProviderInfo::new(
            "claude",
            "Claude Code",
            &root.0.join(".claude/projects").to_string_lossy(),
        ))
        .unwrap();
        assert!(result.installed, "the CLAUDE_DIR root exists");
        assert_eq!(
            result.data_path,
            root.0.join(".claude/projects").to_string_lossy()
        );
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 1);
        let s = &result.sessions[0];
        assert_eq!(s.id, "s");
        assert_eq!(s.name, "Claude session");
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
    fn one_map_accumulates_a_session_across_files_and_projects() {
        // claude.ts:14,59-60 — every file folds into ONE map, so a session
        // spread over project directories combines; first-seen order is the
        // session order.
        let root = TempDir::new("shared-map");
        let projects = root.0.join(".claude/projects");
        for (rel, rows) in [
            ("p1/a.jsonl", vec![row("s1", "1", 100), row("s2", "2", 10)]),
            ("p2/b.jsonl", vec![row("s1", "3", 50)]),
        ] {
            let path = projects.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, jsonl(&rows)).unwrap();
        }
        let result = collect(&ProviderInfo::new(
            "claude",
            "Claude Code",
            &projects.to_string_lossy(),
        ))
        .unwrap();
        assert!(result.error.is_none());
        assert_eq!(result.sessions.len(), 2);
        assert_eq!(result.sessions[0].id, "s1", "first-seen order");
        assert_eq!(total_tokens(&result.sessions[0].tokens), 150);
        assert_eq!(result.sessions[1].id, "s2");
        assert_eq!(total_tokens(&result.sessions[1].tokens), 10);
    }

    #[test]
    fn identical_request_records_dedupe_by_the_ts_signature() {
        // claude.ts:32-34 — the signature is [requestId, message.id ?? uuid,
        // timestamp, usage]; a repeated record counts once and never moves
        // the timestamps.
        let mut acc = IndexMap::new();
        let duplicate = row("c", "1", 100);
        let skipped = parse_claude_text(&jsonl(&[duplicate.clone(), duplicate]), &mut acc, "");
        assert_eq!(skipped, 0);
        let entry = acc.get("c").unwrap();
        assert_eq!(entry.buckets.summary().tokens.input, 100);
        // the FIRST record dates the session; the deduped duplicate never
        // re-dates it (claude.ts:33-38)
        let expected_ts = chrono::DateTime::parse_from_rfc3339(TS)
            .unwrap()
            .timestamp_millis();
        assert_eq!(entry.session.started_at, expected_ts);
        assert_eq!(entry.session.last_active_at, expected_ts);

        // a differing message id counts again even with identical usage
        let mut acc2 = IndexMap::new();
        parse_claude_text(
            &jsonl(&[row("c", "1", 100), row("c", "2", 100)]),
            &mut acc2,
            "",
        );
        assert_eq!(acc2.get("c").unwrap().buckets.summary().tokens.input, 200);
    }

    #[test]
    fn identical_request_fields_from_distinct_accounts_both_count() {
        let mut a = row("c", "1", 100);
        a["account_id"] = json!("a");
        let mut b = a.clone();
        b["account_id"] = json!("b");
        let mut acc = IndexMap::new();
        parse_claude_text(&jsonl(&[a.clone(), b, a]), &mut acc, "");
        let summary = acc["c"].buckets.summary();
        assert_eq!(summary.tokens.input, 200);
        assert_eq!(summary.models.len(), 2);
    }

    #[test]
    fn line_gates_are_silent_and_malformed_lines_count() {
        // claude.ts:17-21 — a malformed line costs one skipped record; a row
        // without a truthy usage or a string session id is dropped silently.
        let mut acc = IndexMap::new();
        let skipped = parse_claude_text(
            &jsonl(&[
                json!({ "message": { "model": "m", "usage": usage(10) } }), // no sessionId
                json!({ "sessionId": "s", "timestamp": TS }),               // no usage
                json!({ "sessionId": "s", "message": { "usage": null } }),  // falsy usage
                row("s", "1", 10),
            ]),
            &mut acc,
            "",
        );
        assert_eq!(skipped, 0, "the gate skips are silent");
        assert_eq!(acc.get("s").unwrap().buckets.summary().tokens.input, 10);

        let mut acc2 = IndexMap::new();
        let text = format!("not json\n{}", row("s", "1", 10));
        let skipped = parse_claude_text(&text, &mut acc2, "");
        assert_eq!(skipped, 1);
        assert_eq!(acc2.get("s").unwrap().buckets.summary().tokens.input, 10);
    }

    #[test]
    fn cache_fields_split_and_negative_numbers_clamp_to_zero() {
        // claude.ts:11,42-43 — cache_read_input_tokens / cache_creation_input_tokens
        // map to cacheRead/cacheWrite, and num() clamps negatives at 0.
        let mut acc = IndexMap::new();
        parse_claude_text(
            &jsonl(&[json!({
                "sessionId": "s",
                "timestamp": TS,
                "message": {
                    "id": "1", "model": "m",
                    "usage": { "input_tokens": -5, "output_tokens": 20, "cache_read_input_tokens": 7, "cache_creation_input_tokens": 3 },
                },
            })]),
            &mut acc,
            "",
        );
        let summary = acc.get("s").unwrap().buckets.summary();
        assert_eq!(summary.tokens.input, 0);
        assert_eq!(summary.tokens.output, 20);
        assert_eq!(summary.tokens.cache_read, 7);
        assert_eq!(summary.tokens.cache_write, 3);
    }

    #[test]
    fn message_metadata_wins_over_line_level() {
        // claude.ts:44-46 — account/provider come from the message first, then
        // the line; the model comes only from the message.
        let mut acc = IndexMap::new();
        parse_claude_text(
            &jsonl(&[json!({
                "sessionId": "s",
                "timestamp": TS,
                "account_id": "line-account",
                "provider": "line-prov",
                "message": {
                    "id": "1", "model": "msg-model",
                    "account_id": "msg-account",
                    "provider": "msg-prov",
                    "usage": usage(10),
                },
            })]),
            &mut acc,
            "",
        );
        let summary = acc.get("s").unwrap().buckets.summary();
        assert_eq!(summary.models[0].model, "msg-model");
        assert_eq!(summary.models[0].provider.as_deref(), Some("msg-prov"));
        let expected =
            account_from_metadata("claude", &json!({ "account_id": "msg-account" })).unwrap();
        assert_eq!(summary.models[0].account.as_ref(), Some(&expected));
    }

    #[test]
    fn unreadable_records_surface_in_the_collect_error() {
        // claude.ts:73 — `${skipped} Claude record(s) could not be read`.
        let root = TempDir::new("skipped");
        let project = root.0.join(".claude/projects/fixture");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("s.jsonl"),
            format!("bad\nalso bad\n{}", row("s", "1", 100)),
        )
        .unwrap();
        let result = collect(&ProviderInfo::new(
            "claude",
            "Claude Code",
            &root.0.join(".claude/projects").to_string_lossy(),
        ))
        .unwrap();
        assert_eq!(
            result.error.as_deref(),
            Some("2 Claude record(s) could not be read")
        );
        assert_eq!(result.sessions.len(), 1);
    }

    #[test]
    fn installed_probes_the_root_and_the_walk_gates_on_projects() {
        // claude.ts:9,54-55 — installed probes CLAUDE_DIR; the walk starts
        // only when PROJECTS_DIR exists (a bare root is installed but empty).
        let root = TempDir::new("gates");
        let result = collect(&ProviderInfo::new(
            "claude",
            "Claude Code",
            &root.0.join("absent/projects").to_string_lossy(),
        ))
        .unwrap();
        assert!(!result.installed);
        assert!(result.error.is_none());
        assert!(result.sessions.is_empty());

        std::fs::create_dir_all(root.0.join(".claude")).unwrap();
        let bare = collect(&ProviderInfo::new(
            "claude",
            "Claude Code",
            &root.0.join(".claude/projects").to_string_lossy(),
        ))
        .unwrap();
        assert!(bare.installed, "the root exists even without projects/");
        assert!(bare.error.is_none());
        assert!(bare.sessions.is_empty());
    }

    #[test]
    fn only_jsonl_files_are_walked() {
        // claude.ts:59 — the walk matches /\.jsonl$/.
        let root = TempDir::new("walk");
        let project = root.0.join(".claude/projects/fixture");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("s.json"), jsonl(&[row("s", "1", 100)])).unwrap();
        std::fs::write(project.join("notes.txt"), "nope").unwrap();
        std::fs::write(project.join("real.jsonl"), jsonl(&[row("s", "1", 100)])).unwrap();
        let result = collect(&ProviderInfo::new(
            "claude",
            "Claude Code",
            &root.0.join(".claude/projects").to_string_lossy(),
        ))
        .unwrap();
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(total_tokens(&result.sessions[0].tokens), 100);
    }
}
