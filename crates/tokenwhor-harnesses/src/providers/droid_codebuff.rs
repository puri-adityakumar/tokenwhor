//! Ported 1:1 from the TS repo's
//! `packages/harnesses/src/providers/droid-codebuff.ts`.
//!
//! One TS module, two harness ids: **droid** (Factory's Droid CLI,
//! `~/.factory/sessions/<slug>/<id>.settings.json` + `.jsonl` pair, BYOK
//! routing via `~/.factory/settings.json` `customModels`) and **codebuff**
//! (the Manifold agent, `~/.config/manifold/*.json` message logs).
//!
//! The two token rules that matter:
//!
//! - **exclusive vs inclusive `tokenUsage`**: Droid's settings carry an
//!   *exclusive* lifetime snapshot (`tokenUsage`/`usage`/root — the only
//!   fields ever read) while `inclusiveTokenUsage` is a separate overlapping
//!   counter that must NEVER be added (it would double-count). The reader
//!   simply never looks at it, by construction.
//! - **unknown-model retention**: when request rows cannot honestly account
//!   for the lifetime snapshot, the remainder is kept as its own `unknown`
//!   model part (never scaled onto the known requests, never credited to the
//!   last selected model), and `modelBasis` degrades to `unknown`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde_json::{Value as Json, json};
use tokenwhor_core::types::{
    AccountRef, CostSource, DayBasis, DaySlice, HarnessId, HarnessResult, ModelBasis, ModelUsage,
    ProviderInfo, SessionUsage, TokenBreakdown, add_tokens, empty_tokens, local_day_key,
    total_tokens,
};

use super::jsonl_agents::parse_iso_like;
use super::registry::env_or;
use crate::attribution::{
    account_from_metadata, attribution_key, first_present, truthy, upstream_from_metadata,
};
use crate::files::{map_files, walk_files};
use crate::pricing::estimate_cost_classified;

/// TS `num` (droid-codebuff.ts:12): a finite number clamped at 0, everything
/// else 0. Rust buckets are `i64`, so a fractional value truncates where the
/// TS kept the float until normalize rounded it.
fn num(v: Option<&Json>) -> i64 {
    match v.and_then(Json::as_f64) {
        Some(f) if f.is_finite() => f.max(0.0) as i64,
        _ => 0,
    }
}

/// TS `time` (droid-codebuff.ts:13): a JSON number is epoch ms as-is (finite
/// only); a string goes through `Date.parse(v) || 0` — a bare epoch NUMBER
/// STRING is NaN there, unlike zed's `Number(s)` heuristic.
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

/// TS `usageTokens` (droid-codebuff.ts:15): the five buckets under every
/// camelCase/snake_case alias pair Droid and Codebuff have ever written.
/// `??` skips only null, so a present null falls to the next alias.
fn usage_tokens(u: &Json) -> TokenBreakdown {
    TokenBreakdown {
        input: num(first_present(u, &["inputTokens", "input_tokens", "input"])),
        output: num(first_present(
            u,
            &["outputTokens", "output_tokens", "output"],
        )),
        cache_read: num(first_present(
            u,
            &["cacheReadTokens", "cacheRead", "cache_read_input_tokens"],
        )),
        cache_write: num(first_present(
            u,
            &[
                "cacheCreationTokens",
                "cacheWriteTokens",
                "cacheWrite",
                "cache_creation_input_tokens",
            ],
        )),
        reasoning: num(first_present(
            u,
            &["thinkingTokens", "reasoningTokens", "reasoning_tokens"],
        )),
    }
}

/// TS `Route` (droid-codebuff.ts:25): where a custom model id actually runs.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Route {
    pub model: String,
    pub provider: Option<String>,
}

/// TS `DroidRoutes` — custom model id (and `custom:<displayName>`) -> route.
pub type DroidRoutes = HashMap<String, Route>;

/// Copy only routing metadata out of a configuration, not API keys or headers
/// (TS `droidRoutes`, droid-codebuff.ts:29). Only explicit identifiers are
/// stable across edits; array positions are not.
pub fn droid_routes(raw: &Json) -> DroidRoutes {
    let mut routes = DroidRoutes::new();
    let models = raw
        .get("customModels")
        .filter(|v| !v.is_null())
        .or_else(|| raw.get("custom_models").filter(|v| !v.is_null()));
    let Some(models) = models.and_then(Json::as_array) else {
        return routes;
    };
    for m in models {
        let Some(model) = m.get("model").and_then(Json::as_str) else {
            continue;
        };
        let route = Route {
            model: model.to_string(),
            provider: upstream_from_metadata(m),
        };
        if let Some(id) = m.get("id").and_then(Json::as_str) {
            routes.insert(id.to_string(), route.clone());
        }
        if let Some(display_name) = m.get("displayName").and_then(Json::as_str) {
            routes.insert(format!("custom:{display_name}"), route);
        }
    }
    routes
}

/// TS `droidProviderName` (droid-codebuff.ts:43): explicit routing evidence
/// first (upstream/model_provider/billing_provider/baseUrl), then the custom
/// route, then a providerLock — but only when the lock names a billing
/// upstream; apiProvider/providerLock often describe an API protocol, not
/// its billing upstream.
fn droid_provider_name(raw: &Json, route: Option<&Route>) -> Option<String> {
    let synthetic = json!({
        "upstream": raw.get("upstream").filter(|v| !v.is_null()).cloned().unwrap_or(Json::Null),
        "model_provider": raw.get("model_provider").filter(|v| !v.is_null()).cloned().unwrap_or(Json::Null),
        "billing_provider": raw.get("billing_provider").filter(|v| !v.is_null()).cloned().unwrap_or(Json::Null),
        "baseUrl": raw
            .get("baseUrl").filter(|v| !v.is_null())
            .or_else(|| raw.get("base_url").filter(|v| !v.is_null()))
            .cloned()
            .unwrap_or(Json::Null),
    });
    if let Some(explicit) = upstream_from_metadata(&synthetic) {
        return Some(explicit);
    }
    if let Some(provider) = route.and_then(|r| r.provider.clone()) {
        return Some(provider);
    }
    let lock = raw.get("providerLock").and_then(Json::as_str)?;
    let lower = lock.to_lowercase();
    matches!(
        lower.as_str(),
        "factory" | "gmi" | "fireworks-ai" | "openrouter"
    )
    .then_some(lower)
}

