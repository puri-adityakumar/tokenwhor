//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/grok.ts`.
//!
//! Grok CLI — `$GROK_HOME ?? ~/.grok`, sessions under `sessions/<url-encoded
//! cwd>/<session id>/`. Two rules that matter:
//!
//! - **subagent sessions are skipped, not double-counted**: a subagent runs
//!   as its own session directory, and its usage is already inside the parent
//!   turn that spawned it (parent modelCalls = its own + the children's), so
//!   counting the child session too would double it — any directory whose
//!   basename appears under a parent's `subagents/` is dropped.
//! - the token convention: Grok's `inputTokens` INCLUDES the cached prompt
//!   (read AND write) and its `totalTokens` is exactly input + output, so
//!   both cache buckets are taken out of input here to keep the buckets
//!   summing to Grok's own total. Reasoning stays inside output;
//!   normalization splits it out.
//!
//! Cost arrives in TICKS (10^10 per USD); a non-negative tick count is a
//! reported cost, anything else falls to estimation. `turn_completed` usage
//! is per turn (not cumulative), and `usage.json` only exists for some
//! sessions — it repeats what updates.jsonl records and is read ONLY when the
//! log carries no turn_completed line at all.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value as Json;
use tokenwhor_core::types::{
    DayBasis, HarnessId, HarnessResult, ModelBasis, ProviderInfo, SessionUsage, TokenBreakdown,
};

use super::jsonl_agents::parse_iso_like;
use super::registry::env_or;
use crate::attribution::{account_from_metadata, js_to_string, truthy, upstream_from_metadata};
use crate::files::map_files;
use crate::usage_buckets::UsageBuckets;

/// xAI reports cost in ticks: 10^10 ticks to the dollar (grok.ts:14).
const TICKS_PER_USD: f64 = 1e10;

/// TS `num` (grok.ts:10): a finite number clamped at 0, everything else 0.
fn num(v: Option<&Json>) -> i64 {
    match v.and_then(Json::as_f64) {
        Some(f) if f.is_finite() => f.max(0.0) as i64,
        _ => 0,
    }
}

/// TS `time` (grok.ts:11): a JSON number is epoch ms as-is (finite only); a
/// string goes through `Date.parse(v) || 0`.
fn time(v: Option<&Json>) -> i64 {
    match v {
        Some(Json::Number(n)) => n
            .as_f64()
            .filter(|f| f.is_finite())
            .map(|f| f as i64)
            .unwrap_or(0),
        Some(Json::String(s)) => parse_iso_like(s).unwrap_or(0),
        _ => 0,
    }
}

/// TS `grokTokens` (grok.ts:22): both cache buckets are decremented out of
/// input (clamped at 0) so the five buckets still sum to Grok's own total.
pub fn grok_tokens(u: &Json) -> TokenBreakdown {
    let cache_read = num(u.get("cachedReadTokens"));
    let cache_write = num(u.get("cacheCreationTokens"));
    TokenBreakdown {
        input: (num(u.get("inputTokens")) - cache_read - cache_write).max(0),
        output: num(u.get("outputTokens")),
        cache_read,
        cache_write,
        reasoning: num(u.get("reasoningTokens")),
    }
}

/// TS `Turn` (grok.ts:30): one per-turn usage record.
struct Turn {
    key: String,
    ts: i64,
    usage: Json,
}

