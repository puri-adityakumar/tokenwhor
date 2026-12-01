//! Ported 1:1 from the TS repo's `packages/core/src/types.ts`.
//!
//! Timestamps are epoch milliseconds (`i64`); day keys are local-time
//! "YYYY-MM-DD" strings, exactly as in TS.

use chrono::TimeZone;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

/// The registry every surface agrees on (TS `HARNESS_IDS`, types.ts:1).
/// Harness ids stay open strings: TS's `HarnessId` is a string union that, at
/// runtime, flows through every map keyed by it — an unknown id must behave
/// like any other key, not be rejected.
pub const HARNESS_IDS: [&str; 18] = [
    "codex",
    "opencode",
    "hermes",
    "claude",
    "gemini",
    "cline",
    "commandcode",
    "zcode",
    "zed",
    "pi",
    "amp",
    "crush",
    "goose",
    "qwen",
    "kimi",
    "droid",
    "codebuff",
    "grok",
];

/// A harness id. Transparent wrapper: serializes to/from the bare string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HarnessId(pub String);

impl HarnessId {
    pub fn new(id: &str) -> Self {
        HarnessId(id.to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for HarnessId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for HarnessId {
    fn from(id: &str) -> Self {
        HarnessId(id.to_string())
    }
}

/// Normalized, DISJOINT token buckets, so
/// `total = input + output + cacheRead + cacheWrite + reasoning`.
///
/// Two source conventions have to be normalized away, because every mainstream
/// API reports them as *overlapping* rather than disjoint:
///
/// - **cache**: OpenAI/Codex fold cached prompts into `input_tokens`, so
///   `input` is decremented by the cached portion and `cacheRead` carries it.
/// - **reasoning**: reasoning/thinking tokens are a SUBSET of completion/output
///   tokens (OpenAI `completion_tokens` includes `reasoning_tokens`; Anthropic
///   `output_tokens` includes thinking; DeepSeek/GLM behave the same). So
///   `output` here means "output EXCLUDING reasoning" and `reasoning` is the
///   separate remainder. Sum is unchanged; the split matches the vendor total.
///
/// Providers MUST run their raw numbers through [`disjointize`] before use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenBreakdown {
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub reasoning: i64,
}

/// How a cost figure was derived (TS `CostSource`, types.ts:50).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CostSource {
    /// the harness itself recorded this cost
    Reported,
    /// computed from list price x a provider multiplier we have an entry for
    Estimated,
    /// computed from list price, but the provider had NO multiplier entry (1.0 assumed)
    Assumed,
    /// no list price for this model, or the harness reported nothing
    Unknown,
}

impl CostSource {
    /// WEAKEST-source ranking (aggregate.ts:177): `Unknown` poisons, then
    /// `Assumed`, then `Estimated`/`Reported`.
    fn rank(self) -> u8 {
        match self {
            CostSource::Reported => 0,
            CostSource::Estimated => 1,
            CostSource::Assumed => 2,
            CostSource::Unknown => 3,
        }
    }

    pub fn weakest(self, other: CostSource) -> CostSource {
        if self.rank() >= other.rank() {
            self
        } else {
            other
        }
    }
}

/// Upstream provider/account that served the model, when the harness records it
/// (TS `ModelUsage`, types.ts:32).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub model: String,
    /// Upstream provider that served the model (e.g. codex's model_provider,
    /// hermes' billing_provider, zed's zed.dev | google). Distinguishes the
    /// same model served by different providers so cost + rollup don't collapse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Opaque local identity, never an email, credential, or API key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<AccountRef>,
    pub tokens: TokenBreakdown,
    /// USD cost attributable to this model; null when pricing is unknown
    pub cost_usd: Option<f64>,
    pub cost_source: CostSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_calls: Option<i64>,
}

/// Snapshot model settings are not a historical per-request breakdown
/// (TS `modelBasis`, types.ts:65).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelBasis {
    Request,
    Snapshot,
    Unknown,
}

/// How a session's tokens were distributed across days (TS `DayBasis`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DayBasis {
    /// from per-request timestamps — trustworthy for ranges/charts
    Request,
    /// the whole session collapsed onto one day (last activity)
    Session,
}

