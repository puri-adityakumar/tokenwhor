//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/codex.ts`.
//!
//! Codex CLI — `~/.codex/sessions/**/*.jsonl` rollout files plus the optional
//! `~/.codex/session_index.jsonl` thread-name index.
//!
//! Two conventions matter:
//!
//! - **cache is folded into `input_tokens`** by the API, so [`raw_tokens`]
//!   decrements the cached portion out of input and carries it in `cacheRead`
//!   (clamped at 0 — a cached count above input is malformed, never negative).
//! - counters are CUMULATIVE: `total_token_usage` repeats on every quota
//!   refresh, so only each increase is counted once; a counter RESET (any
//!   bucket going backwards) is not evidence that the whole new counter is
//!   new usage — the turn's `last_token_usage` is counted instead.
//!
//! `rate_limits` rides the same `token_count` events into
//! [`tokenwhor_core::quota::codex_quotas`]; the stale/expired rules live there
//! and in `quota_summary`, this collector only feeds them (and keeps the
//! newest observation per window via `latest_quotas`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde_json::{Value as Json, json};
use tokenwhor_core::quota::{codex_quotas, latest_quotas};
use tokenwhor_core::types::{
    AccountRef, CostSource, DayBasis, DaySlice, HarnessId, HarnessResult, ModelBasis, ModelUsage,
    ProviderInfo, QuotaSnapshot, SessionUsage, TokenBreakdown, add_tokens, empty_tokens,
    local_day_key, total_tokens,
};

use super::jsonl_agents::parse_iso_like;
use super::registry::env_then;
use crate::attribution::{account_from_metadata, attribution_key, truthy, upstream_from_metadata};
use crate::files::{map_files, walk_files};
use crate::pricing::estimate_cost_classified;

/// TS `num` (codex.ts:14): a finite number clamped at 0, everything else 0.
fn num(v: Option<&Json>) -> i64 {
    match v.and_then(Json::as_f64) {
        Some(f) if f.is_finite() => f.max(0.0) as i64,
        _ => 0,
    }
}

/// TS `rawTokens` (codex.ts:18): the API folds cached tokens into
/// `input_tokens`, so input is DECREMENTED by the cached portion and the
/// cache moves to its own bucket — the disjoint convention core expects.
fn raw_tokens(u: &Json) -> TokenBreakdown {
    let cached = num(u.get("cached_input_tokens"));
    TokenBreakdown {
        input: (num(u.get("input_tokens")) - cached).max(0),
        output: num(u.get("output_tokens")),
        cache_read: cached,
        cache_write: num(u.get("cache_write_input_tokens")),
        reasoning: num(u.get("reasoning_output_tokens")),
    }
}

/// The TS return shape `{ session, quotas, skipped }` of `parseCodexSession`.
pub struct ParsedCodexSession {
    pub session: Option<SessionUsage>,
    pub quotas: Vec<QuotaSnapshot>,
    pub skipped: usize,
}

struct ParserState {
    id: String,
    project: String,
    current_model: String,
    session_provider: Option<String>,
    current_account: Option<AccountRef>,
    started_at: i64,
    last_active_at: i64,
    skipped: usize,
    cumulative: Option<TokenBreakdown>,
    models: IndexMap<String, (String, Option<String>, Option<AccountRef>, TokenBreakdown)>,
    days: IndexMap<String, TokenBreakdown>,
    quotas: Vec<QuotaSnapshot>,
    seen: HashSet<String>,
}

impl ParserState {
    /// TS `add` (codex.ts:35): bucket under the current attribution key and,
    /// when timestamped, onto the day.
    fn add(&mut self, t: TokenBreakdown, ts: i64) {
        if total_tokens(&t) <= 0 {
            return;
        }
        let key = attribution_key(
            self.session_provider.as_deref(),
            &self.current_model,
            self.current_account.as_ref(),
        );
        let entry = self.models.entry(key).or_insert_with(|| {
            (
                self.current_model.clone(),
                self.session_provider.clone(),
                self.current_account.clone(),
                empty_tokens(),
            )
        });
        entry.3 = add_tokens(&entry.3, &t);
        if ts > 0 {
            let day = local_day_key(ts);
            let merged = self
                .days
                .get(&day)
                .map(|prev| add_tokens(prev, &t))
                .unwrap_or(t);
            self.days.insert(day, merged);
        }
    }
}

