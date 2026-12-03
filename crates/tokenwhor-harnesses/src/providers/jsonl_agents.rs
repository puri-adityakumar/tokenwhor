//! Ported 1:1 from the TS repo's
//! `packages/harnesses/src/providers/jsonl-agents.ts`.
//!
//! One TS module covers two harness ids: qwen (jsonl-agents.ts:82) and kimi
//! (jsonl-agents.ts:87) share the same JSONL parse and load path and differ
//! only in their usage extractor. (`pi` joins this module when its collector
//! is ported — the TS `JsonlOptions.id` union is `'qwen' | 'kimi' | 'pi'`.)
//! The registry registers [`qwen_collect`] and [`kimi_collect`] where TS
//! registry.ts:15 imports `qwenProvider`/`kimiProvider`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::TimeZone;
use serde_json::Value;
use tokenwhor_core::types::{
    AccountRef, DayBasis, HarnessId, HarnessResult, ModelBasis, ProviderInfo, SessionUsage,
    TokenBreakdown,
};

use crate::attribution::{account_from_metadata, first_present, truthy, upstream_from_metadata};
use crate::files::{map_files, walk_files};
use crate::usage_buckets::UsageBuckets;

/// TS `num` (jsonl-agents.ts:9, and the identical claude.ts:11): a finite
/// number clamped at 0, everything else 0. Rust token buckets are `i64`
/// (core types.rs), so a fractional or out-of-range value truncates/saturates
/// where TS kept the float.
pub(crate) fn num(v: Option<&Value>) -> i64 {
    match v.and_then(Value::as_f64) {
        Some(f) if f.is_finite() => f.max(0.0) as i64,
        _ => 0,
    }
}

/// The TS extractor result `{ usage: any; model?: string } | null`
/// (jsonl-agents.ts:16).
pub struct Extracted {
    pub usage: Value,
    pub model: Option<String>,
}

/// The TS `extract: (j) => …` field, as a plain fn pointer.
pub type ExtractFn = fn(&Value) -> Option<Extracted>;

/// TS `model: j.model` — taken when it is a string; a non-string model falls
/// back to the line-level model instead of becoming the bucket key (the TS
/// would carry the raw value through `got.model || model`).
fn model_of(j: &Value) -> Option<String> {
    j.get("model").and_then(Value::as_str).map(str::to_string)
}

/// qwen (jsonl-agents.ts:84): `j.usage ? { usage: j.usage, model: j.model } : null`.
fn extract_qwen(j: &Value) -> Option<Extracted> {
    let usage = j.get("usage")?;
    truthy(usage).then(|| Extracted {
        usage: usage.clone(),
        model: model_of(j),
    })
}

/// kimi (jsonl-agents.ts:89-92): `j.token_usage ?? j['usage.record'] ?? j.usage`,
/// then the same truthiness gate.
fn extract_kimi(j: &Value) -> Option<Extracted> {
    let usage = first_present(j, &["token_usage", "usage.record", "usage"])?;
    truthy(usage).then(|| Extracted {
        usage: usage.clone(),
        model: model_of(j),
    })
}

/// TS `JsonlOptions` (jsonl-agents.ts:11-17). The TS `dir`/`installedPath`
/// probe paths are the registry entry's `data_path` here (registry.rs computes
/// them per harness); the parser itself reads only id/name/extract, exactly
/// like the TS `parseAgentText`.
#[derive(Clone, Copy)]
pub struct JsonlOptions<'a> {
    pub id: &'a str,
    pub name: &'a str,
    /// TS `dir` — the data directory walked for `.jsonl`/`.json` files.
    pub dir: &'a Path,
    /// TS `installedPath` — install probe override (`existsSync(installedPath ?? dir)`).
    pub installed_path: Option<&'a Path>,
    pub extract: ExtractFn,
}

/// The TS return shape `{ session: SessionUsage | null; skipped: number }`.
pub struct ParsedAgentText {
    pub session: Option<SessionUsage>,
    pub skipped: usize,
}