/// `turn_completed` usage is per turn, not cumulative (TS `turnsFromUpdates`,
/// grok.ts:33). Only lines containing the marker substring are parsed.
fn turns_from_updates(text: &str) -> (Vec<Turn>, usize) {
    let mut turns: Vec<Turn> = Vec::new();
    let mut skipped = 0usize;
    for line in text.split('\n') {
        // The log is mostly streamed chunks; only parse the lines that can
        // carry usage.
        if !line.contains("\"turn_completed\"") {
            continue;
        }
        let Ok(j) = serde_json::from_str::<Json>(line) else {
            skipped += 1;
            continue;
        };
        let Some(update) = j.pointer("/params/update").filter(|v| !v.is_null()) else {
            continue;
        };
        if update.get("sessionUpdate").and_then(Json::as_str) != Some("turn_completed") {
            continue;
        }
        let Some(usage) = update
            .get("usage")
            .filter(|u| truthy(u) && matches!(u, Json::Object(_) | Json::Array(_)))
        else {
            continue;
        };
        let meta = j.pointer("/params/_meta").filter(|v| !v.is_null());
        // `num(meta.agentTimestampMs) || num(j.timestamp) * 1000` — the
        // updates timestamp is SECONDS
        let agent_ts = num(meta.and_then(|m| m.get("agentTimestampMs")));
        let ts = if agent_ts > 0 {
            agent_ts
        } else {
            num(j.get("timestamp")) * 1000
        };
        // `String(meta.eventId ?? update.prompt_id ?? `${ts}:${index}`)`
        let key = meta
            .and_then(|m| m.get("eventId"))
            .filter(|v| !v.is_null())
            .and_then(js_to_string)
            .or_else(|| {
                update
                    .get("prompt_id")
                    .filter(|v| !v.is_null())
                    .and_then(js_to_string)
            })
            .unwrap_or_else(|| format!("{ts}:{}", turns.len()));
        turns.push(Turn {
            key,
            ts,
            usage: usage.clone(),
        });
    }
    (turns, skipped)
}

/// The `usage.json` fallback (TS `turnsFromUsageFile`, grok.ts:50).
fn turns_from_usage_file(raw: Option<&Json>) -> Vec<Turn> {
    let turns = raw
        .and_then(|r| r.get("turns"))
        .filter(|v| !v.is_null())
        .and_then(Json::as_array);
    turns
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, t)| Turn {
            // `turn:${t?.turnNumber ?? i}` — the raw value stringified
            key: format!(
                "turn:{}",
                t.get("turnNumber")
                    .filter(|v| !v.is_null())
                    .and_then(js_to_string)
                    .unwrap_or_else(|| i.to_string())
            ),
            ts: time(t.get("endedAt")),
            usage: t.clone(),
        })
        .collect()
}

/// The TS return shape `{ session, skipped }` of `parseGrokSession`.
pub struct ParsedGrokSession {
    pub session: Option<SessionUsage>,
    pub skipped: usize,
}