/// TS `modelPart` (droid-codebuff.ts:56): prices the DISJOINT view
/// (output minus reasoning) while storing the raw breakdown.
fn model_part(
    model: &str,
    provider: Option<&str>,
    account: Option<AccountRef>,
    tokens: TokenBreakdown,
) -> ModelUsage {
    let disjoint = TokenBreakdown {
        output: (tokens.output - tokens.reasoning).max(0),
        ..tokens
    };
    let estimate = estimate_cost_classified(provider, model, &disjoint);
    ModelUsage {
        model: model.to_string(),
        provider: provider.map(str::to_string),
        account,
        tokens,
        cost_usd: estimate.cost_usd,
        cost_source: estimate.cost_source,
        api_calls: None,
    }
}

/// `totalTokens` of the disjoint view (TS `disjointTotal`,
/// droid-codebuff.ts:61).
fn disjoint_total(t: &TokenBreakdown) -> i64 {
    total_tokens(&TokenBreakdown {
        output: (t.output - t.reasoning).max(0),
        ..*t
    })
}

/// The fields `finishSession` computes: session tokens (sum of parts) and the
/// cost rollup (sum of KNOWN part costs; `unknown` poisons the source)
/// (TS droid-codebuff.ts:63). Zero total -> no session at all.
struct SessionDraft {
    id: String,
    harness: &'static str,
    name: &'static str,
    project: String,
    model: String,
    model_basis: ModelBasis,
    account: Option<AccountRef>,
    started_at: i64,
    last_active_at: i64,
    models: Vec<ModelUsage>,
    daily: Option<Vec<DaySlice>>,
    day_basis: Option<DayBasis>,
}

fn finish_session(s: SessionDraft) -> Option<SessionUsage> {
    let tokens = s
        .models
        .iter()
        .fold(empty_tokens(), |acc, m| add_tokens(&acc, &m.tokens));
    if total_tokens(&tokens) == 0 {
        return None;
    }
    let known: Vec<f64> = s.models.iter().filter_map(|m| m.cost_usd).collect();
    let cost_usd = (!known.is_empty()).then(|| known.iter().sum());
    let cost_source = if s
        .models
        .iter()
        .any(|m| m.cost_source == CostSource::Unknown)
    {
        CostSource::Unknown
    } else if s
        .models
        .iter()
        .any(|m| m.cost_source == CostSource::Assumed)
    {
        CostSource::Assumed
    } else {
        CostSource::Estimated
    };
    Some(SessionUsage {
        id: s.id,
        harness: HarnessId::new(s.harness),
        account: s.account,
        model_basis: Some(s.model_basis),
        name: s.name.to_string(),
        project: s.project,
        model: s.model,
        started_at: s.started_at,
        last_active_at: s.last_active_at,
        tokens,
        cost_usd,
        cost_source,
        models: s.models,
        daily: s.daily,
        day_basis: s.day_basis,
        reported: None,
    })
}

/// The TS return shape `{ session, skipped }` of `parseDroidSession`.
pub struct ParsedDroidSession {
    pub session: Option<SessionUsage>,
    pub skipped: usize,
}