/// Parse one log's text into at most one session (TS `parseAgentText`,
/// jsonl-agents.ts:19).
pub fn parse_agent_text(text: &str, opts: &JsonlOptions<'_>, fallback_id: &str) -> ParsedAgentText {
    let mut buckets = UsageBuckets::new();
    let mut seen = HashSet::new();
    let mut id = fallback_id.to_string();
    let mut model = "unknown".to_string();
    let mut started_at = 0i64;
    let mut last_active_at = 0i64;
    let mut skipped = 0usize;
    let mut account: Option<AccountRef> = None;
    let mut provider: Option<String> = None;

    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(j) = serde_json::from_str::<Value>(line) else {
            skipped += 1;
            continue;
        };
        // A bare `null` line makes the TS `j.timestamp` access throw, which
        // the per-file catch turns into one skipped record and a lost
        // session; the port replicates that (every other JSON scalar allows
        // property access and behaves like `{}` here).
        if j.is_null() {
            return ParsedAgentText {
                session: None,
                skipped,
            };
        }
        let raw_ts = first_present(&j, &["timestamp", "ts", "time"]);
        let ts = date_parse_ms(raw_ts);
        if ts > 0 {
            started_at = if started_at != 0 {
                started_at.min(ts)
            } else {
                ts
            };
            last_active_at = last_active_at.max(ts);
        }
        if matches!(
            j.get("type").and_then(Value::as_str),
            Some("session") | Some("session_meta")
        ) {
            // TS `j.sessionId ?? j.session_id ?? j.id ?? fallbackId` — the
            // chain stops at the first present value; only a string is an id
            // here (a TS non-string pick would fail normalizeResult's
            // `typeof id === 'string'` check later).
            if let Some(picked) = first_present(&j, &["sessionId", "session_id", "id"])
                && let Some(s) = picked.as_str()
            {
                id = s.to_string();
            }
        }
        account = account_from_metadata(opts.id, &j).or(account);
        provider = upstream_from_metadata(&j).or(provider);
        if let Some(m) = j
            .get("model")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
        {
            model = m.to_string();
        }
        let Some(got) = (opts.extract)(&j) else {
            continue;
        };
        // TS `got.model || model` — an empty string falls back too.
        let selected = got
            .model
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| model.clone());
        // TS `JSON.stringify([j.id ?? null, j.timestamp ?? j.ts ?? j.time ?? null, u, selected])`
        // (jsonl-agents.ts:36); preserve_order keeps the usage object's key
        // order, so identical request records stringify identically.
        let signature = serde_json::to_string(&serde_json::json!([
            j.get("id")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or(Value::Null),
            raw_ts.cloned().unwrap_or(Value::Null),
            &got.usage,
            &selected,
        ]))
        .unwrap_or_default();
        if !seen.insert(signature) {
            continue;
        }
        let u = &got.usage;
        let delta = TokenBreakdown {
            input: num(first_present(
                u,
                &["input", "input_tokens", "prompt_tokens"],
            )),
            output: num(first_present(
                u,
                &["output", "output_tokens", "completion_tokens"],
            )),
            cache_read: num(first_present(
                u,
                &["cacheRead", "cache_read", "cache_read_input_tokens"],
            )),
            cache_write: num(first_present(
                u,
                &[
                    "cacheWrite",
                    "cacheCreation",
                    "cache_creation",
                    "cache_creation_input_tokens",
                ],
            )),
            reasoning: num(first_present(u, &["reasoning", "reasoning_tokens"])),
        };
        // Line metadata loses to per-message metadata (jsonl-agents.ts:45).
        // No reported cost reaches the buckets — TS `add`'s reportedCost stays
        // unset, so pricing is always estimated here.
        buckets.add(
            &selected,
            upstream_from_metadata(j.get("message").unwrap_or(&Value::Null))
                .as_deref()
                .or(provider.as_deref()),
            account_from_metadata(opts.id, j.get("message").unwrap_or(&Value::Null))
                .or_else(|| account.clone()),
            delta,
            Some(ts),
            None,
        );
    }

    let summary = buckets.summary();
    if summary.models.is_empty() {
        return ParsedAgentText {
            session: None,
            skipped,
        };
    }
    // A session account survives only when every model part agrees
    // (jsonl-agents.ts:49) — an all-undefined set also has size 1.
    let accounts: HashSet<Option<&str>> = summary
        .models
        .iter()
        .map(|m| m.account.as_ref().map(|a| a.id.as_str()))
        .collect();
    let session_account = if accounts.len() == 1 {
        summary.models[0].account.clone()
    } else {
        None
    };
    let session_model = summary.models[0].model.clone();
    // TS `dayBasis: summary.daily ? 'request' : 'session'` (jsonl-agents.ts:55)
    let day_basis = if summary.daily.is_some() {
        DayBasis::Request
    } else {
        DayBasis::Session
    };
    ParsedAgentText {
        skipped,
        session: Some(SessionUsage {
            id,
            harness: HarnessId::new(opts.id),
            account: session_account,
            model_basis: Some(ModelBasis::Request),
            name: format!("{} session", opts.name),
            project: String::new(),
            model: session_model,
            started_at,
            last_active_at,
            tokens: summary.tokens,
            cost_usd: summary.cost_usd,
            cost_source: summary.cost_source,
            models: summary.models,
            daily: summary.daily,
            day_basis: Some(day_basis),
            reported: None,
        }),
    }
}