/// Parse one session directory's records (TS `parseGrokSession`, grok.ts:55).
pub fn parse_grok_session(
    dir_name: &str,
    summary: &Json,
    updates: &str,
    usage_file: Option<&Json>,
) -> ParsedGrokSession {
    let (parsed_turns, skipped) = turns_from_updates(updates);
    // usage.json only exists for some sessions and repeats what updates.jsonl
    // records — it backs up a log with no turn_completed lines at all
    let turns = if !parsed_turns.is_empty() {
        parsed_turns
    } else {
        turns_from_usage_file(usage_file)
    };
    let account = account_from_metadata("grok", summary).or_else(|| {
        account_from_metadata(
            "grok",
            summary
                .get("info")
                .filter(|v| !v.is_null())
                .unwrap_or(&Json::Null),
        )
    });
    let provider = upstream_from_metadata(summary).unwrap_or_else(|| "xai".to_string());
    let fallback_model = summary
        .get("current_model_id")
        .and_then(Json::as_str)
        .filter(|m| !m.is_empty())
        .unwrap_or("unknown")
        .to_string();
    let mut buckets = UsageBuckets::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut started_at = time(summary.get("created_at"));
    let mut last_active_at = time(summary.get("updated_at"));
    for turn in turns {
        if !seen.insert(turn.key.clone()) {
            continue;
        }
        if turn.ts > 0 {
            started_at = if started_at != 0 {
                started_at.min(turn.ts)
            } else {
                turn.ts
            };
            last_active_at = last_active_at.max(turn.ts);
        }
        // per-model split when present, else the turn's own usage under its
        // primary model (or the summary's current model)
        let model_usage = turn
            .usage
            .get("modelUsage")
            .filter(|m| truthy(m) && m.as_object().is_some_and(|o| !o.is_empty()));
        let entries: Box<dyn Iterator<Item = (String, &Json)>> = match model_usage {
            Some(map) => Box::new(map.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v))),
            None => Box::new(std::iter::once((
                turn.usage
                    .get("primaryModelId")
                    .and_then(Json::as_str)
                    .unwrap_or(&fallback_model)
                    .to_string(),
                &turn.usage,
            ))),
        };
        for (model, u) in entries {
            let ticks = u.get("costUsdTicks").and_then(Json::as_f64);
            let cost = ticks
                .filter(|t| t.is_finite() && *t >= 0.0)
                .map(|t| t / TICKS_PER_USD);
            buckets.add(
                &model,
                Some(&provider),
                account.clone(),
                grok_tokens(u),
                Some(turn.ts),
                cost,
            );
        }
    }
    let summary_usage = buckets.summary();
    if summary_usage.models.is_empty() {
        return ParsedGrokSession {
            session: None,
            skipped,
        };
    }
    let title = summary
        .get("session_summary")
        .and_then(Json::as_str)
        .map(str::trim)
        .unwrap_or("");
    let project = summary
        .pointer("/info/cwd")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();
    let mut accounts: HashSet<Option<String>> = HashSet::new();
    for m in &summary_usage.models {
        accounts.insert(m.account.as_ref().map(|a| a.id.clone()));
    }
    let account = if accounts.len() == 1 {
        summary_usage.models.first().and_then(|m| m.account.clone())
    } else {
        None
    };
    let id = summary
        .pointer("/info/id")
        .and_then(Json::as_str)
        .filter(|id| !id.is_empty())
        .unwrap_or(dir_name)
        .to_string();
    let daily = summary_usage.daily;
    let session = SessionUsage {
        id,
        harness: HarnessId::new("grok"),
        account,
        model_basis: Some(ModelBasis::Request),
        // `title.slice(0, 60)` — UTF-16 units; chars().take matches for text
        name: if title.is_empty() {
            "Grok session".to_string()
        } else {
            title.chars().take(60).collect()
        },
        project,
        model: summary_usage.models[0].model.clone(),
        started_at,
        last_active_at: if last_active_at != 0 {
            last_active_at
        } else {
            started_at
        },
        tokens: summary_usage.tokens,
        cost_usd: summary_usage.cost_usd,
        cost_source: summary_usage.cost_source,
        models: summary_usage.models,
        daily: daily.clone(),
        day_basis: Some(if daily.is_some() {
            DayBasis::Request
        } else {
            DayBasis::Session
        }),
        reported: None,
    };
    ParsedGrokSession {
        session: Some(session),
        skipped,
    }
}

/// `sessions/<url-encoded cwd>/<session id>/` (TS `sessionDirs`, grok.ts:106).
/// The TS walks in readdir order; this port sorts each level so identical
/// trees produce identical session order (the files.ts precedent).
fn session_dirs(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    let mut projects: Vec<std::fs::DirEntry> = std::fs::read_dir(root)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .collect();
    projects.sort_by_key(|e| e.file_name());
    for project in projects {
        let mut sessions: Vec<std::fs::DirEntry> = std::fs::read_dir(project.path())?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .collect();
        sessions.sort_by_key(|e| e.file_name());
        for session in sessions {
            dirs.push(session.path());
        }
    }
    Ok(dirs)
}