/// One normalized session (TS `SessionUsage`, types.ts:60).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsage {
    pub id: String,
    pub harness: HarnessId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<AccountRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_basis: Option<ModelBasis>,
    /// Human-friendly session/thread name when the harness has one
    pub name: String,
    /// Working directory / project path
    pub project: String,
    /// Primary model for display
    pub model: String,
    /// epoch ms
    pub started_at: i64,
    /// epoch ms
    pub last_active_at: i64,
    pub tokens: TokenBreakdown,
    pub cost_usd: Option<f64>,
    pub cost_source: CostSource,
    /// Per-model breakdown when the harness records one
    pub models: Vec<ModelUsage>,
    /// Per-day split from per-request timestamps. When present, `aggregate()`
    /// uses it instead of collapsing the session onto `lastActiveAt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily: Option<Vec<DaySlice>>,
    /// How `daily`/fallback dating was derived; absent means 'session'
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_basis: Option<DayBasis>,
    /// A self-reported cumulative figure for reconciliation, never summed into
    /// totals — it overlaps parsed sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<ReportedUsage>,
}

/// Deserialize a `Option<Option<f64>>` so an explicit JSON `null` becomes
/// `Some(None)` and an absent key stays `None` — the exact TS
/// `costUsd?: number | null` three-state shape. (Plain nested `Option` treats
/// null as absent.)
fn deserialize_double_option<'de, D>(deserializer: D) -> Result<Option<Option<f64>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<f64>::deserialize(deserializer).map(Some)
}

/// Cumulative usage a harness reports about itself, for parsed-vs-reported gaps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedUsage {
    pub total_tokens: i64,
    /// optional AND nullable in TS (`costUsd?: number | null`): `None` = key
    /// absent, `Some(None)` = explicit null.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub cost_usd: Option<Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of: Option<i64>,
}

/// One calendar day of a session's usage (TS `DaySlice`, types.ts:215).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaySlice {
    /// YYYY-MM-DD, local time
    pub day: String,
    pub tokens: TokenBreakdown,
    /// optional AND nullable in TS
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub cost_usd: Option<Option<f64>>,
    /// set false by aggregate() when this slice absorbed unattributable tokens
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exact: Option<bool>,
}

/// One harness's scan result (TS `HarnessResult`, types.ts:107).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessResult {
    pub id: HarnessId,
    pub name: String,
    pub installed: bool,
    pub data_path: String,
    pub sessions: Vec<SessionUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<HarnessCoverage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quotas: Option<Vec<QuotaSnapshot>>,
}

/// Opaque local identity (TS `AccountRef`, types.ts:118).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRef {
    pub id: String,
    pub source: AccountSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountSource {
    Recorded,
    Mapped,
}

/// Reader coverage for one scan (TS `HarnessCoverage`, types.ts:123).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoverageStatus {
    Ok,
    Empty,
    Missing,
    Partial,
    Error,
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessCoverage {
    pub status: CoverageStatus,
    pub scanned_at: i64,
    pub fresh_sessions: i64,
    pub retained_sessions: i64,
    pub skipped_records: i64,
    /// Counts describe attribution coverage, not completeness of lifetime usage.
    pub provider_tokens: i64,
    pub account_tokens: i64,
    pub model_tokens: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuotaUnit {
    Percent,
    Tokens,
    Requests,
    Usd,
    Credits,
}

/// A locally recorded limit, not a live billing balance (TS `QuotaSnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaSnapshot {
    pub harness: HarnessId,
    pub provider: Option<String>,
    pub account: Option<AccountRef>,
    pub scope: String,
    pub unit: QuotaUnit,
    pub used: Option<f64>,
    pub limit: Option<f64>,
    pub remaining: Option<f64>,
    pub resets_at: Option<i64>,
    pub observed_at: i64,
    pub source: QuotaSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuotaSource {
    Recorded,
}

/// The static identity of a provider, as `normalize_result` needs it. The TS
/// `Provider` interface also carries an async `load()`; that half is I/O and
/// belongs to the harnesses crate, not core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderInfo {
    pub id: HarnessId,
    pub name: String,
    pub data_path: String,
}

pub fn empty_tokens() -> TokenBreakdown {
    TokenBreakdown::default()
}

pub fn total_tokens(t: &TokenBreakdown) -> i64 {
    t.input + t.output + t.cache_read + t.cache_write + t.reasoning
}