/// TS `Date.parse(j.timestamp ?? …) || 0` — jsonl-agents.ts:27 and the
/// identical claude.ts:31. Covers the ISO-8601 shapes these logs use:
/// `YYYY-MM-DD` (UTC midnight), `YYYY-MM-DDTHH:MM[:SS[.f…]]` with `Z`,
/// `±HH[:MM]`/`±HHMM`, or no zone (LOCAL time, like `Date.parse`), plus the
/// V8-legacy space separator. Anything else — including a bare epoch NUMBER,
/// which `Date.parse` sees only after String() coercion and rejects — is
/// NaN → 0.
pub(crate) fn date_parse_ms(raw: Option<&Value>) -> i64 {
    let Some(s) = raw.and_then(Value::as_str) else {
        return 0;
    };
    parse_iso_like(s).unwrap_or(0)
}

/// TS `Date.parse(v ?? '')` as an Option — `None` is the NaN case. Callers
/// branch on it differently: jsonl-agents.ts:27 collapses with `|| 0`
/// ([date_parse_ms]), gemini.ts:54-58 keeps any non-NaN parse (so pre-1970
/// timestamps can move startedAt) via gemini.rs's `date_parse`.
pub(crate) fn parse_iso_like(s: &str) -> Option<i64> {
    let s = s.trim();
    // date-only `YYYY-MM-DD` → UTC midnight (the ISO rule Date.parse applies)
    if s.len() == 10 {
        let day = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
        return Some(
            day.and_hms_opt(0, 0, 0)
                .expect("00:00:00 is a valid time")
                .and_utc()
                .timestamp_millis(),
        );
    }
    if s.len() < 16 {
        return None; // shortest date-time is `YYYY-MM-DDTHH:MM`
    }
    let (Some(day), Some(after_day)) = (s.get(..10), s.get(10..)) else {
        return None;
    };
    if !matches!(after_day.as_bytes()[0], b'T' | b't' | b' ') {
        return None;
    }
    let (time, zone) = split_zone(&after_day[1..])?;
    let (h, mi, sec, ms) = parse_time(time)?;
    let date = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    let naive = date.and_hms_opt(h, mi, sec)? + chrono::Duration::milliseconds(i64::from(ms));
    match zone {
        Some(0) => Some(naive.and_utc().timestamp_millis()),
        // a fixed offset means the wall clock reads offset minutes EAST of UTC
        Some(offset_minutes) => {
            Some(naive.and_utc().timestamp_millis() - i64::from(offset_minutes) * 60_000)
        }
        None => match chrono::Local.from_local_datetime(&naive) {
            chrono::LocalResult::Single(dt) => Some(dt.timestamp_millis()),
            // TS picks one instant for an ambiguous local time; the earlier
            // one keeps repeated-hour rows on the earlier day boundary.
            chrono::LocalResult::Ambiguous(earliest, _) => Some(earliest.timestamp_millis()),
            chrono::LocalResult::None => None,
        },
    }
}