/// TS `makeGrokProvider(home).load()` (grok.ts:115) — parameterized for
/// tests; the registry collector is [`collect`]. `installed` probes the HOME
/// directory while `data_path` is the sessions dir inside it, like the TS.
pub fn load_grok(home: &Path) -> HarnessResult {
    load_sessions(home, &home.join("sessions"))
}
fn load_sessions(home: &Path, sessions_dir: &Path) -> HarnessResult {
    let mut result = HarnessResult {
        id: HarnessId::new("grok"),
        name: "Grok CLI".to_string(),
        installed: home.exists(),
        data_path: sessions_dir.to_string_lossy().into_owned(),
        sessions: Vec::new(),
        error: None,
        coverage: None,
        quotas: None,
    };
    if !sessions_dir.exists() {
        return result;
    }
    let mut skipped = 0usize;
    let dirs = match session_dirs(sessions_dir) {
        Ok(dirs) => dirs,
        Err(_) => {
            skipped += 1;
            Vec::new()
        }
    };
    // A subagent runs as its own session, and its usage is already inside the
    // parent turn that spawned it — counting the child session too would
    // double it. Any directory named under a parent's subagents/ is a child.
    let mut children: HashSet<String> = HashSet::new();
    for dir in &dirs {
        let sub = dir.join("subagents");
        if !sub.exists() {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&sub) {
            for entry in entries.flatten() {
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
                    && let Some(name) = entry.file_name().to_str()
                {
                    children.insert(name.to_string());
                }
            }
        }
    }
    let parents: Vec<PathBuf> = dirs
        .into_iter()
        .filter(|d| {
            d.file_name()
                .and_then(|n| n.to_str())
                .is_none_or(|name| !children.contains(name))
        })
        .collect();
    let parsed = map_files(parents, parse_grok_dir, 8);
    for outcome in parsed {
        match outcome {
            Ok((session, dir_skipped)) => {
                skipped += dir_skipped;
                if let Some(session) = session {
                    result.sessions.push(session);
                }
            }
            Err(()) => skipped += 1,
        }
    }
    if skipped > 0 {
        result.error = Some(format!("{skipped} Grok CLI record(s) could not be read"));
    }
    result
}

/// One session directory (the TS mapFiles callback, grok.ts:136-147). A
/// MISSING summary.json is a silent skip (`if (!summary) return`); an
/// UNREADABLE or unparsable one is a skipped record.
fn parse_grok_dir(dir: &Path) -> Result<(Option<SessionUsage>, usize), ()> {
    let summary = read_json(&dir.join("summary.json"))?.unwrap_or_default();
    if summary.is_null() {
        return Ok((None, 0));
    }
    let updates = std::fs::read_to_string(dir.join("updates.jsonl")).unwrap_or_default();
    let usage = if updates.contains("\"turn_completed\"") {
        None
    } else {
        read_json(&dir.join("usage.json"))?
    };
    let dir_name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    let parsed = parse_grok_session(&dir_name, &summary, &updates, usage.as_ref());
    Ok((parsed.session, parsed.skipped))
}

/// TS `readJson` (grok.ts:100): a missing file is Ok(None); anything
/// unparsable throws (the caller's per-directory catch).
fn read_json(path: &Path) -> Result<Option<Json>, ()> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => return Ok(None),
    };
    serde_json::from_str(&text).map(Some).map_err(|_| ())
}

/// The `$GROK_HOME ?? ~/.grok` home directory (grok.ts:155).
fn grok_home() -> PathBuf {
    env_or("GROK_HOME", &[".grok"])
}