pub fn add_tokens(a: &TokenBreakdown, b: &TokenBreakdown) -> TokenBreakdown {
    TokenBreakdown {
        input: a.input + b.input,
        output: a.output + b.output,
        cache_read: a.cache_read + b.cache_read,
        cache_write: a.cache_write + b.cache_write,
        reasoning: a.reasoning + b.reasoning,
    }
}

/// Make a raw (possibly overlapping) breakdown disjoint, in place.
///
/// `reasoning` is folded out of `output` so the five buckets stop
/// double-counting it. `cacheRead` is assumed already excluded from `input`
/// (providers that fold cache into input must subtract it themselves, the way
/// codex.ts does, since only they know the source convention).
///
/// Clamps at 0: a source that reports reasoning exceeding output is malformed,
/// and clamping keeps totals non-negative rather than propagating a negative.
pub fn disjointize(t: &mut TokenBreakdown) {
    if t.reasoning > 0 {
        t.output = (t.output - t.reasoning).max(0);
    }
}

/// Is this breakdown internally consistent (non-negative, reasoning inside output)?
pub fn is_disjoint(t: &TokenBreakdown) -> bool {
    t.input >= 0 && t.output >= 0 && t.cache_read >= 0 && t.cache_write >= 0 && t.reasoning >= 0
}

/// epoch ms -> "YYYY-MM-DD" in local time (TS `localDayKey`, types.ts:225).
pub fn local_day_key(ms: i64) -> String {
    match chrono::Local.timestamp_millis_opt(ms).single() {
        Some(d) => d.format("%Y-%m-%d").to_string(),
        // Out of chrono's representable range; TS would also render a
        // degenerate year here. Callers treat it as an unusable key.
        None => "0000-00-00".to_string(),
    }
}

/// A day key that is BOTH well-shaped and a real calendar date.
///
/// The shape test alone is not enough: a malformed key like `2026-13-01` must
/// be discarded, not rolled over to 2027-01-01 where it would break streak
/// detection. `NaiveDate::from_ymd_opt` validates the real calendar directly.
pub fn is_valid_day_key(day: &str) -> bool {
    let b = day.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let digits = |s: &[u8]| s.iter().all(|c| c.is_ascii_digit());
    if !digits(&b[0..4]) || !digits(&b[5..7]) || !digits(&b[8..10]) {
        return false;
    }
    let y: i32 = day[0..4].parse().unwrap_or(0);
    let m: u32 = day[5..7].parse().unwrap_or(0);
    let d: u32 = day[8..10].parse().unwrap_or(0);
    chrono::NaiveDate::from_ymd_opt(y, m, d).is_some()
}

/// Accumulates per-day token slices while a provider walks per-request rows
/// (TS `DayBuckets`, types.ts:258).
///
/// Drops rows with no usable timestamp rather than dumping them on an arbitrary
/// day — `aggregate()` re-bases the remainder onto the session's last-active
/// day, so a missing timestamp costs precision but never loses tokens.
#[derive(Default)]
pub struct DayBuckets {
    m: IndexMap<String, TokenBreakdown>,
}

impl DayBuckets {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, ts: Option<i64>, t: TokenBreakdown) {
        // TS: `if (!ts || !Number.isFinite(ts) || ts <= 0) return;` — i64 is
        // always finite, so this reduces to None-or-nonpositive.
        let ts = match ts {
            Some(ts) if ts > 0 => ts,
            _ => return,
        };
        if total_tokens(&t) <= 0 {
            return;
        }
        let day = local_day_key(ts);
        let merged = match self.m.get(&day) {
            Some(prev) => add_tokens(prev, &t),
            None => t,
        };
        self.m.insert(day, merged);
    }

    pub fn size(&self) -> usize {
        self.m.len()
    }

    /// Ascending by day; empty when nothing carried a timestamp.
    pub fn slices(&self) -> Vec<DaySlice> {
        let mut out: Vec<DaySlice> = self
            .m
            .iter()
            .map(|(day, tokens)| DaySlice {
                day: day.clone(),
                tokens: *tokens,
                cost_usd: None,
                exact: None,
            })
            .collect();
        out.sort_by(|a, b| a.day.cmp(&b.day));
        out
    }
}