/// Request data wins. A mixed-model lifetime snapshot cannot be split honestly
/// (TS `parseDroidSession`, droid-codebuff.ts:74).
#[allow(clippy::too_many_arguments)]
pub fn parse_droid_session(
    id: &str,
    settings: &Json,
    text: &str,
    mtime_ms: i64,
    routes: &DroidRoutes,
) -> ParsedDroidSession {
    let mut account = account_from_metadata("droid", settings);
    let mut project = settings
        .get("cwd")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();
    let mut started_at = time(first_present(settings, &["createdAt", "created"]));
    let mut last_active_at = 0i64;
    let mut skipped = 0usize;
    let mut seen_models: HashSet<String> = HashSet::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut parts: IndexMap<String, ModelUsage> = IndexMap::new();
    let mut days: IndexMap<String, TokenBreakdown> = IndexMap::new();
    let mut recorded_accounts: HashMap<String, AccountRef> = HashMap::new();

    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(j) = serde_json::from_str::<Json>(line) else {
            skipped += 1;
            continue;
        };
        let ts = time(j.get("timestamp"));
        if ts > 0 {
            started_at = if started_at != 0 {
                started_at.min(ts)
            } else {
                ts
            };
            last_active_at = last_active_at.max(ts);
        }
        if let Some(recorded) = account_from_metadata("droid", &j) {
            account = Some(recorded.clone());
            recorded_accounts.insert(recorded.id.clone(), recorded);
        }
        if let Some(cwd) = j.get("cwd").and_then(Json::as_str) {
            project = cwd.to_string();
        }
        let message = j.get("message").filter(|v| !v.is_null()).unwrap_or(&j);
        let selected = message
            .get("modelId")
            .filter(|v| !v.is_null())
            .or_else(|| message.get("model").filter(|v| !v.is_null()))
            .or_else(|| j.get("model").filter(|v| !v.is_null()));
        if let Some(selected) = selected.and_then(Json::as_str).filter(|s| !s.is_empty()) {
            seen_models.insert(selected.to_string());
        }
        let usage = message
            .get("usage")
            .filter(|v| !v.is_null())
            .or_else(|| j.get("usage").filter(|v| !v.is_null()))
            .or_else(|| {
                j.get("metadata")
                    .filter(|v| !v.is_null())
                    .and_then(|m| m.get("usage"))
                    .filter(|v| !v.is_null())
            });
        // `if (!u || typeof u !== 'object') continue` — falsy or non-object
        // (an array passes typeof in JS and then reads zero from every alias)
        let Some(usage) =
            usage.filter(|u| truthy(u) && matches!(u, Json::Object(_) | Json::Array(_)))
        else {
            continue;
        };
        let tokens = usage_tokens(usage);
        // byte-exact with the TS `JSON.stringify([id ?? message.id ?? null,
        // j.timestamp ?? null, selected ?? null, usageTokens(u)])` — raw JSON
        // values, null for absent, camelCase buckets in field order
        let fingerprint = serde_json::to_string(&json!([
            j.get("id")
                .filter(|v| !v.is_null())
                .or_else(|| message.get("id").filter(|v| !v.is_null()))
                .cloned()
                .unwrap_or(Json::Null),
            j.get("timestamp")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or(Json::Null),
            selected.cloned().unwrap_or(Json::Null),
            tokens,
        ]))
        .unwrap_or_default();
        if !seen.insert(fingerprint) {
            continue;
        }
        let selected_str = selected.and_then(Json::as_str);
        let route = selected_str.and_then(|s| routes.get(s));
        let model = match route {
            Some(route) => route.model.clone(),
            None => selected_str
                .map(str::to_string)
                .unwrap_or_else(|| "unknown".to_string()),
        };
        let provider =
            droid_provider_name(message, route).or_else(|| droid_provider_name(settings, route));
        let request_account = account_from_metadata("droid", message).or_else(|| account.clone());
        let key = attribution_key(provider.as_deref(), &model, request_account.as_ref());
        let previous = parts.get(&key).map(|m| m.tokens);
        let accumulated = previous
            .map(|prev| add_tokens(&prev, &tokens))
            .unwrap_or(tokens);
        parts.insert(
            key,
            model_part(&model, provider.as_deref(), request_account, accumulated),
        );
        if ts > 0 {
            let day = local_day_key(ts);
            let merged = days
                .get(&day)
                .map(|prev| add_tokens(prev, &tokens))
                .unwrap_or(tokens);
            days.insert(day, merged);
        }
    }

    // EXCLUSIVE lifetime snapshot — `tokenUsage`/`usage`/root.
    // `inclusiveTokenUsage` is a different, overlapping counter: never read.
    let lifetime = first_present(settings, &["tokenUsage", "usage"]).unwrap_or(settings);
    let total = usage_tokens(lifetime);

    let mut basis = ModelBasis::Request;
    if parts.is_empty() {
        // No request row carried usage: the lifetime snapshot is all we have.
        basis = if seen_models.len() > 1 {
            ModelBasis::Unknown
        } else {
            ModelBasis::Snapshot
        };
        let selected: String = if seen_models.len() == 1 {
            seen_models.iter().next().cloned().unwrap_or_default()
        } else {
            settings
                .get("model")
                .and_then(Json::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| "unknown".to_string())
        };
        let route = routes.get(&selected);
        let model = if basis == ModelBasis::Unknown {
            "unknown".to_string()
        } else {
            route.map(|r| r.model.clone()).unwrap_or(selected.clone())
        };
        // A current route is not evidence of routing for a mixed-model
        // lifetime, and neither is a settings-level provider name.
        let provider = if basis == ModelBasis::Unknown {
            None
        } else {
            droid_provider_name(settings, route)
        };
        let session_account = if recorded_accounts.len() > 1 {
            None
        } else {
            account.clone()
        };
        parts.insert(
            attribution_key(provider.as_deref(), &model, session_account.as_ref()),
            model_part(&model, provider.as_deref(), session_account, total),
        );
    } else {
        let request_tokens = parts
            .values()
            .fold(empty_tokens(), |acc, m| add_tokens(&acc, &m.tokens));
        let missing = disjoint_total(&total) - disjoint_total(&request_tokens);
        if missing > 0 {
            // Keep the snapshot-only remainder, but never credit it to the
            // last selected model (TS droid-codebuff.ts:124-134).
            let mut remainder = empty_tokens();
            let buckets_fit = total.input >= request_tokens.input
                && total.output >= request_tokens.output
                && total.cache_read >= request_tokens.cache_read
                && total.cache_write >= request_tokens.cache_write
                && total.reasoning >= request_tokens.reasoning
                && total.output - request_tokens.output
                    >= total.reasoning - request_tokens.reasoning;
            if buckets_fit {
                remainder.input = total.input - request_tokens.input;
                remainder.output = total.output - request_tokens.output;
                remainder.cache_read = total.cache_read - request_tokens.cache_read;
                remainder.cache_write = total.cache_write - request_tokens.cache_write;
                remainder.reasoning = total.reasoning - request_tokens.reasoning;
            } else {
                remainder.input = missing;
            }
            parts.insert(
                attribution_key(None, "unknown", None),
                model_part("unknown", None, None, remainder),
            );
            basis = ModelBasis::Unknown;
        }
    }

    let mut models: Vec<ModelUsage> = parts
        .values()
        .filter(|m| total_tokens(&m.tokens) > 0)
        .cloned()
        .collect();
    models.sort_by_key(|m| std::cmp::Reverse(total_tokens(&m.tokens)));

    // One account id across every part -> that account; anything else stays
    // unattributed at session level (the parts keep their own identities).
    let mut account_ids: HashSet<Option<String>> = HashSet::new();
    for m in &models {
        account_ids.insert(m.account.as_ref().map(|a| a.id.clone()));
    }
    let account = if account_ids.len() == 1 {
        models.first().and_then(|m| m.account.clone())
    } else {
        None
    };

    let mut daily: Option<Vec<DaySlice>> = None;
    if !days.is_empty() {
        let mut slices: Vec<DaySlice> = days
            .iter()
            .map(|(day, tokens)| DaySlice {
                day: day.clone(),
                tokens: *tokens,
                cost_usd: None,
                exact: None,
            })
            .collect();
        slices.sort_by(|a, b| a.day.cmp(&b.day));
        daily = Some(slices);
    }

    let session = finish_session(SessionDraft {
        id: id.to_string(),
        harness: "droid",
        name: "Droid session",
        project,
        model: models
            .first()
            .map(|m| m.model.clone())
            .unwrap_or_else(|| "unknown".to_string()),
        model_basis: basis,
        account,
        started_at,
        last_active_at: if last_active_at != 0 {
            last_active_at
        } else {
            mtime_ms
        },
        models,
        daily,
        day_basis: Some(if days.is_empty() {
            DayBasis::Session
        } else {
            DayBasis::Request
        }),
    });
    ParsedDroidSession { session, skipped }
}

/// `~/.factory/settings.json` (TS `DROID_CONFIG_PATH ?? …`, the routes
/// source next to the sessions dir).
fn droid_config_path() -> PathBuf {
    env_or("DROID_CONFIG_PATH", &[".factory", "settings.json"])
}