/// Split `HH:MM[:SS[.f…]][Z|±HH[:MM]|±HHMM]` into the time part and the zone
/// offset in minutes east of UTC (`Some(0)` for Z, `None` for local time).
/// `None` means the whole timestamp is invalid (a malformed zone), matching
/// Date.parse's NaN rather than silently reading local time.
fn split_zone(time_zone: &str) -> Option<(&str, Option<i32>)> {
    match time_zone.as_bytes().last() {
        Some(b'Z') | Some(b'z') => {
            return Some((&time_zone[..time_zone.len() - 1], Some(0)));
        }
        _ => {}
    }
    // a sign can only belong to a zone: the time part itself has none
    if let Some(pos) = time_zone[1..]
        .bytes()
        .position(|c| c == b'+' || c == b'-')
        .map(|i| i + 1)
    {
        let (time, zone) = time_zone.split_at(pos);
        return Some((time, Some(zone_offset_minutes(zone)?)));
    }
    Some((time_zone, None))
}

/// `±HH`, `±HHMM` or `±HH:MM` → minutes east of UTC. TS accepts each of these
/// spellings; hours beyond 23 or minutes beyond 59 make the timestamp NaN.
fn zone_offset_minutes(zone: &str) -> Option<i32> {
    let (sign, rest) = match zone.as_bytes()[0] {
        b'+' => (1, &zone[1..]),
        b'-' => (-1, &zone[1..]),
        _ => return None,
    };
    let rb = rest.as_bytes();
    let digits = |slice: &[u8]| slice.iter().all(|c| c.is_ascii_digit());
    let (h, m) = match rb.len() {
        2 if digits(rb) => (rest, "00"),
        4 if digits(rb) => (&rest[..2], &rest[2..]),
        5 if rb[2] == b':' && digits(&rb[..2]) && digits(&rb[3..]) => (&rest[..2], &rest[3..]),
        _ => return None,
    };
    let (h, m) = (
        i32::from(two_digits(h)? as u8),
        i32::from(two_digits(m)? as u8),
    );
    if h > 23 || m > 59 {
        return None;
    }
    Some(sign * (h * 60 + m))
}
/// `HH:MM[:SS[.fraction]]` — the fraction truncates to milliseconds, exactly
/// like Date.parse; seconds default to 0. (`T24:00`, which the ES spec rolls
/// to the next midnight, is rejected — V8-era logs do not write it.)
fn parse_time(t: &str) -> Option<(u32, u32, u32, u32)> {
    let (base, fraction_ms) = match t.split_once('.') {
        Some((base, fraction)) => {
            let fb = fraction.as_bytes();
            if fb.is_empty() || !fb.iter().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let mut digits: Vec<u32> = fb.iter().take(3).map(|c| u32::from(c - b'0')).collect();
            while digits.len() < 3 {
                digits.push(0);
            }
            (base, digits[0] * 100 + digits[1] * 10 + digits[2])
        }
        None => (t, 0),
    };
    let mut parts = base.split(':');
    let h = two_digits(parts.next()?)?;
    let m = two_digits(parts.next()?)?;
    let s = match parts.next() {
        Some(s) => two_digits(s)?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    if h > 23 || m > 59 || s > 59 {
        return None;
    }
    Some((h, m, s, fraction_ms))
}

fn two_digits(s: &str) -> Option<u32> {
    let b = s.as_bytes();
    if b.len() != 2 || !b.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(u32::from(b[0] - b'0') * 10 + u32::from(b[1] - b'0'))
}

/// The TS `load()` bodies (jsonl-agents.ts:60-93): `makeJsonlProvider(opts)`
/// closes over the options in TS; the Rust collect fns re-derive the identical
/// id/name/dir from the registry entry the collector child resolved
/// (collector.ts looks the id up in its own module load, so the env-derived
/// defaults match). `installed_path` stays `None` for qwen/kimi — TS
/// `existsSync(opts.installedPath ?? opts.dir)` reduces to `existsSync(dir)` —
/// while pi passes its agent root (pi.ts:7, the shared port of
/// `makeJsonlProvider` for the pi module).
pub(crate) fn collect_jsonl(
    info: &ProviderInfo,
    installed_path: Option<&Path>,
    extract: ExtractFn,
) -> Result<HarnessResult, String> {
    let dir = PathBuf::from(info.data_path.as_str());
    let opts = JsonlOptions {
        id: info.id.as_str(),
        name: &info.name,
        dir: &dir,
        installed_path,
        extract,
    };
    let mut result = HarnessResult {
        id: info.id.clone(),
        name: info.name.clone(),
        installed: opts.installed_path.unwrap_or(opts.dir).exists(),
        data_path: info.data_path.clone(),
        sessions: Vec::new(),
        error: None,
        coverage: None,
        quotas: None,
    };
    if !dir.exists() {
        return Ok(result);
    }
    let mut skipped = 0usize;
    let parsed = match walk_files(&dir, |name| {
        name.ends_with(".jsonl") || name.ends_with(".json")
    }) {
        Ok(files) => map_files(files, |path| parse_file(path, &opts), 8),
        // TS: the walk generator throwing reaches the outer catch → skipped++
        Err(_) => vec![Err(())],
    };
    for outcome in parsed {
        match outcome {
            Ok((session, file_skipped)) => {
                skipped += file_skipped;
                if let Some(session) = session {
                    result.sessions.push(session);
                }
            }
            Err(()) => skipped += 1,
        }
    }
    if skipped > 0 {
        result.error = Some(format!(
            "{skipped} {} record(s) could not be read",
            opts.name
        ));
    }
    Ok(result)
}

/// One file: read it, parse every line (the TS mapFiles callback,
/// jsonl-agents.ts:68-74). `Err(())` is the per-file catch — an unreadable
/// file costs one skipped record.
fn parse_file(path: &Path, opts: &JsonlOptions<'_>) -> Result<(Option<SessionUsage>, usize), ()> {
    let bytes = std::fs::read(path).map_err(|_| ())?;
    // TS Bun.file(path).text() decodes UTF-8 lossily; each unparsable line is
    // then counted individually.
    let text = String::from_utf8_lossy(&bytes);
    // TS `relative(opts.dir, path).replace(/\.(jsonl|json)$/, '')` — the walk
    // only yields paths under dir, so strip_prefix is the relative() call.
    let relative = path
        .strip_prefix(opts.dir)
        .unwrap_or(path)
        .to_string_lossy();
    let fallback_id = relative
        .strip_suffix(".jsonl")
        .or_else(|| relative.strip_suffix(".json"))
        .unwrap_or(&relative);
    let parsed = parse_agent_text(&text, opts, fallback_id);
    Ok((parsed.session, parsed.skipped))
}

pub fn qwen_collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    collect_jsonl(info, None, extract_qwen)
}