/// Parse one rollout file (TS `parseCodexSession`, codex.ts:26).
///
/// `Err(())` is the TS per-file catch: a bare `null` line makes `j.payload`
/// throw in TS, which loses the WHOLE file (one skipped record, no session,
/// no quotas) — so it is a file-level failure, not a per-line skip. (The
/// unit error is exactly that one failure mode; there is nothing finer to
/// distinguish.)
#[allow(clippy::result_unit_err)]
pub fn parse_codex_session(
    text: &str,
    thread_names: &HashMap<String, String>,
) -> Result<ParsedCodexSession, ()> {
    let mut st = ParserState {
        id: String::new(),
        project: String::new(),
        current_model: "unknown".to_string(),
        session_provider: None,
        current_account: None,
        started_at: 0,
        last_active_at: 0,
        skipped: 0,
        cumulative: None,
        models: IndexMap::new(),
        days: IndexMap::new(),
        quotas: Vec::new(),
        seen: HashSet::new(),
    };

    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(j) = serde_json::from_str::<Json>(line) else {
            st.skipped += 1;
            continue;
        };
        if j.is_null() {
            // `null.payload` throws in TS — the whole file is dropped
            return Err(());
        }
        let p = j
            .get("payload")
            .filter(|v| !v.is_null())
            .unwrap_or(&Json::Null);
        let ts = first_ts(&j, p);
        if ts > 0 {
            st.started_at = if st.started_at != 0 {
                st.started_at.min(ts)
            } else {
                ts
            };
            st.last_active_at = st.last_active_at.max(ts);
        }
        match j.get("type").and_then(Json::as_str) {
            Some("session_meta") => {
                // `id` is the thread this rollout file belongs to. A subagent
                // rollout restates its PARENT thread in `session_id` —
                // preferring that field stamped the child conversation with
                // the parent's session id, so one live session id was reported
                // twice and the merge then treated the child's real usage as a
                // smaller second reading of the parent's.
                if let Some(id) = p
                    .get("id")
                    .filter(|v| !v.is_null())
                    .or_else(|| p.get("session_id").filter(|v| !v.is_null()))
                    .and_then(Json::as_str)
                {
                    st.id = id.to_string();
                }
                if let Some(cwd) = p.get("cwd").and_then(Json::as_str) {
                    st.project = cwd.to_string();
                }
                st.session_provider = upstream_from_metadata(p).or(st.session_provider.take());
                st.current_account =
                    account_from_metadata("codex", p).or_else(|| st.current_account.take());
            }
            Some("turn_context") => {
                if let Some(model) = p
                    .get("model")
                    .and_then(Json::as_str)
                    .filter(|m| !m.is_empty())
                {
                    st.current_model = model.to_string();
                }
                st.session_provider = upstream_from_metadata(p).or(st.session_provider.take());
                st.current_account =
                    account_from_metadata("codex", p).or_else(|| st.current_account.take());
            }
            Some("event_msg") if p.get("type").and_then(Json::as_str) == Some("token_count") => {
                st.current_account =
                    account_from_metadata("codex", p).or_else(|| st.current_account.take());
                st.session_provider = upstream_from_metadata(p).or(st.session_provider.take());
                st.quotas.extend(codex_quotas(
                    p.get("rate_limits").unwrap_or(&Json::Null),
                    st.session_provider.as_deref(),
                    st.current_account.as_ref(),
                    ts,
                ));
                let Some(info) = p.get("info").filter(|i| truthy(i)) else {
                    continue;
                };
                if let Some(total_usage) = info.get("total_token_usage").filter(|u| truthy(u)) {
                    let total = raw_tokens(total_usage);
                    match st.cumulative {
                        None => st.add(total, ts),
                        Some(cumulative) => {
                            // Cumulative updates repeat on quota refreshes.
                            // Count each increase once. A bucket going
                            // backwards means the counter RESET.
                            let buckets = [
                                (total.input, cumulative.input),
                                (total.output, cumulative.output),
                                (total.cache_read, cumulative.cache_read),
                                (total.cache_write, cumulative.cache_write),
                                (total.reasoning, cumulative.reasoning),
                            ];
                            let reset = buckets.iter().any(|(t_v, c_v)| t_v < c_v);
                            if reset {
                                // A reset is not evidence that the entire new
                                // counter is new usage.
                                if let Some(last) =
                                    info.get("last_token_usage").filter(|u| truthy(u))
                                {
                                    st.add(raw_tokens(last), ts);
                                }
                            } else {
                                let delta = TokenBreakdown {
                                    input: (total.input - cumulative.input).max(0),
                                    output: (total.output - cumulative.output).max(0),
                                    cache_read: (total.cache_read - cumulative.cache_read).max(0),
                                    cache_write: (total.cache_write - cumulative.cache_write)
                                        .max(0),
                                    reasoning: (total.reasoning - cumulative.reasoning).max(0),
                                };
                                st.add(delta, ts);
                            }
                        }
                    }
                    st.cumulative = Some(total);
                } else if let Some(last) = info.get("last_token_usage").filter(|u| truthy(u)) {
                    // byte-exact with JSON.stringify([j.id ?? null,
                    // j.timestamp ?? null, info.last_token_usage])
                    let signature = serde_json::to_string(&json!([
                        j.get("id")
                            .filter(|v| !v.is_null())
                            .cloned()
                            .unwrap_or(Json::Null),
                        j.get("timestamp")
                            .filter(|v| !v.is_null())
                            .cloned()
                            .unwrap_or(Json::Null),
                        last,
                    ]))
                    .unwrap_or_default();
                    if !st.seen.insert(signature) {
                        continue;
                    }
                    st.add(raw_tokens(last), ts);
                }
            }
            _ => {}
        }
    }

    if st.id.is_empty() || st.models.is_empty() {
        return Ok(ParsedCodexSession {
            session: None,
            quotas: latest_quotas(&st.quotas),
            skipped: st.skipped,
        });
    }

    let mut parts: Vec<ModelUsage> = st
        .models
        .values()
        .map(|(model, provider, account, tokens)| {
            // Price disjoint counts even though the loader normalizes the raw
            // counts later.
            let priced = TokenBreakdown {
                output: (tokens.output - tokens.reasoning).max(0),
                ..*tokens
            };
            let estimate = estimate_cost_classified(provider.as_deref(), model, &priced);
            ModelUsage {
                model: model.clone(),
                provider: provider.clone(),
                account: account.clone(),
                tokens: *tokens,
                cost_usd: estimate.cost_usd,
                cost_source: estimate.cost_source,
                api_calls: None,
            }
        })
        .collect();
    parts.sort_by_key(|m| std::cmp::Reverse(total_tokens(&m.tokens)));

    let tokens = parts
        .iter()
        .fold(empty_tokens(), |acc, m| add_tokens(&acc, &m.tokens));
    let known: Vec<f64> = parts.iter().filter_map(|m| m.cost_usd).collect();
    let cost_usd = (!known.is_empty()).then(|| known.iter().sum());
    let cost_source = parts
        .iter()
        .fold(CostSource::Reported, |acc, m| acc.weakest(m.cost_source));

    let mut account_ids: HashSet<Option<String>> = HashSet::new();
    for m in &parts {
        account_ids.insert(m.account.as_ref().map(|a| a.id.clone()));
    }
    let account = if account_ids.len() == 1 {
        parts.first().and_then(|m| m.account.clone())
    } else {
        None
    };

    let mut daily: Option<Vec<DaySlice>> = None;
    if !st.days.is_empty() {
        let mut slices: Vec<DaySlice> = st
            .days
            .iter()
            .map(|(day, t)| DaySlice {
                day: day.clone(),
                tokens: *t,
                cost_usd: None,
                exact: None,
            })
            .collect();
        slices.sort_by(|a, b| a.day.cmp(&b.day));
        daily = Some(slices);
    }

    let name = thread_names
        .get(&st.id)
        .cloned()
        .or_else(|| {
            st.project
                .split('/')
                .rfind(|seg| !seg.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "Codex session".to_string());

    let session = SessionUsage {
        id: st.id,
        harness: HarnessId::new("codex"),
        account,
        model_basis: Some(ModelBasis::Request),
        name,
        project: st.project,
        model: parts.first().map(|m| m.model.clone()).unwrap_or_default(),
        started_at: st.started_at,
        last_active_at: st.last_active_at,
        tokens,
        cost_usd,
        cost_source,
        models: parts,
        daily,
        day_basis: Some(if st.days.is_empty() {
            DayBasis::Session
        } else {
            DayBasis::Request
        }),
        reported: None,
    };
    Ok(ParsedCodexSession {
        session: Some(session),
        quotas: latest_quotas(&st.quotas),
        skipped: st.skipped,
    })
}

/// `Date.parse(j.timestamp ?? p.timestamp ?? '')` — string values only; a
/// non-string (or unparsable) timestamp reads as NaN → 0.
fn first_ts(j: &Json, p: &Json) -> i64 {
    let raw = j
        .get("timestamp")
        .filter(|v| !v.is_null())
        .or_else(|| p.get("timestamp").filter(|v| !v.is_null()));
    match raw {
        Some(Json::String(s)) => parse_iso_like(s).unwrap_or(0),
        _ => 0,
    }
}

/// `~/.codex` (TS `CODEX_DATA_DIR ?? …`, codex.ts:159); the sessions dir and
/// the optional index live inside it.
fn codex_data_dir() -> PathBuf {
    env_then("CODEX_DATA_DIR", &[".codex"], &[])
}

/// TS `makeCodexProvider(dir).load()` (codex.ts:125) — parameterized for
/// tests; the registry collector is [`collect`]. `installed` probes the DATA
/// DIR while `data_path` is the sessions dir inside it, exactly like the TS.
pub fn load_codex(data_dir: &Path) -> HarnessResult {
    let sessions_dir = data_dir.join("sessions");
    let mut result = HarnessResult {
        id: HarnessId::new("codex"),
        name: "Codex CLI".to_string(),
        installed: data_dir.exists(),
        data_path: sessions_dir.to_string_lossy().into_owned(),
        sessions: Vec::new(),
        error: None,
        coverage: None,
        quotas: None,
    };
    if !sessions_dir.exists() {
        return result;
    }
    // optional thread-name index: id -> thread_name, both strings
    let mut names: HashMap<String, String> = HashMap::new();
    if let Ok(text) = std::fs::read_to_string(data_dir.join("session_index.jsonl")) {
        for line in text.split('\n') {
            if let Ok(j) = serde_json::from_str::<Json>(line)
                && let (Some(id), Some(thread_name)) = (
                    j.get("id").and_then(Json::as_str),
                    j.get("thread_name").and_then(Json::as_str),
                )
            {
                names.insert(id.to_string(), thread_name.to_string());
            }
        }
    }
    let mut skipped = 0usize;
    let mut quotas: Vec<QuotaSnapshot> = Vec::new();
    let files = match walk_files(&sessions_dir, |name| name.ends_with(".jsonl")) {
        Ok(files) => files,
        Err(_) => {
            skipped += 1;
            Vec::new()
        }
    };
    let parsed = map_files(files, |path| parse_one(path, &names), 8);
    for outcome in parsed {
        match outcome {
            Ok(parsed) => {
                skipped += parsed.skipped;
                if let Some(session) = parsed.session {
                    result.sessions.push(session);
                }
                quotas.extend(parsed.quotas);
            }
            Err(()) => skipped += 1,
        }
    }
    result.quotas = Some(latest_quotas(&quotas));
    if skipped > 0 {
        result.error = Some(format!("{skipped} Codex record(s) could not be read"));
    }
    result
}

/// One rollout file (the TS mapFiles callback, codex.ts:143-150).
fn parse_one(path: &Path, names: &HashMap<String, String>) -> Result<ParsedCodexSession, ()> {
    let bytes = std::fs::read(path).map_err(|_| ())?;
    parse_codex_session(&String::from_utf8_lossy(&bytes), names)
}

/// The collector registered in [`super::registry`] (TS `codexProvider`, the
/// module-level `makeCodexProvider(CODEX_DATA_DIR ?? ~/.codex)`). The
/// registry probe path is the sessions dir; the data dir is its parent.
pub fn collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    let data_dir = Path::new(&info.data_path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(codex_data_dir);
    Ok(load_codex(&data_dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::normalize::normalize_result;
    use tokenwhor_core::types::CoverageStatus;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tokenwhor-codex-test-{tag}-{}", std::process::id()));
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

    fn jsonl(rows: &[Json]) -> String {
        rows.iter()
            .map(|r| serde_json::to_string(r).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    }

    const TS_ISO: &str = "2023-11-14T22:13:20.000Z";
    const NOW: i64 = 1_700_000_000_000;

    /// backend.test.ts:48 `usage(input, output)` — the codex wire shape with
    /// cache folded into input.
    fn usage(input: i64) -> Json {
        json!({
            "input_tokens": input, "output_tokens": 0,
            "reasoning_output_tokens": 0, "cached_input_tokens": 0,
        })
    }

    fn event(payload: Json) -> Json {
        json!({ "type": "event_msg", "timestamp": TS_ISO, "payload": payload })
    }

    fn token_count(info: Json) -> Json {
        event(json!({ "type": "token_count", "info": info }))
    }

    fn meta() -> Json {
        json!({ "type": "session_meta", "timestamp": TS_ISO,
                "payload": { "id": "s", "model_provider": "gmi" } })
    }

    fn turn(model: &str, account_id: Option<&str>) -> Json {
        json!({
            "type": "turn_context", "timestamp": TS_ISO,
            "payload": { "model": model, "account_id": account_id },
        })
    }

    #[test]
    fn model_switches_and_repeated_cumulative_counters_do_not_duplicate() {
        // Ported from the TS backend test (backend.test.ts:361).
        let text = jsonl(&[
            meta(),
            turn("model-a", None),
            token_count(json!({ "total_token_usage": usage(100), "last_token_usage": usage(100) })),
            // the same cumulative count again (quota refresh): zero delta
            token_count(json!({ "total_token_usage": usage(100), "last_token_usage": usage(100) })),
            turn("model-b", None),
            token_count(json!({ "total_token_usage": usage(160), "last_token_usage": usage(60) })),
        ]);
        let parsed = parse_codex_session(&text, &HashMap::new()).unwrap();
        let session = parsed.session.unwrap();
        let shape: Vec<(String, i64)> = session
            .models
            .iter()
            .map(|m| (m.model.clone(), total_tokens(&m.tokens)))
            .collect();
        assert_eq!(shape, vec![("model-a".into(), 100), ("model-b".into(), 60)]);
        assert_eq!(total_tokens(&session.tokens), 160);
        assert_eq!(session.model, "model-a", "largest part first");
    }

    #[test]
    fn account_switches_stay_separate_at_the_part_level() {
        // Ported from the TS backend test (backend.test.ts:371).
        let text = jsonl(&[
            meta(),
            turn("m", Some("a")),
            token_count(json!({ "total_token_usage": usage(100) })),
            turn("m", Some("b")),
            token_count(json!({ "total_token_usage": usage(150) })),
        ]);
        let parsed = parse_codex_session(&text, &HashMap::new()).unwrap();
        let session = parsed.session.unwrap();
        assert_eq!(session.models.len(), 2);
        let mut accounts: Vec<&str> = session
            .models
            .iter()
            .map(|m| m.account.as_ref().unwrap().id.as_str())
            .collect();
        accounts.sort();
        assert_ne!(accounts[0], accounts[1]);
        // two identities -> no session-level account
        assert!(session.account.is_none());
        // delta accounting: a=100, b=50
        let by_account = |id: &str| {
            session
                .models
                .iter()
                .find(|m| m.account.as_ref().unwrap().id == id)
                .unwrap()
                .tokens
                .input
        };
        let a = account_from_metadata("codex", &json!({ "account_id": "a" })).unwrap();
        let b = account_from_metadata("codex", &json!({ "account_id": "b" })).unwrap();
        assert_eq!(by_account(&a.id), 100);
        assert_eq!(by_account(&b.id), 50);
    }

    #[test]
    fn missing_account_metadata_stays_unknown() {
        // Ported from the TS backend test (backend.test.ts:378).
        let text = jsonl(&[
            meta(),
            turn("m", None),
            token_count(json!({ "last_token_usage": usage(100) })),
        ]);
        let parsed = parse_codex_session(&text, &HashMap::new()).unwrap();
        let session = parsed.session.unwrap();
        assert!(session.models[0].account.is_none());
        assert!(session.account.is_none());
        assert_eq!(total_tokens(&session.tokens), 100);
    }

    #[test]
    fn cache_folded_into_input_is_decremented_into_its_own_bucket() {
        let text = jsonl(&[
            meta(),
            turn("gpt-5", None),
            token_count(json!({ "last_token_usage": {
                "input_tokens": 1000, "output_tokens": 7,
                "cached_input_tokens": 600, "cache_write_input_tokens": 20,
                "reasoning_output_tokens": 3,
            }})),
            // cached above input: clamped at 0, never negative
            token_count(json!({ "last_token_usage": {
                "input_tokens": 100, "output_tokens": 0,
                "cached_input_tokens": 900,
            }})),
        ]);
        let parsed = parse_codex_session(&text, &HashMap::new()).unwrap();
        let session = parsed.session.unwrap();
        // both events share the attribution key: buckets merge
        // (1000-600 decremented; 100-900 clamped at 0)
        let tokens = session.tokens;
        assert_eq!(tokens.input, 400);
        assert_eq!(tokens.cache_read, 600 + 900);
        assert_eq!(tokens.cache_write, 20);
        assert_eq!(tokens.reasoning, 3);
        assert_eq!(tokens.output, 7);
        // the vendor total (input incl. cache + output + cacheWrite) survives
        assert_eq!(total_tokens(&tokens), 1000 + 7 + 20 + 3 + 900);
        // provider from session_meta's model_provider, priced at the gmi
        // multiplier with output-minus-reasoning pricing
        assert_eq!(session.models[0].provider.as_deref(), Some("gmi"));
        // gpt-5 lists no cache_write price: it bills at the input price;
        // cache_read totals 600+900=1500; reasoning bills at the output price
        let expected =
            (400.0 * 1.25 + 4.0 * 10.0 + 1500.0 * 0.125 + 20.0 * 1.25 + 3.0 * 10.0) / 1e6 * 0.3;
        assert!((session.models[0].cost_usd.unwrap() - expected).abs() < 1e-12);
    }

    #[test]
    fn a_counter_reset_counts_the_turn_not_the_whole_new_counter() {
        let text = jsonl(&[
            meta(),
            turn("m", None),
            token_count(json!({ "total_token_usage": usage(100) })),
            // counter went DOWN (reset): last_token_usage is the only honest
            // reading; without it nothing is counted at all
            token_count(json!({ "total_token_usage": usage(30), "last_token_usage": usage(30) })),
        ]);
        let parsed = parse_codex_session(&text, &HashMap::new()).unwrap();
        let session = parsed.session.unwrap();
        assert_eq!(
            total_tokens(&session.tokens),
            130,
            "100 + the reset turn's 30"
        );

        let text = jsonl(&[
            meta(),
            turn("m", None),
            token_count(json!({ "total_token_usage": usage(100) })),
            token_count(json!({ "total_token_usage": usage(30) })),
        ]);
        let parsed = parse_codex_session(&text, &HashMap::new()).unwrap();
        assert_eq!(total_tokens(&parsed.session.unwrap().tokens), 100);
    }

    #[test]
    fn repeated_last_only_events_dedupe_by_their_raw_signature() {
        let make = |id: &str| {
            json!({
                "id": id, "type": "event_msg", "timestamp": TS_ISO,
                "payload": { "type": "token_count", "info": { "last_token_usage": usage(100) } },
            })
        };
        let text = jsonl(&[meta(), turn("m", None), make("e1"), make("e1"), make("e2")]);
        let parsed = parse_codex_session(&text, &HashMap::new()).unwrap();
        assert_eq!(total_tokens(&parsed.session.unwrap().tokens), 200);
        // the same last_token_usage under a DIFFERENT event id is NOT a dup
        assert_eq!(parsed.skipped, 0);
    }

    #[test]
    fn rate_limits_feed_quota_snapshots_with_the_current_attribution() {
        let within = |used: f64, resets_at: f64, id: &str| {
            json!({
                "id": format!("ev-{id}"), "type": "event_msg", "timestamp": TS_ISO,
                "payload": { "type": "token_count",
                    "rate_limits": { "limit_id": id, "primary": { "used_percent": used, "resets_at": resets_at } },
                    "info": { "last_token_usage": usage(1) } },
            })
        };
        let later = "2023-11-14T23:13:20.000Z";
        let text = jsonl(&[
            meta(),
            turn("m", Some("a")),
            within(10.0, ((NOW + 3_600_000) / 1000) as f64, "rule-1"),
            // the same window observed again later: latest_quotas keeps newest
            json!({
                "id": "ev-2b", "type": "event_msg", "timestamp": later,
                "payload": { "type": "token_count",
                    "rate_limits": { "limit_id": "rule-1", "primary": { "used_percent": 40.0, "resets_at": (NOW + 3_600_000) / 1000 } } },
            }),
            // a different limit_id is its own window
            within(70.0, ((NOW + 3_600_000) / 1000) as f64, "rule-2"),
            // >100% is discarded by the core rule
            within(120.0, ((NOW + 3_600_000) / 1000) as f64, "rule-3"),
            // no timestamp -> observed_at 0 -> dropped
            json!({
                "id": "ev-no-ts", "type": "event_msg",
                "payload": { "type": "token_count",
                    "rate_limits": { "primary": { "used_percent": 5.0 } } },
            }),
        ]);
        let parsed = parse_codex_session(&text, &HashMap::new()).unwrap();
        let quotas = &parsed.quotas;
        assert_eq!(
            quotas.len(),
            2,
            "rule-1 (newest) + rule-2; rule-3 and no-ts dropped"
        );
        let rule1 = quotas.iter().find(|q| q.scope == "rule-1:primary").unwrap();
        assert_eq!(rule1.used, Some(40.0), "the newest observation wins");
        assert_eq!(rule1.observed_at, parse_iso_like(later).unwrap());
        assert_eq!(rule1.provider.as_deref(), Some("gmi"));
        assert!(rule1.account.is_some());
        assert_eq!(rule1.remaining, Some(60.0));
        assert!(quotas.iter().any(|q| q.scope == "rule-2:primary"));
    }

    #[test]
    fn session_ids_prefer_their_own_thread_and_names_come_from_the_index() {
        // a subagent rollout restates its PARENT in session_id: `id` wins
        let text = jsonl(&[
            json!({ "type": "session_meta", "timestamp": TS_ISO,
                    "payload": { "id": "child", "session_id": "parent", "cwd": "/work/proj" } }),
            turn("m", None),
            token_count(json!({ "last_token_usage": usage(10) })),
        ]);
        let parsed = parse_codex_session(&text, &HashMap::new()).unwrap();
        let session = parsed.session.unwrap();
        assert_eq!(session.id, "child");
        assert_eq!(session.project, "/work/proj");
        assert_eq!(
            session.name, "proj",
            "project last segment without an index entry"
        );

        let mut names = HashMap::new();
        names.insert("child".to_string(), "Thread name".to_string());
        let parsed = parse_codex_session(&text, &names).unwrap();
        assert_eq!(parsed.session.unwrap().name, "Thread name");

        // no id at all -> no session, even with usage
        let text = jsonl(&[
            json!({ "type": "turn_context", "timestamp": TS_ISO, "payload": { "model": "m" } }),
            token_count(json!({ "last_token_usage": usage(10) })),
        ]);
        let parsed = parse_codex_session(&text, &HashMap::new()).unwrap();
        assert!(parsed.session.is_none());
        // usage without any metadata line -> no session either
        let parsed = parse_codex_session(
            &jsonl(&[token_count(json!({ "last_token_usage": usage(10) }))]),
            &HashMap::new(),
        )
        .unwrap();
        assert!(parsed.session.is_none());
    }

    #[test]
    fn a_directory_load_reads_rollouts_names_and_reports_skips() {
        let dir = TempDir::new("load");
        let sessions = dir.0.join(".codex/sessions/2026/10");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("rollout-a.jsonl"),
            jsonl(&[
                json!({ "type": "session_meta", "timestamp": TS_ISO,
                        "payload": { "id": "thread-a", "cwd": "/work/alpha" } }),
                turn("gpt-5", None),
                token_count(json!({ "last_token_usage": usage(100) })),
            ]),
        )
        .unwrap();
        // a second session two days later: daily split + name from the index
        let later = "2023-11-16T22:13:20.000Z";
        std::fs::write(
            sessions.join("rollout-b.jsonl"),
            jsonl(&[
                json!({ "type": "session_meta", "timestamp": later,
                        "payload": { "id": "thread-b", "cwd": "/work/beta" } }),
                turn("gpt-5", None),
                token_count(json!({ "last_token_usage": usage(50) })),
            ]) + "not json\n",
        )
        .unwrap();
        // a file with a bare null line: the WHOLE file is dropped (1 skip)
        std::fs::write(
            sessions.join("rollout-crash.jsonl"),
            jsonl(&[
                json!({ "type": "session_meta", "timestamp": later,
                        "payload": { "id": "thread-c", "cwd": "/work/gamma" } }),
                token_count(json!({ "last_token_usage": usage(999) })),
            ]) + "null\n",
        )
        .unwrap();
        std::fs::write(
            dir.0.join(".codex/session_index.jsonl"),
            "{\"id\":\"thread-a\",\"thread_name\":\"Alpha thread\"}\n{bad entry}\n{\"id\":3}\n",
        )
        .unwrap();

        let result = load_codex(&dir.0.join(".codex"));
        assert!(result.installed);
        assert_eq!(result.sessions.len(), 2);
        let a = result.sessions.iter().find(|s| s.id == "thread-a").unwrap();
        assert_eq!(a.name, "Alpha thread");
        assert_eq!(total_tokens(&a.tokens), 100);
        assert_eq!(a.started_at, NOW);
        let b = result.sessions.iter().find(|s| s.id == "thread-b").unwrap();
        assert_eq!(total_tokens(&b.tokens), 50);
        // startedAt is the MINIMUM event time: the turn/count helpers stamp
        // TS_ISO even in the later-dated file
        assert_eq!(b.started_at, NOW);
        assert_eq!(b.last_active_at, parse_iso_like(later).unwrap());
        // the null-line file lost everything, thread-c never appears
        assert!(result.sessions.iter().all(|s| s.id != "thread-c"));
        // 1 unparsable line (rollout-b) + 1 file-level crash (rollout-crash)
        assert_eq!(
            result.error.as_deref(),
            Some("2 Codex record(s) could not be read")
        );

        // a data dir without a sessions dir installs but returns nothing
        let empty = dir.0.join(".codex-empty");
        std::fs::create_dir_all(&empty).unwrap();
        let result = load_codex(&empty);
        assert!(result.installed);
        assert!(result.sessions.is_empty());
        assert!(result.error.is_none());
        // a missing data dir is not installed
        assert!(!load_codex(&dir.0.join("absent")).installed);
    }

    #[test]
    fn the_backend_fixture_rollout_scans_to_one_ok_session_of_100_tokens() {
        // Ported from the TS loadAll integration fixture (backend.test.ts:821).
        let dir = TempDir::new("fixture");
        let data_dir = dir.0.join(".codex");
        let sessions = data_dir.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("s.jsonl"),
            jsonl(&[
                json!({ "type": "session_meta", "timestamp": TS_ISO,
                        "payload": { "id": "s", "model_provider": "gmi", "account_id": "a" } }),
                turn("gpt-5", None),
                token_count(json!({ "last_token_usage": usage(100) })),
            ]),
        )
        .unwrap();
        let raw = load_codex(&data_dir);
        assert!(raw.error.is_none(), "{:?}", raw.error);
        let info = ProviderInfo::new("codex", "Codex CLI", &data_dir.to_string_lossy());
        let result = normalize_result(raw, &info);
        assert_eq!(result.coverage.as_ref().unwrap().status, CoverageStatus::Ok);
        assert_eq!(result.sessions.len(), 1);
        let session = &result.sessions[0];
        assert_eq!(total_tokens(&session.tokens), 100);
        assert_eq!(result.coverage.as_ref().unwrap().account_tokens, 100);
        assert_eq!(result.coverage.as_ref().unwrap().provider_tokens, 100);
        assert_eq!(session.models[0].provider.as_deref(), Some("gmi"));
        assert_eq!(session.model_basis, Some(ModelBasis::Request));
        assert_eq!(session.day_basis, Some(DayBasis::Request));
        // no cwd and no index entry -> the default name
        assert_eq!(session.name, "Codex session");
    }

    /// Read-only validation against the live ~/.codex tree on this machine:
    /// per-session parts must sum to their totals, days never exceed the
    /// session, and every session id must come from a real rollout's own
    /// session_meta (walked independently here).
    #[test]
    #[ignore = "validates against the live ~/.codex data on this machine"]
    fn live_rollouts_conserve_their_totals() {
        let data_dir = codex_data_dir();
        if !data_dir.join("sessions").exists() {
            eprintln!("no live codex data at {} — skipping", data_dir.display());
            return;
        }
        let result = load_codex(&data_dir);
        assert!(result.installed);
        assert!(
            !result.sessions.is_empty(),
            "this machine has live rollouts"
        );
        eprintln!(
            "live codex: {} sessions, quotas {:?}, error {:?}",
            result.sessions.len(),
            result.quotas.as_ref().map(|q| q.len()),
            result.error
        );
        let mut grand = 0i64;
        for session in &result.sessions {
            assert!(tokenwhor_core::types::is_disjoint(&session.tokens));
            assert_eq!(
                total_tokens(&session.tokens),
                session
                    .models
                    .iter()
                    .map(|m| total_tokens(&m.tokens))
                    .sum::<i64>(),
                "session {} parts must sum to its total",
                session.id
            );
            // no parent/child id mixups: the id must appear as a rollout's OWN id
            let mut found = false;
            for path in walk_files(&data_dir.join("sessions"), |n| n.ends_with(".jsonl"))
                .unwrap_or_default()
            {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    for line in text.lines() {
                        let Ok(j) = serde_json::from_str::<Json>(line) else {
                            continue;
                        };
                        if j.get("type").and_then(Json::as_str) == Some("session_meta") {
                            let p = j.get("payload").cloned().unwrap_or(Json::Null);
                            if p.get("id").and_then(Json::as_str) == Some(session.id.as_str()) {
                                found = true;
                            }
                        }
                    }
                }
                if found {
                    break;
                }
            }
            assert!(
                found,
                "session id {} is not any rollout's own id",
                session.id
            );
            if let Some(daily) = &session.daily {
                let sum: i64 = daily.iter().map(|d| total_tokens(&d.tokens)).sum();
                assert!(sum <= total_tokens(&session.tokens));
                let mut sorted = daily.clone();
                sorted.sort_by(|a, b| a.day.cmp(&b.day));
                assert_eq!(*daily, sorted);
            }
            grand += total_tokens(&session.tokens);
        }
        eprintln!("live codex grand total: {grand} tokens");
    }
}