/// TS `makeDroidProvider(dir, configPath).load()` (droid-codebuff.ts:148) —
/// parameterized for tests; the registry collector is [`droid_collect`].
pub fn load_droid(dir: &Path, config_path: &Path) -> HarnessResult {
    let mut result = HarnessResult {
        id: HarnessId::new("droid"),
        name: "Droid".to_string(),
        installed: dir.exists(),
        data_path: dir.to_string_lossy().into_owned(),
        sessions: Vec::new(),
        error: None,
        coverage: None,
        quotas: None,
    };
    if !result.installed {
        return result;
    }
    let mut skipped = 0usize;
    let mut routes = DroidRoutes::new();
    if config_path.exists() {
        match std::fs::read_to_string(config_path)
            .map_err(|_| ())
            .and_then(|text| serde_json::from_str::<Json>(&text).map_err(|_| ()))
        {
            Ok(raw) => routes = droid_routes(&raw),
            Err(_) => skipped += 1,
        }
    }
    let files = match walk_files(dir, |name| name.ends_with(".settings.json")) {
        Ok(files) => files,
        // the walk failing reaches the outer catch: one skipped record
        Err(_) => {
            skipped += 1;
            Vec::new()
        }
    };
    let parsed = map_files(files, |path| parse_droid_file(path, &routes), 8);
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
        result.error = Some(format!("{skipped} Droid record(s) could not be read"));
    }
    result
}

/// One `<id>.settings.json` + `<id>.jsonl` pair (the TS mapFiles callback,
/// droid-codebuff.ts:159-167). `Err(())` is the per-file catch.
fn parse_droid_file(
    path: &Path,
    routes: &DroidRoutes,
) -> Result<(Option<SessionUsage>, usize), ()> {
    let bytes = std::fs::read(path).map_err(|_| ())?;
    let settings: Json = serde_json::from_str(&String::from_utf8_lossy(&bytes)).map_err(|_| ())?;
    // `path.replace(/\.settings\.json$/, '.jsonl')` — the log lives beside
    // the settings; a missing log reads as empty text
    let log_path: PathBuf = {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(())?
            .to_string();
        let dir = path.parent().unwrap_or(Path::new(""));
        let stem = name.strip_suffix(".settings.json").ok_or(())?;
        dir.join(format!("{stem}.jsonl"))
    };
    let text = std::fs::read_to_string(&log_path).unwrap_or_default();
    let mtime_ms = std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    // `basename(path, '.settings.json')`
    let id = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".settings.json"))
        .unwrap_or_default()
        .to_string();
    let parsed = parse_droid_session(&id, &settings, &text, mtime_ms, routes);
    Ok((parsed.session, parsed.skipped))
}

/// The registry collector for droid (TS `droidProvider`, the module-level
/// `makeDroidProvider(DROID_SESSIONS_DIR ?? ~/.factory/sessions, …)`).
pub fn droid_collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    Ok(load_droid(Path::new(&info.data_path), &droid_config_path()))
}

/// One Manifold log file (the TS mapFiles callback, droid-codebuff.ts:188-211).
/// `Err(())` is the per-file catch.
fn parse_codebuff_file(path: &Path) -> Result<Option<SessionUsage>, ()> {
    let bytes = std::fs::read(path).map_err(|_| ())?;
    let j: Json = serde_json::from_str(&String::from_utf8_lossy(&bytes)).map_err(|_| ())?;
    let mut parts: IndexMap<String, ModelUsage> = IndexMap::new();
    let account = account_from_metadata("codebuff", &j);
    let mut started_at = 0i64;
    let mut last_active_at = 0i64;
    let messages = j
        .get("messages")
        .filter(|v| !v.is_null())
        .or_else(|| j.get("chat").filter(|v| !v.is_null()))
        .and_then(Json::as_array);
    for m in messages.into_iter().flatten() {
        let usage = m
            .get("metadata")
            .filter(|v| !v.is_null())
            .and_then(|md| md.get("usage"))
            .filter(|v| !v.is_null())
            .or_else(|| {
                m.get("runState")
                    .filter(|v| !v.is_null())
                    .and_then(|rs| rs.get("usage"))
                    .filter(|v| !v.is_null())
            });
        let Some(usage) = usage.filter(|u| truthy(u)) else {
            continue;
        };
        let ts = time(m.get("timestamp"));
        if ts > 0 {
            started_at = if started_at != 0 {
                started_at.min(ts)
            } else {
                ts
            };
            last_active_at = last_active_at.max(ts);
        }
        // `m.model ?? 'unknown'` — a non-string model would flow raw through
        // the TS; here it reads as 'unknown' (never observed in the wild)
        let model = m
            .get("model")
            .filter(|v| !v.is_null())
            .and_then(Json::as_str)
            .unwrap_or("unknown");
        let provider = upstream_from_metadata(m);
        let identity = account_from_metadata("codebuff", m).or_else(|| account.clone());
        let key = attribution_key(provider.as_deref(), model, identity.as_ref());
        let delta = usage_tokens(usage);
        let old = parts.get(&key).map(|p| p.tokens);
        let accumulated = old.map(|prev| add_tokens(&prev, &delta)).unwrap_or(delta);
        parts.insert(
            key,
            model_part(model, provider.as_deref(), identity, accumulated),
        );
    }
    // no zero-filter and no sort here — the TS keeps every part as built
    let models: Vec<ModelUsage> = parts.values().cloned().collect();
    let id = j
        .get("id")
        .filter(|v| !v.is_null())
        .and_then(Json::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            path.file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".json"))
                .unwrap_or_default()
                .to_string()
        });
    let project = first_present(&j, &["project", "cwd"])
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();
    let session = finish_session(SessionDraft {
        id,
        harness: "codebuff",
        name: "Codebuff session",
        project,
        model: models
            .first()
            .map(|m| m.model.clone())
            .unwrap_or_else(|| "unknown".to_string()),
        model_basis: ModelBasis::Request,
        account,
        started_at,
        last_active_at,
        models,
        daily: None,
        day_basis: None,
    });
    Ok(session)
}

/// TS `codebuffProvider.load()` (droid-codebuff.ts:183), parameterized for
/// tests; the registry collector is [`codebuff_collect`].
pub fn load_codebuff(dir: &Path) -> HarnessResult {
    let mut result = HarnessResult {
        id: HarnessId::new("codebuff"),
        name: "Codebuff".to_string(),
        installed: dir.exists(),
        data_path: dir.to_string_lossy().into_owned(),
        sessions: Vec::new(),
        error: None,
        coverage: None,
        quotas: None,
    };
    if !result.installed {
        return result;
    }
    let mut skipped = 0usize;
    let files = match walk_files(dir, |name| name.ends_with(".json")) {
        Ok(files) => files,
        Err(_) => {
            skipped += 1;
            Vec::new()
        }
    };
    let parsed = map_files(files, parse_codebuff_file, 8);
    for outcome in parsed {
        match outcome {
            Ok(Some(session)) => result.sessions.push(session),
            Ok(None) => {}
            Err(()) => skipped += 1,
        }
    }
    if skipped > 0 {
        result.error = Some(format!("{skipped} Codebuff record(s) could not be read"));
    }
    result
}