/// The collector registered in [`super::registry`] (TS `grokProvider`, the
/// module-level `makeGrokProvider(GROK_HOME ?? ~/.grok)`). The registry probe
/// path is the sessions dir; the home is its parent.
pub fn collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    let home = Path::new(&info.data_path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(grok_home);
    Ok(load_sessions(&home, Path::new(&info.data_path)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokenwhor_core::normalize::normalize_result;
    use tokenwhor_core::types::{CoverageStatus, ProviderInfo, total_tokens};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tokenwhor-grok-test-{tag}-{}", std::process::id()));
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

    const NOW: i64 = 1_700_000_000_000;
    const TS_ISO: &str = "2023-11-14T22:13:20.000Z";

    /// backend.test.ts:959 `grokUsage` — the wire shape with ticks.
    fn grok_usage() -> Json {
        json!({
            "inputTokens": 1000, "outputTokens": 100, "totalTokens": 1100,
            "cachedReadTokens": 600, "cacheCreationTokens": 0, "reasoningTokens": 40,
            "costUsdTicks": 250_000_000u64,
        })
    }

    /// backend.test.ts:958 `turn` — an updates.jsonl line (SECONDS timestamp).
    fn turn_line(id: &str, at: i64, usage: Json) -> Json {
        json!({
            "timestamp": at / 1000, "method": "_x.ai/session/update",
            "params": { "sessionId": "s", "update": {
                "sessionUpdate": "turn_completed", "prompt_id": id, "usage": usage,
            }, "_meta": { "eventId": id, "agentTimestampMs": at } },
        })
    }

    /// The TS tests assert through `R([...])` — normalizeResult's
    /// disjointize moves reasoning out of output, which changes the buckets
    /// (grok keeps reasoning INSIDE output pre-normalization).
    fn norm(session: SessionUsage) -> SessionUsage {
        let provider = ProviderInfo::new("grok", "Grok CLI", "");
        let raw = HarnessResult {
            id: HarnessId::new("grok"),
            name: "Grok CLI".to_string(),
            data_path: String::new(),
            installed: true,
            sessions: vec![session],
            error: None,
            coverage: None,
            quotas: None,
        };
        normalize_result(raw, &provider).sessions.remove(0)
    }

    fn jsonl(rows: &[Json]) -> String {
        rows.iter()
            .map(|r| serde_json::to_string(r).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    }

    #[test]
    fn cache_leaves_input_reasoning_splits_out_of_output() {
        // Ported from the TS backend test (backend.test.ts:965).
        let parsed = parse_grok_session(
            "s",
            &json!({ "info": { "id": "s", "cwd": "/moonbase-bakery" }, "created_at": TS_ISO }),
            &jsonl(&[turn_line(
                "t1",
                NOW,
                json!({ "modelUsage": { "grok-4.5-build": grok_usage() } }),
            )]),
            None,
        );
        let session = norm(parsed.session.unwrap());
        assert_eq!(
            session.tokens,
            TokenBreakdown {
                input: 400,
                output: 60,
                cache_read: 600,
                cache_write: 0,
                reasoning: 40,
            }
        );
        // the buckets sum to Grok's own totalTokens
        assert_eq!(total_tokens(&session.tokens), 1100);
        // default provider is xai
        assert_eq!(session.models[0].provider.as_deref(), Some("xai"));
        // ticks are a REPORTED cost: 250e6 / 1e10 = 0.025
        assert_eq!(
            session.cost_source,
            tokenwhor_core::types::CostSource::Reported
        );
        assert!((session.cost_usd.unwrap() - 0.025).abs() < 1e-12);
        assert_eq!(session.day_basis, Some(DayBasis::Request));
        assert_eq!(session.project, "/moonbase-bakery");
        assert_eq!(session.model, "grok-4.5-build");
    }

    #[test]
    fn turns_add_up_repeats_count_once_and_models_keep_their_own_share() {
        // Ported from the TS backend test (backend.test.ts:975).
        let second = json!({
            "inputTokens": 50, "outputTokens": 5, "totalTokens": 55,
            "modelUsage": { "grok-4.6-build": {
                "inputTokens": 50, "outputTokens": 5, "totalTokens": 55,
            }},
        });
        let parsed = parse_grok_session(
            "s",
            &json!({ "info": { "id": "s" } }),
            &jsonl(&[
                turn_line(
                    "t1",
                    NOW,
                    json!({ "modelUsage": { "grok-4.5-build": grok_usage() } }),
                ),
                // the exact same event replayed: eventId dedupe drops it
                turn_line(
                    "t1",
                    NOW,
                    json!({ "modelUsage": { "grok-4.5-build": grok_usage() } }),
                ),
                turn_line("t2", NOW, second),
            ]),
            None,
        );
        let session = norm(parsed.session.unwrap());
        assert_eq!(total_tokens(&session.tokens), 1155);
        assert_eq!(
            session
                .models
                .iter()
                .map(|m| m.model.as_str())
                .collect::<Vec<_>>(),
            vec!["grok-4.5-build", "grok-4.6-build"],
            "sorted by total tokens descending"
        );
    }

    #[test]
    fn subagent_sessions_are_skipped_and_usage_json_backs_up_a_missing_log() {
        // Ported from the TS backend test (backend.test.ts:984).
        let home = TempDir::new("subagents");
        let sessions = home.0.join("sessions/%2Fteapot-cli");
        let write = |rel: &str, body: &str| {
            let path = sessions.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        write(
            "parent/summary.json",
            &serde_json::to_string(&json!({ "info": { "id": "parent" } })).unwrap(),
        );
        write(
            "parent/updates.jsonl",
            &jsonl(&[turn_line(
                "p1",
                NOW,
                json!({ "modelUsage": { "grok-4.5-build": grok_usage() } }),
            )]),
        );
        // the child session directory inside parent/subagents marks the
        // same-named top-level session as a subagent
        std::fs::create_dir_all(sessions.join("parent/subagents/child")).unwrap();
        write(
            "child/summary.json",
            &serde_json::to_string(&json!({ "info": { "id": "child" } })).unwrap(),
        );
        write(
            "child/updates.jsonl",
            &jsonl(&[turn_line(
                "c1",
                NOW,
                json!({ "modelUsage": { "grok-4.5-build": grok_usage() } }),
            )]),
        );
        // no updates.jsonl at all: usage.json carries the turns
        write(
            "older/summary.json",
            &serde_json::to_string(&json!({
                "info": { "id": "older" }, "current_model_id": "grok-4.5-build",
            }))
            .unwrap(),
        );
        write(
            "older/usage.json",
            &serde_json::to_string(&json!({
                "turns": [{ "turnNumber": 1, "endedAt": TS_ISO,
                            "inputTokens": 70, "outputTokens": 7, "totalTokens": 77 }],
            }))
            .unwrap(),
        );

        let result = load_grok(&home.0);
        assert!(result.error.is_none(), "{:?}", result.error);
        let mut ids: Vec<&str> = result.sessions.iter().map(|s| s.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, vec!["older", "parent"], "the child is skipped");
        let normalized: Vec<SessionUsage> = result.sessions.clone().into_iter().map(norm).collect();
        let older = normalized.iter().find(|s| s.id == "older").unwrap();
        // usage.json fallback + current_model_id as the model
        assert_eq!(older.model, "grok-4.5-build");
        assert_eq!(total_tokens(&older.tokens), 77);
        assert_eq!(
            total_tokens(&normalized.iter().find(|s| s.id == "parent").unwrap().tokens),
            1100
        );
        assert_eq!(
            normalized
                .iter()
                .map(|s| total_tokens(&s.tokens))
                .sum::<i64>(),
            1177
        );
    }

    #[test]
    fn the_backend_fixture_session_scans_to_one_ok_session_of_100_tokens() {
        // Ported from the TS loadAll integration fixture (backend.test.ts:892).
        let home = TempDir::new("fixture");
        let session = home.0.join("sessions/%2Ffixture/s");
        std::fs::create_dir_all(&session).unwrap();
        std::fs::write(
            session.join("summary.json"),
            serde_json::to_string(&json!({
                "info": { "id": "s", "cwd": "" }, "account_id": "a", "created_at": TS_ISO,
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            session.join("updates.jsonl"),
            jsonl(&[json!({
                "timestamp": NOW / 1000, "method": "_x.ai/session/update",
                "params": { "sessionId": "s", "update": {
                    "sessionUpdate": "turn_completed", "usage": {
                        "inputTokens": 100, "outputTokens": 0, "totalTokens": 100,
                        "modelUsage": { "gpt-5": { "inputTokens": 100, "outputTokens": 0, "totalTokens": 100 } },
                    },
                }, "_meta": { "eventId": "s-1", "agentTimestampMs": NOW } },
            })]),
        )
        .unwrap();

        let raw = load_grok(&home.0);
        assert!(raw.error.is_none(), "{:?}", raw.error);
        assert!(raw.installed);
        let info = ProviderInfo::new("grok", "Grok CLI", &raw.data_path);
        let result = normalize_result(raw, &info);
        assert_eq!(result.coverage.as_ref().unwrap().status, CoverageStatus::Ok);
        assert_eq!(result.sessions.len(), 1);
        let s = &result.sessions[0];
        assert_eq!(total_tokens(&s.tokens), 100);
        assert_eq!(result.coverage.as_ref().unwrap().account_tokens, 100);
        assert_eq!(s.models[0].provider.as_deref(), Some("xai"));
        assert_eq!(s.models[0].model, "gpt-5");
        assert_eq!(s.name, "Grok session");
    }

    #[test]
    fn the_home_override_directs_the_scan_and_install_detection_probes_home() {
        // the ask's $GROK_HOME rule: the registry probe path is
        // $GROK_HOME/sessions and collect() derives the home from it
        let home = TempDir::new("override");
        let session = home.0.join("sessions/%2Fproj/abc");
        std::fs::create_dir_all(&session).unwrap();
        std::fs::write(
            session.join("summary.json"),
            serde_json::to_string(&json!({ "info": { "id": "abc" } })).unwrap(),
        )
        .unwrap();
        std::fs::write(
            session.join("updates.jsonl"),
            jsonl(&[turn_line(
                "t",
                NOW,
                json!({ "modelUsage": { "grok-4": grok_usage() } }),
            )]),
        )
        .unwrap();

        // data_path = <home>/sessions, exactly what the registry computes for
        // $GROK_HOME=<home>
        let info = ProviderInfo::new(
            "grok",
            "Grok CLI",
            &home.0.join("sessions").to_string_lossy(),
        );
        let result = collect(&info).unwrap();
        assert!(result.installed, "installed probes the HOME dir");
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(result.sessions[0].id, "abc");
        assert_eq!(total_tokens(&norm(result.sessions[0].clone()).tokens), 1100);

        // home present but no sessions dir: installed, empty, no error
        let bare = TempDir::new("bare-home");
        std::fs::create_dir_all(bare.0.join(".grok")).unwrap();
        let result = load_grok(&bare.0.join(".grok"));
        assert!(result.installed);
        assert!(result.sessions.is_empty());
        assert!(result.error.is_none());
        // a missing home is not installed
        assert!(!load_grok(&home.0.join("absent")).installed);
    }

    #[test]
    fn ids_names_and_titles_follow_the_fallback_chain() {
        // no info.id -> the directory name; a long title is cut at 60 chars;
        // empty title -> the default name
        let long_title: String = "x".repeat(80);
        let parsed = parse_grok_session(
            "dir-name",
            &json!({
                "info": { "cwd": "/w" },
                "session_summary": format!(" {long_title} "),
                "current_model_id": "grok-4",
            }),
            &jsonl(&[turn_line(
                "t",
                NOW,
                json!({ "inputTokens": 5, "outputTokens": 0, "totalTokens": 5 }),
            )]),
            None,
        );
        let session = parsed.session.unwrap();
        assert_eq!(session.id, "dir-name");
        assert_eq!(session.name.chars().count(), 60, "title trimmed and sliced");
        // the summary's provider evidence beats the xai default
        let parsed = parse_grok_session(
            "d",
            &json!({ "info": { "id": "d" }, "provider": "gmi" }),
            &jsonl(&[turn_line(
                "t",
                NOW,
                json!({ "inputTokens": 5, "outputTokens": 0, "totalTokens": 5 }),
            )]),
            None,
        );
        assert_eq!(
            parsed.session.unwrap().models[0].provider.as_deref(),
            Some("gmi")
        );
        // usage without modelUsage and without primaryModelId -> fallbackModel
        let parsed = parse_grok_session(
            "d",
            &json!({ "info": { "id": "d" }, "current_model_id": "grok-4.5-build" }),
            &jsonl(&[turn_line(
                "t",
                NOW,
                json!({ "inputTokens": 5, "outputTokens": 0, "totalTokens": 5 }),
            )]),
            None,
        );
        assert_eq!(parsed.session.unwrap().models[0].model, "grok-4.5-build");
        // no turns and no usage file -> no session at all
        let parsed = parse_grok_session("d", &json!({ "info": { "id": "d" } }), "", None);
        assert!(parsed.session.is_none());
        assert_eq!(parsed.skipped, 0);
    }

    #[test]
    fn usage_file_turns_dedupe_by_turn_number_and_estimate_when_no_ticks() {
        let usage = json!({
            "turns": [
                { "turnNumber": 1, "endedAt": TS_ISO, "inputTokens": 1_000_000, "outputTokens": 0 },
                // same turnNumber: deduped (turn:1)
                { "turnNumber": 1, "endedAt": TS_ISO, "inputTokens": 1_000_000, "outputTokens": 0 },
                // no turnNumber: indexed key turn:2 (counting the deduped once)
                { "endedAt": TS_ISO, "inputTokens": 500_000, "outputTokens": 0 },
            ]
        });
        let parsed = parse_grok_session(
            "d",
            &json!({ "info": { "id": "d" }, "current_model_id": "gpt-5" }),
            "",
            Some(&usage),
        );
        let session = parsed.session.unwrap();
        // 1.5M input on gpt-5 at xai... no — the default provider is xai, and
        // xai has no multiplier entry -> assumed list price
        assert_eq!(session.tokens.input, 1_500_000);
        assert_eq!(
            session.cost_source,
            tokenwhor_core::types::CostSource::Assumed,
            "xai has no multiplier entry: list price assumed"
        );
        assert!((session.cost_usd.unwrap() - 1_500_000.0 * 1.25 / 1e6).abs() < 1e-12);
        // endedAt timestamps produce day slices: the basis is request
        assert_eq!(session.day_basis, Some(DayBasis::Request));
        assert!(session.daily.is_some());
    }

    #[test]
    fn streamed_chunks_are_ignored_and_bad_marker_lines_skip() {
        // lines without the marker substring are never parsed (even if broken)
        let text = jsonl(&[
            json!({ "timestamp": NOW / 1000, "method": "_x.ai/session/update",
                    "params": { "update": { "sessionUpdate": "tool_call" } } }),
            turn_line(
                "t1",
                NOW,
                json!({ "inputTokens": 10, "outputTokens": 0, "totalTokens": 10 }),
            ),
        ]) + "{\"turn_completed\": broken json\n";
        let parsed = parse_grok_session(
            "d",
            &json!({ "info": { "id": "d" }, "current_model_id": "gpt-5" }),
            &text,
            None,
        );
        assert_eq!(parsed.skipped, 1, "the broken marker line");
        assert_eq!(total_tokens(&parsed.session.unwrap().tokens), 10);
    }

    #[test]
    fn directories_without_summaries_skip_silently_but_bad_ones_count() {
        let home = TempDir::new("dirs");
        let sessions = home.0.join("sessions/p");
        std::fs::create_dir_all(sessions.join("ok")).unwrap();
        std::fs::create_dir_all(sessions.join("no-summary")).unwrap();
        std::fs::create_dir_all(sessions.join("bad-summary")).unwrap();
        std::fs::write(
            sessions.join("ok/summary.json"),
            "{\"info\":{\"id\":\"ok\"}}",
        )
        .unwrap();
        std::fs::write(
            sessions.join("ok/updates.jsonl"),
            jsonl(&[turn_line(
                "t",
                NOW,
                json!({ "inputTokens": 10, "outputTokens": 0, "totalTokens": 10 }),
            )]),
        )
        .unwrap();
        // a summary that exists but is not JSON is a skipped RECORD
        std::fs::write(sessions.join("bad-summary/summary.json"), "{nope").unwrap();

        let result = load_grok(&home.0);
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(result.sessions[0].id, "ok");
        assert_eq!(
            result.error.as_deref(),
            Some("1 Grok CLI record(s) could not be read")
        );
    }
}