pub fn kimi_collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    collect_jsonl(info, None, extract_kimi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokenwhor_core::types::{CostSource, total_tokens};

    const TS: &str = "2026-10-25T12:00:00.000Z";
    const MODEL: &str = "gpt-5";

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "tokenwhor-jsonl-agents-test-{tag}-{}",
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

    /// The TS test's inline extractor (backend.test.ts:598):
    /// `(j) => ({ usage: j.usage, model: j.model })`.
    fn extract_test_usage(j: &Value) -> Option<Extracted> {
        let usage = j.get("usage")?;
        truthy(usage).then(|| Extracted {
            usage: usage.clone(),
            model: model_of(j),
        })
    }

    fn opts_for(id: &str) -> JsonlOptions<'_> {
        JsonlOptions {
            id,
            name: id,
            dir: Path::new(""),
            installed_path: None,
            extract: extract_test_usage,
        }
    }

    #[test]
    fn request_metadata_supports_provider_model_account_splits() {
        // Ported from the TS backend test (backend.test.ts:593) — the same
        // rows run for every jsonl-agents id, all three now ported.
        for id in ["qwen", "kimi", "pi"] {
            let parsed = parse_agent_text(
                &jsonl(&[
                    json!({"timestamp": TS, "provider": "gmi", "account_id": "a", "model": "m", "usage": usage(100)}),
                    json!({"timestamp": TS, "provider": "openai", "account_id": "b", "model": "m", "usage": usage(50)}),
                ]),
                &opts_for(id),
                "s",
            );
            let session = parsed.session.expect("usage rows produce a session");
            assert_eq!(session.harness.as_str(), id);
            assert_eq!(session.models.len(), 2, "{id}");
            assert!(session.models[0].account.is_some(), "{id}");
            assert_eq!(total_tokens(&session.tokens), 150, "{id}");
            // two distinct accounts: no session-level account (jsonl-agents.ts:54)
            assert!(session.account.is_none(), "{id}");
        }
    }

    #[test]
    fn collectors_read_their_isolated_fixture_sources() {
        // Ported from the TS "all 18 collectors read isolated fixture sources"
        // e2e rows (backend.test.ts:885-886): qwen reads `usage`, kimi reads
        // `token_usage`, both under their data dir with relative-path ids.
        let root = TempDir::new("fixture");
        std::fs::create_dir_all(root.0.join(".qwen")).unwrap();
        std::fs::write(
            root.0.join(".qwen/s.jsonl"),
            jsonl(&[json!({
                "timestamp": TS, "account_id": "a", "provider": "gmi", "model": MODEL, "usage": usage(100),
            })]),
        )
        .unwrap();
        std::fs::create_dir_all(root.0.join(".kimi/s")).unwrap();
        std::fs::write(
            root.0.join(".kimi/s/wire.jsonl"),
            jsonl(&[json!({
                "timestamp": TS, "account_id": "a", "provider": "gmi", "model": MODEL, "token_usage": usage(100),
            })]),
        )
        .unwrap();

        let qwen = qwen_collect(&ProviderInfo::new(
            "qwen",
            "Qwen Code",
            &root.0.join(".qwen").to_string_lossy(),
        ))
        .unwrap();
        assert_eq!(qwen.id.as_str(), "qwen");
        assert_eq!(qwen.name, "Qwen Code");
        assert!(qwen.installed);
        assert!(qwen.error.is_none());
        assert_eq!(qwen.sessions.len(), 1);
        let q = &qwen.sessions[0];
        assert_eq!(q.id, "s"); // relative path minus the extension
        assert_eq!(q.name, "Qwen Code session");
        assert_eq!(q.model, MODEL);
        assert_eq!(q.model_basis, Some(ModelBasis::Request));
        assert_eq!(q.day_basis, Some(DayBasis::Request));
        assert_eq!(q.daily.as_ref().map(Vec::len), Some(1));
        assert_eq!(total_tokens(&q.tokens), 100);
        assert_eq!(q.models.len(), 1);
        assert_eq!(q.models[0].provider.as_deref(), Some("gmi"));
        assert!(q.models[0].account.is_some());
        assert_eq!(q.models[0].cost_source, CostSource::Estimated);
        let expected_ts = chrono::DateTime::parse_from_rfc3339(TS)
            .unwrap()
            .timestamp_millis();
        assert_eq!(q.started_at, expected_ts);
        assert_eq!(q.last_active_at, expected_ts);

        let kimi = kimi_collect(&ProviderInfo::new(
            "kimi",
            "Kimi CLI",
            &root.0.join(".kimi").to_string_lossy(),
        ))
        .unwrap();
        assert!(kimi.installed);
        assert!(kimi.error.is_none());
        assert_eq!(kimi.sessions.len(), 1);
        let k = &kimi.sessions[0];
        assert_eq!(k.id, Path::new("s").join("wire").to_string_lossy());
        assert_eq!(k.name, "Kimi CLI session");
        assert_eq!(total_tokens(&k.tokens), 100);
        assert_eq!(k.models[0].provider.as_deref(), Some("gmi"));
    }

    #[test]
    fn identical_request_records_dedupe_by_the_ts_signature() {
        // The signature is [j.id, timestamp ?? ts ?? time, usage, selected
        // model] (jsonl-agents.ts:36); a repeated record counts once.
        let row = json!({
            "timestamp": TS, "id": "r1", "provider": "gmi",
            "account_id": "a", "model": "m", "usage": usage(100),
        });
        let parsed = parse_agent_text(&jsonl(&[row.clone(), row]), &opts_for("qwen"), "s");
        let session = parsed.session.unwrap();
        assert_eq!(total_tokens(&session.tokens), 100);
        assert_eq!(session.models.len(), 1);
    }

    #[test]
    fn malformed_lines_are_counted_not_fatal() {
        // One unparsable line, one good row — the session survives with
        // skipped = 1 (the shape of the TS codex case, backend.test.ts:402).
        let text = format!(
            "not json\n{}",
            json!({"timestamp": TS, "model": "m", "usage": usage(10)})
        );
        let parsed = parse_agent_text(&text, &opts_for("qwen"), "s");
        assert_eq!(parsed.skipped, 1);
        assert_eq!(total_tokens(&parsed.session.unwrap().tokens), 10);
    }

    #[test]
    fn a_bare_null_line_poisons_the_file_like_the_ts_typeerror() {
        // TS: `j.timestamp` on a `null` row throws, the per-file catch drops
        // the session and counts one skipped record.
        let text = format!(
            "null\n{}",
            json!({"timestamp": TS, "model": "m", "usage": usage(10)})
        );
        let parsed = parse_agent_text(&text, &opts_for("qwen"), "s");
        assert!(parsed.session.is_none());
        assert_eq!(parsed.skipped, 0);
    }

    #[test]
    fn a_log_without_usage_rows_yields_no_session() {
        let parsed = parse_agent_text(
            &jsonl(&[json!({"timestamp": TS, "type": "session", "sessionId": "x"})]),
            &opts_for("kimi"),
            "s",
        );
        assert!(parsed.session.is_none());
        assert_eq!(parsed.skipped, 0);
    }

    #[test]
    fn session_metadata_names_the_session_and_models_fall_back_to_the_line() {
        // `type: 'session'`/`'session_meta'` picks up the id chain
        // (jsonl-agents.ts:29); a row without its own model uses the last
        // seen line-level model (jsonl-agents.ts:35).
        let parsed = parse_agent_text(
            &jsonl(&[
                json!({"type": "session_meta", "sessionId": "abc"}),
                json!({"timestamp": TS, "model": "m1", "usage": usage(10)}),
                json!({"timestamp": TS, "usage": usage(20)}),
            ]),
            &opts_for("qwen"),
            "fallback",
        );
        let session = parsed.session.unwrap();
        assert_eq!(session.id, "abc");
        assert_eq!(session.model, "m1");
        assert_eq!(session.models.len(), 1, "same model, no provider/account");
        assert_eq!(total_tokens(&session.tokens), 30);
        assert!(session.models[0].provider.is_none());
        assert!(session.models[0].account.is_none());
    }

    #[test]
    fn a_missing_data_dir_reports_uninstalled_without_error() {
        let root = TempDir::new("missing");
        let info = ProviderInfo::new(
            "qwen",
            "Qwen Code",
            &root.0.join("absent").to_string_lossy(),
        );
        let result = qwen_collect(&info).unwrap();
        assert!(!result.installed);
        assert!(result.error.is_none());
        assert!(result.sessions.is_empty());
    }

    #[test]
    fn unreadable_records_surface_in_the_collect_error() {
        // TS `${skipped} ${opts.name} record(s) could not be read`
        // (jsonl-agents.ts:76).
        let root = TempDir::new("skipped");
        std::fs::create_dir_all(root.0.join(".qwen")).unwrap();
        std::fs::write(
            root.0.join(".qwen/s.jsonl"),
            format!(
                "bad\nalso bad\n{}",
                json!({"timestamp": TS, "model": "m", "usage": usage(100)})
            ),
        )
        .unwrap();
        let result = qwen_collect(&ProviderInfo::new(
            "qwen",
            "Qwen Code",
            &root.0.join(".qwen").to_string_lossy(),
        ))
        .unwrap();
        assert_eq!(
            result.error.as_deref(),
            Some("2 Qwen Code record(s) could not be read")
        );
        assert_eq!(result.sessions.len(), 1);
    }

    #[test]
    fn kimi_usage_chain_prefers_token_usage_then_usage_record() {
        // jsonl-agents.ts:90 — the nullish chain picks the first PRESENT key,
        // then the truthiness gate judges it: row 1's `token_usage: ""` stops
        // the chain ("" is present, not nullish) and is falsy, so the row is
        // dropped even though `usage` holds tokens; row 2's token_usage object
        // wins over the zero-valued usage object (objects are always truthy).
        let opts = JsonlOptions {
            id: "kimi",
            name: "kimi",
            dir: Path::new(""),
            installed_path: None,
            extract: extract_kimi,
        };
        let parsed = parse_agent_text(
            &jsonl(&[
                json!({"timestamp": TS, "model": "m", "usage": usage(100), "token_usage": ""}),
                json!({"timestamp": TS, "model": "m", "usage": usage(0), "token_usage": usage(50)}),
            ]),
            &opts,
            "s",
        );
        let session = parsed.session.unwrap();
        assert_eq!(total_tokens(&session.tokens), 50);
        assert_eq!(session.models.len(), 1);
    }

    #[test]
    fn timestamps_follow_the_date_parse_shapes() {
        let utc = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s)
                .unwrap()
                .timestamp_millis()
        };
        // ISO with Z and a fractional part
        assert_eq!(date_parse_ms(Some(&json!(TS))), utc(TS));
        // date-only is UTC midnight
        assert_eq!(
            date_parse_ms(Some(&json!("2026-10-25"))),
            utc("2026-10-25T00:00:00Z")
        );
        // fixed offsets, both spellings
        assert_eq!(
            date_parse_ms(Some(&json!("2026-10-25T12:00:00+02:00"))),
            utc("2026-10-25T10:00:00Z")
        );
        assert_eq!(
            date_parse_ms(Some(&json!("2026-10-25T12:00:00-0130"))),
            utc("2026-10-25T13:30:00Z")
        );
        // no zone is LOCAL time (compared against the same chrono conversion)
        let naive =
            chrono::NaiveDateTime::parse_from_str("2026-10-25T12:00:00", "%Y-%m-%dT%H:%M:%S")
                .unwrap();
        let expected = chrono::Local
            .from_local_datetime(&naive)
            .earliest()
            .unwrap()
            .timestamp_millis();
        assert_eq!(date_parse_ms(Some(&json!("2026-10-25T12:00:00"))), expected);
        // space separator, V8-legacy
        assert_eq!(
            date_parse_ms(Some(&json!("2026-10-25 12:00:00Z"))),
            utc("2026-10-25T12:00:00Z")
        );
        // NaN → 0 cases: a bare epoch number, empty, garbage, bad zone
        assert_eq!(date_parse_ms(Some(&json!(1_700_000_000_000i64))), 0);
        assert_eq!(date_parse_ms(Some(&json!(""))), 0);
        assert_eq!(date_parse_ms(Some(&json!("garbage"))), 0);
        assert_eq!(date_parse_ms(Some(&json!("2026-10-25T12:00:00+zz"))), 0);
        assert_eq!(date_parse_ms(None), 0);
        // `|| 0` keeps a negative parse result; it just never marks activity
        assert_eq!(
            date_parse_ms(Some(&json!("1969-12-31T23:59:59Z"))),
            utc("1969-12-31T23:59:59Z")
        );
    }
}