/// The registry collector for codebuff (TS `codebuffProvider`, the
/// module-level `CODEBUFF_DATA_DIR ?? ~/.config/manifold` constant).
pub fn codebuff_collect(info: &ProviderInfo) -> Result<HarnessResult, String> {
    Ok(load_codebuff(Path::new(&info.data_path)))
}

#[cfg(test)]
mod tests {
    use super::super::registry::home;
    use super::*;
    use tokenwhor_core::normalize::normalize_result;
    use tokenwhor_core::types::CoverageStatus;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tokenwhor-droid-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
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

    const NOW: i64 = 1_700_000_000_000;
    const TS_ISO: &str = "2023-11-14T22:13:20.000Z";

    fn normalized(sessions: Vec<SessionUsage>, id: &str) -> tokenwhor_core::types::HarnessResult {
        let provider = ProviderInfo::new(id, id, "");
        let raw = tokenwhor_core::types::HarnessResult {
            id: HarnessId::new(id),
            name: id.to_string(),
            data_path: String::new(),
            installed: true,
            sessions,
            error: None,
            coverage: None,
            quotas: None,
        };
        normalize_result(raw, &provider)
    }

    #[test]
    fn cache_and_thinking_aliases_are_read_and_inclusive_usage_never_added() {
        // Ported from the TS backend test (backend.test.ts:494).
        let settings = json!({
            "model": "gpt-5",
            "tokenUsage": { "inputTokens": 100, "outputTokens": 20, "cacheReadTokens": 300, "cacheCreationTokens": 40, "thinkingTokens": 5 },
            // overlapping counter: must never contribute
            "inclusiveTokenUsage": { "inputTokens": 10000 },
        });
        let parsed = parse_droid_session("d", &settings, "", NOW, &DroidRoutes::new());
        let session = normalized(vec![parsed.session.unwrap()], "droid").sessions[0].clone();
        // 100+20+300+40+5 = 465 raw; normalize's disjointize moves the 5
        // reasoning tokens out of output -> 460, never the 10460 inclusive
        assert_eq!(total_tokens(&session.tokens), 460);
        assert_eq!(session.tokens.reasoning, 5);
        assert_eq!(session.tokens.cache_read, 300);
        assert_eq!(session.tokens.cache_write, 40);
        // no createdAt and no timestamped rows: startedAt stays 0 (mtime is
        // only the lastActiveAt fallback)
        assert_eq!(session.started_at, 0);
        assert_eq!(session.last_active_at, NOW);
        assert_eq!(session.model_basis, Some(ModelBasis::Snapshot));
        assert_eq!(session.models[0].model, "gpt-5");
    }

    #[test]
    fn mixed_model_logs_never_assign_lifetime_tokens_to_the_last_model() {
        // Ported from the TS backend test (backend.test.ts:507).
        let settings = json!({ "model": "last", "tokenUsage": { "inputTokens": 100 } });
        let text = jsonl(&[
            json!({ "owner": "user-a", "timestamp": TS_ISO, "message": { "modelId": "first" } }),
            json!({ "timestamp": TS_ISO, "message": { "modelId": "last" } }),
        ]);
        let parsed = parse_droid_session("d", &settings, &text, NOW, &DroidRoutes::new());
        let session = parsed.session.unwrap();
        assert_eq!(session.models[0].model, "unknown");
        assert_eq!(session.models[0].provider, None);
        assert_eq!(session.model_basis, Some(ModelBasis::Unknown));
        assert!(
            session.account.is_some(),
            "the single recorded owner is kept"
        );
        assert_eq!(total_tokens(&session.tokens), 100);
    }

    #[test]
    fn request_level_routing_provides_droid_gmi_model_with_owner_attribution() {
        // Ported from the TS backend test (backend.test.ts:515).
        let routes = droid_routes(&json!({
            "customModels": [{
                "id": "custom:stable", "model": "gpt-5", "provider": "openai",
                "baseUrl": "https://api.gmi-serving.com/v1",
                "apiKey": "fixture-not-a-real-key",
            }]
        }));
        let text = jsonl(&[json!({
            "owner": "user-a", "timestamp": TS_ISO,
            "message": { "modelId": "custom:stable", "apiProvider": "openai", "usage": { "inputTokens": 100 } },
        })]);
        let parsed = parse_droid_session("d", &json!({}), &text, NOW, &routes);
        let session = parsed.session.unwrap();
        // the route's baseUrl evidence beats the apiProvider protocol label
        assert_eq!(session.models[0].provider.as_deref(), Some("gmi"));
        assert_eq!(session.models[0].model, "gpt-5");
        assert!(session.models[0].account.is_some());
        // only routing metadata was copied out of the config
        for route in routes.values() {
            let serialized = serde_json::to_string(route).unwrap();
            assert!(!serialized.contains("apiKey"));
            assert!(!serialized.contains("fixture-not-a-real-key"));
        }
        assert_eq!(session.model_basis, Some(ModelBasis::Request));
    }

    #[test]
    fn an_api_protocol_alone_does_not_claim_the_serving_upstream() {
        // Ported from the TS backend test (backend.test.ts:528).
        let text = jsonl(&[json!({
            "timestamp": TS_ISO,
            "message": { "modelId": "m", "apiProvider": "openai", "usage": { "inputTokens": 100 } },
        })]);
        let parsed = parse_droid_session("d", &json!({}), &text, NOW, &DroidRoutes::new());
        let session = parsed.session.unwrap();
        assert_eq!(session.models[0].provider, None);
        assert_eq!(session.models[0].model, "m");
    }

