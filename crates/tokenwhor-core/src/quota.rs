//! Ported 1:1 from the TS repo's `packages/core/src/quota.ts`.

use crate::types::{AccountRef, HarnessId, QuotaSnapshot, QuotaUnit};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

/// `finite` (quota.ts:3): a non-negative finite number or nothing.
fn finite(v: Option<&serde_json::Value>) -> Option<f64> {
    match v {
        Some(serde_json::Value::Number(n)) => n.as_f64().filter(|x| x.is_finite() && *x >= 0.0),
        _ => None,
    }
}

/// Codex exposes window percentages, not an absolute remaining token budget
/// (TS `codexQuotas`, quota.ts:7).
pub fn codex_quotas(
    raw: &serde_json::Value,
    provider: Option<&str>,
    account: Option<&AccountRef>,
    observed_at: i64,
) -> Vec<QuotaSnapshot> {
    if raw.is_null() || observed_at <= 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for scope in ["primary", "secondary"] {
        let Some(window) = raw.get(scope) else {
            continue;
        };
        let Some(used) = finite(window.get("used_percent")) else {
            continue;
        };
        if used > 100.0 {
            continue;
        }
        let reset = finite(window.get("resets_at"));
        let limit_id = match raw.get("limit_id") {
            Some(serde_json::Value::String(s)) => s.as_str(),
            _ => "default",
        };
        out.push(QuotaSnapshot {
            harness: HarnessId::new("codex"),
            provider: provider.map(str::to_string),
            account: account.cloned(),
            scope: format!("{limit_id}:{scope}"),
            unit: QuotaUnit::Percent,
            used: Some(used),
            limit: Some(100.0),
            remaining: Some(100.0 - used),
            resets_at: reset.map(|r| (r * 1000.0) as i64),
            observed_at,
            source: crate::types::QuotaSource::Recorded,
        });
    }
    out
}

pub fn latest_quotas(quotas: &[QuotaSnapshot]) -> Vec<QuotaSnapshot> {
    let mut latest: IndexMap<String, QuotaSnapshot> = IndexMap::new();
    for q in quotas {
        if q.observed_at <= 0 {
            continue;
        }
        let key = quota_key_of(q);
        let replace = match latest.get(&key) {
            None => true,
            Some(prev) => prev.observed_at < q.observed_at,
        };
        if replace {
            latest.insert(key, q.clone());
        }
    }
    let mut out: Vec<QuotaSnapshot> = latest.into_values().collect();
    out.sort_by_key(|q| std::cmp::Reverse(q.observed_at));
    out
}

fn quota_key_of(q: &QuotaSnapshot) -> String {
    serde_json::to_string(&(
        q.harness.as_str(),
        q.provider.as_deref(),
        q.account.as_ref().map(|a| a.id.as_str()),
        q.scope.as_str(),
        q.unit,
    ))
    .unwrap_or_default()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuotaStatus {
    Recorded,
    Stale,
    Expired,
}

pub fn quota_status(q: &QuotaSnapshot, now_ms: i64) -> QuotaStatus {
    if let Some(resets_at) = q.resets_at
        && resets_at <= now_ms
    {
        return QuotaStatus::Expired;
    }
    if now_ms - q.observed_at > 15 * 60_000 {
        QuotaStatus::Stale
    } else {
        QuotaStatus::Recorded
    }
}

/// A quota window with its freshness status; `remaining` is nulled unless the
/// observation is current (TS `quotaSummary` windows).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindow {
    #[serde(flatten)]
    pub quota: QuotaSnapshot,
    pub status: QuotaStatus,
    pub remaining: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuotaAvailability {
    Recorded,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaSummary {
    pub availability: QuotaAvailability,
    pub windows: Vec<QuotaWindow>,
}

pub fn quota_summary(harness: &HarnessId, quotas: &[QuotaSnapshot], now_ms: i64) -> QuotaSummary {
    let recorded = latest_quotas(
        &quotas
            .iter()
            .filter(|q| &q.harness == harness)
            .cloned()
            .collect::<Vec<_>>(),
    );
    let availability = if recorded.is_empty() {
        QuotaAvailability::Unavailable
    } else {
        QuotaAvailability::Recorded
    };
    QuotaSummary {
        availability,
        windows: recorded
            .into_iter()
            .map(|q| {
                let status = quota_status(&q, now_ms);
                let remaining = if status == QuotaStatus::Recorded {
                    q.remaining
                } else {
                    None
                };
                QuotaWindow {
                    quota: q,
                    status,
                    remaining,
                }
            })
            .collect(),
    }
}