    #[test]
    fn a_snapshot_only_remainder_is_kept_as_unknown_not_scaled_onto_requests() {
        // Ported from the TS backend test (backend.test.ts:535).
        let settings = json!({ "tokenUsage": { "inputTokens": 150 } });
        let text = jsonl(&[json!({
            "timestamp": TS_ISO, "message": { "modelId": "m", "usage": { "inputTokens": 100 } },
        })]);
        let parsed = parse_droid_session("d", &settings, &text, NOW, &DroidRoutes::new());
        let session = parsed.session.unwrap();
        assert_eq!(
            session
                .models
                .iter()
                .find(|m| m.model == "m")
                .unwrap()
                .tokens
                .input,
            100
        );
        let unknown = session
            .models
            .iter()
            .find(|m| m.model == "unknown")
            .unwrap();
        assert_eq!(unknown.tokens.input, 50);
        assert_eq!(unknown.provider, None);
        assert_eq!(unknown.account, None);
        assert_eq!(total_tokens(&session.tokens), 150);
        assert_eq!(session.model_basis, Some(ModelBasis::Unknown));
    }

    #[test]
    fn partial_requests_reconcile_reasoning_overlap_before_the_remainder() {
        // Ported from the TS backend test (backend.test.ts:543).
        let settings = json!({
            "tokenUsage": { "inputTokens": 100, "outputTokens": 20, "thinkingTokens": 10 }
        });
        let text = jsonl(&[json!({
            "timestamp": TS_ISO,
            "message": { "modelId": "m", "usage": { "inputTokens": 30, "outputTokens": 10, "thinkingTokens": 5 } },
        })]);
        let parsed = parse_droid_session("d", &settings, &text, NOW, &DroidRoutes::new());
        let result = normalized(vec![parsed.session.unwrap()], "droid");
        let agg = tokenwhor_core::aggregate::aggregate(&result.sessions);
        assert_eq!(agg.grand_total, 120);
        assert_eq!(
            agg.by_model.iter().find(|m| m.model == "m").unwrap().total,
            40
        );
        assert_eq!(
            agg.by_model
                .iter()
                .find(|m| m.model == "unknown")
                .unwrap()
                .total,
            80
        );
        let expected = TokenBreakdown {
            input: 100,
            output: 10,
            cache_read: 0,
            cache_write: 0,
            reasoning: 10,
        };
        assert_eq!(result.sessions[0].tokens, expected);
    }

    #[test]
    fn the_backend_fixture_rows_scan_to_one_session_of_100_tokens_each() {
        // Ported from the TS loadAll integration fixture (backend.test.ts:887-891):
        // droid settings+jsonl pair (owner in the jsonl, model in settings) and
        // the codebuff Manifold message log.
        let dir = TempDir::new("fixture");
        let sessions = dir.path("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("s.settings.json"),
            serde_json::to_string(&json!({
                "model": "gpt-5", "upstream": "gmi", "tokenUsage": { "inputTokens": 100 }
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            sessions.join("s.jsonl"),
            jsonl(&[json!({
                "owner": "a", "timestamp": TS_ISO, "message": { "modelId": "gpt-5" }
            })]),
        )
        .unwrap();
        let droid = load_droid(&sessions, &dir.path("no-config.json"));
        assert!(droid.installed);
        assert!(droid.error.is_none(), "{:?}", droid.error);
        assert_eq!(droid.sessions.len(), 1);
        let session = &droid.sessions[0];
        assert_eq!(total_tokens(&session.tokens), 100);
        assert_eq!(session.models[0].provider.as_deref(), Some("gmi"));
        assert_eq!(session.id, "s");
        // the owner line recorded one identity -> session-level attribution
        assert!(session.account.is_some());
        let result = normalized(vec![session.clone()], "droid");
        assert_eq!(result.coverage.as_ref().unwrap().status, CoverageStatus::Ok);
        assert_eq!(result.coverage.as_ref().unwrap().account_tokens, 100);
        assert_eq!(result.coverage.as_ref().unwrap().provider_tokens, 100);

        let manifold = dir.path("manifold");
        std::fs::create_dir_all(&manifold).unwrap();
        std::fs::write(
            manifold.join("s.json"),
            serde_json::to_string(&json!({
                "id": "s", "account_id": "a",
                "messages": [{ "model": "gpt-5", "provider": "gmi", "timestamp": TS_ISO,
                               "metadata": { "usage": { "input_tokens": 100 } } }],
            }))
            .unwrap(),
        )
        .unwrap();
        let codebuff = load_codebuff(&manifold);
        assert!(codebuff.installed);
        assert!(codebuff.error.is_none(), "{:?}", codebuff.error);
        assert_eq!(codebuff.sessions.len(), 1);
        let cs = &codebuff.sessions[0];
        assert_eq!(total_tokens(&cs.tokens), 100);
        assert_eq!(cs.models[0].provider.as_deref(), Some("gmi"));
        assert_eq!(cs.models[0].model, "gpt-5");
        assert_eq!(cs.model_basis, Some(ModelBasis::Request));
        let cresult = normalized(vec![cs.clone()], "codebuff");
        assert_eq!(
            cresult.coverage.as_ref().unwrap().status,
            CoverageStatus::Ok
        );
        assert_eq!(cresult.coverage.as_ref().unwrap().account_tokens, 100);
    }

    #[test]
    fn duplicate_events_count_once_and_usage_aliases_all_resolve() {
        // the fingerprint: (j.id ?? message.id, timestamp, model, usage)
        let line = |id: Option<&str>, input: i64| {
            json!({
                "id": id, "timestamp": TS_ISO,
                "message": { "modelId": "glm-4.5", "usage": {
                    "input": input, "output_tokens": 3, "cacheRead": 4, "cache_creation_input_tokens": 5, "reasoning_tokens": 2 } },
            })
        };
        let text = jsonl(&[
            line(Some("e1"), 10),
            line(Some("e1"), 10), // exact duplicate: dropped
            line(Some("e2"), 7),  // same usage, different id: counted
        ]);
        let parsed = parse_droid_session("d", &json!({}), &text, NOW, &DroidRoutes::new());
        let session = parsed.session.unwrap();
        assert_eq!(session.models.len(), 1);
        let m = &session.models[0];
        assert_eq!(m.tokens.input, 17);
        assert_eq!(m.tokens.output, 6, "two counted events x output 3");
        assert_eq!(m.tokens.cache_read, 8);
        assert_eq!(m.tokens.cache_write, 10);
        assert_eq!(m.tokens.reasoning, 4);
        assert_eq!(session.daily.as_ref().unwrap().len(), 1);
        assert_eq!(session.daily.as_ref().unwrap()[0].tokens.input, 17);
        assert_eq!(session.day_basis, Some(DayBasis::Request));
        assert_eq!(session.started_at, NOW);
        assert_eq!(session.last_active_at, NOW);
    }

    #[test]
    fn accounts_and_cwd_follow_the_log_and_unparsable_lines_skip() {
        let text = jsonl(&[
            json!({ "owner": "user-a", "cwd": "/first", "timestamp": TS_ISO,
                    "message": { "modelId": "m", "usage": { "inputTokens": 10 } } }),
            json!({ "owner": "user-b", "cwd": "/second", "timestamp": TS_ISO,
                    "message": { "modelId": "m", "usage": { "inputTokens": 20 } } }),
            json!({ "owner": "user-a", "timestamp": TS_ISO,
                    "message": { "modelId": "m", "usage": { "inputTokens": 5 } } }),
        ]) + "not json\n";
        let parsed = parse_droid_session(
            "d",
            &json!({ "cwd": "/settings" }),
            &text,
            NOW,
            &DroidRoutes::new(),
        );
        assert_eq!(parsed.skipped, 1);
        let session = parsed.session.unwrap();
        assert_eq!(session.project, "/second", "the last cwd wins");
        // two identities among the parts -> no session-level account
        assert_eq!(session.account, None);
        assert_eq!(session.models.len(), 2);
        let mut ids: Vec<&str> = session
            .models
            .iter()
            .map(|m| m.account.as_ref().unwrap().id.as_str())
            .collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 2, "each part keeps its own identity");
        assert_eq!(total_tokens(&session.tokens), 35);
    }

    #[test]
    fn provider_locks_only_count_when_they_name_a_billing_upstream() {
        // providerLock is read from the message (or settings) — droidProviderName
        // never sees the line root
        let line = |lock: &str| {
            json!({ "timestamp": TS_ISO,
                    "message": { "modelId": "m", "usage": { "inputTokens": 1 }, "providerLock": lock } })
        };
        let parsed = parse_droid_session(
            "d",
            &json!({}),
            &jsonl(&[line("Anthropic")]),
            NOW,
            &DroidRoutes::new(),
        );
        // 'anthropic' is a protocol here, not one of the four billing locks
        assert_eq!(parsed.session.unwrap().models[0].provider, None);
        let parsed = parse_droid_session(
            "d",
            &json!({}),
            &jsonl(&[line("GMI")]),
            NOW,
            &DroidRoutes::new(),
        );
        assert_eq!(
            parsed.session.unwrap().models[0].provider.as_deref(),
            Some("gmi")
        );
        // settings-level upstream evidence also routes
        let parsed = parse_droid_session(
            "d",
            &json!({ "upstream": "fireworks" }),
            &jsonl(&[
                json!({ "timestamp": TS_ISO, "message": { "modelId": "m", "usage": { "inputTokens": 1 } } }),
            ]),
            NOW,
            &DroidRoutes::new(),
        );
        assert_eq!(
            parsed.session.unwrap().models[0].provider.as_deref(),
            Some("fireworks-ai")
        );
    }

    #[test]
    fn droid_routes_use_ids_and_display_names_and_skip_non_objects() {
        let routes = droid_routes(&json!({
            "customModels": [
                { "id": "by-id", "displayName": "Shown", "model": "m1", "baseUrl": "https://api.gmi-serving.com" },
                { "displayName": "No Id", "model": "m2" },
                { "id": "no-model" },
                "garbage",
                null,
            ]
        }));
        assert_eq!(routes.len(), 3, "by-id, custom:Shown, custom:No Id");
        assert_eq!(routes.get("by-id").unwrap().model, "m1");
        assert_eq!(
            routes.get("by-id").unwrap().provider.as_deref(),
            Some("gmi")
        );
        assert_eq!(routes.get("custom:Shown").unwrap().model, "m1");
        assert_eq!(routes.get("custom:No Id").unwrap().model, "m2");
        assert!(droid_routes(&json!({})).is_empty());
        assert!(droid_routes(&json!({ "customModels": "nope" })).is_empty());
        assert!(
            droid_routes(&json!({ "custom_models": [{ "id": "snake", "model": "m3" }] }))
                .contains_key("snake")
        );
    }

    #[test]
    fn a_droid_directory_load_scans_pairs_and_reports_skips() {
        let dir = TempDir::new("droid-load");
        let sessions = dir.path("sessions");
        std::fs::create_dir_all(sessions.join("nested")).unwrap();
        // healthy pair with a route-resolved model
        std::fs::write(
            sessions.join("one.settings.json"),
            serde_json::to_string(&json!({ "tokenUsage": { "inputTokens": 60 } })).unwrap(),
        )
        .unwrap();
        std::fs::write(
            sessions.join("one.jsonl"),
            jsonl(&[json!({
                "timestamp": TS_ISO, "message": { "modelId": "m", "usage": { "inputTokens": 60 } }
            })]),
        )
        .unwrap();
        // snapshot-only pair (no jsonl at all)
        std::fs::write(
            sessions.join("nested/two.settings.json"),
            serde_json::to_string(
                &json!({ "model": "glm-4.5", "tokenUsage": { "inputTokens": 40 } }),
            )
            .unwrap(),
        )
        .unwrap();
        // a settings file that is not JSON costs one skip
        std::fs::write(sessions.join("bad.settings.json"), "{nope").unwrap();

        let config = dir.path("settings.json");
        std::fs::write(
            &config,
            serde_json::to_string(&json!({
                "customModels": [{ "id": "m", "model": "zai-org/GLM-5.3-Flash", "baseUrl": "https://api.gmi-serving.com" }]
            }))
            .unwrap(),
        )
        .unwrap();
        let result = load_droid(&sessions, &config);
        assert!(result.error.is_some());
        assert_eq!(
            result.error.as_deref(),
            Some("1 Droid record(s) could not be read")
        );
        assert_eq!(result.sessions.len(), 2);
        let one = result.sessions.iter().find(|s| s.id == "one").unwrap();
        // the route resolved the custom id to the real model name
        assert_eq!(one.models[0].model, "zai-org/GLM-5.3-Flash");
        assert_eq!(one.models[0].provider.as_deref(), Some("gmi"));
        assert_eq!(total_tokens(&one.tokens), 60);
        assert_eq!(one.name, "Droid session");
        let two = result.sessions.iter().find(|s| s.id == "two").unwrap();
        assert_eq!(two.models[0].model, "glm-4.5");
        assert_eq!(total_tokens(&two.tokens), 40);

        // a broken routes config costs one skip but the scan continues
        std::fs::write(&config, "{not json").unwrap();
        let broken = load_droid(&sessions, &config);
        assert_eq!(
            broken.error.as_deref(),
            Some("2 Droid record(s) could not be read")
        );
        assert_eq!(broken.sessions.len(), 2);

        // not installed
        let missing = load_droid(&dir.path("absent"), &config);
        assert!(!missing.installed);
        assert!(missing.sessions.is_empty());
        assert!(missing.error.is_none());
    }

    #[test]
    fn codebuff_reads_run_state_usage_chat_arrays_and_falls_back_to_names() {
        let dir = TempDir::new("codebuff");
        std::fs::create_dir_all(&dir.0).unwrap();
        std::fs::write(
            dir.path("log.json"),
            serde_json::to_string(&json!({
                "account_id": "session-owner",
                "chat": [
                    { "model": "gpt-5", "provider": "gmi", "timestamp": TS_ISO,
                      "runState": { "usage": { "inputTokens": 50 } },
                      "account_id": "msg-owner" },
                    { "model": "gpt-5", "provider": "gmi", "timestamp": TS_ISO,
                      "runState": { "usage": { "inputTokens": 25 } } },
                    { "model": "glm-4.5", "timestamp": TS_ISO,
                      "metadata": { "usage": { "inputTokens": 10 } } },
                    { "timestamp": TS_ISO },  // no usage -> skipped line
                ],
            }))
            .unwrap(),
        )
        .unwrap();
        // a non-JSON file costs one skip
        std::fs::write(dir.path("broken.json"), "{nope").unwrap();
        // an all-zero usage object builds a zero part: no session from it
        std::fs::write(
            dir.path("zero.json"),
            serde_json::to_string(&json!({
                "messages": [{ "model": "m", "timestamp": TS_ISO, "metadata": { "usage": { "inputTokens": 0 } } }]
            }))
            .unwrap(),
        )
        .unwrap();
        let result = load_codebuff(&dir.0);
        assert_eq!(
            result.error.as_deref(),
            Some("1 Codebuff record(s) could not be read")
        );
        assert_eq!(result.sessions.len(), 1);
        let session = &result.sessions[0];
        // id falls back to the file name; project to ''
        assert_eq!(session.id, "log");
        assert_eq!(session.project, "");
        assert_eq!(session.models.len(), 3);
        // the message-level identity split the same model into two parts:
        // 50 under the message owner, 25 under the session owner
        let gpt_parts: Vec<i64> = {
            let mut v: Vec<i64> = session
                .models
                .iter()
                .filter(|m| m.model == "gpt-5")
                .map(|m| m.tokens.input)
                .collect();
            v.sort();
            v
        };
        assert_eq!(gpt_parts, vec![25, 50]);
        let owners: Vec<&str> = session
            .models
            .iter()
            .filter(|m| m.model == "gpt-5")
            .map(|m| m.account.as_ref().unwrap().id.as_str())
            .collect();
        assert_eq!(owners.len(), 2);
        assert_ne!(owners[0], owners[1], "two distinct identities");
        assert_eq!(total_tokens(&session.tokens), 85);
        assert_eq!(session.model_basis, Some(ModelBasis::Request));
        assert!(session.daily.is_none() && session.day_basis.is_none());
        // no not-installed error path
        let missing = load_codebuff(&dir.path("absent"));
        assert!(!missing.installed);
        assert!(missing.error.is_none());
    }

    /// Read-only validation against the live ~/.factory data on this machine.
    /// Internal conservation plus the lifetime floor: every session's total
    /// must be at least its settings file's exclusive lifetime snapshot
    /// (disjoint view), and every model part must be non-negative.
    #[test]
    #[ignore = "validates against the live ~/.factory data on this machine"]
    fn live_droid_sessions_conserve_their_lifetime_snapshots() {
        let home_dir = home();
        let sessions_dir = home_dir.join(".factory").join("sessions");
        if !sessions_dir.exists() {
            eprintln!(
                "no live droid data at {} — skipping",
                sessions_dir.display()
            );
            return;
        }
        let result = load_droid(&sessions_dir, &droid_config_path());
        assert!(result.installed);
        assert!(
            !result.sessions.is_empty(),
            "this machine has live sessions"
        );

        // settings-lifetime floor (a mini usage_tokens): session ids are file
        // basenames and the SAME basename can exist in several session
        // directories, so floors are summed per id — each session's total
        // covers its own file's snapshot, so the group sums must too
        let lifetime_of = |settings: &Json| -> i64 {
            let lifetime = first_present(settings, &["tokenUsage", "usage"]).unwrap_or(settings);
            disjoint_total(&usage_tokens(lifetime))
        };
        let settings_files =
            walk_files(&sessions_dir, |name| name.ends_with(".settings.json")).unwrap();
        assert!(result.sessions.len() <= settings_files.len());
        let mut floor_by_id: HashMap<String, i64> = HashMap::new();
        for path in &settings_files {
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            let Ok(settings) = serde_json::from_str::<Json>(&text) else {
                continue;
            };
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let id = name.strip_suffix(".settings.json").unwrap_or(name);
            *floor_by_id.entry(id.to_string()).or_default() += lifetime_of(&settings);
        }
        let mut session_sum_by_id: HashMap<&str, i64> = HashMap::new();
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
            *session_sum_by_id.entry(session.id.as_str()).or_default() +=
                total_tokens(&session.tokens);
            if let Some(daily) = &session.daily {
                let sum: i64 = daily.iter().map(|d| total_tokens(&d.tokens)).sum();
                assert!(sum <= total_tokens(&session.tokens));
            }
        }
        let expected: i64 = floor_by_id.values().sum();
        for (id, floor) in &floor_by_id {
            let observed = session_sum_by_id.get(id.as_str()).copied().unwrap_or(0);
            assert!(
                observed >= *floor,
                "sessions for {id} total {observed} below their lifetime snapshots {floor}"
            );
        }
        let grand: i64 = result
            .sessions
            .iter()
            .map(|s| total_tokens(&s.tokens))
            .sum();
        assert!(grand >= expected);
        eprintln!(
            "live droid: {} sessions, {} tokens (lifetime floor {}), error {:?}",
            result.sessions.len(),
            grand,
            expected,
            result.error
        );
    }
}
