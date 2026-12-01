//! Ported 1:1 from the TS repo's `packages/core/src/summary.ts`.

use crate::aggregate::aggregate;
use crate::format::day_key;
use crate::types::{HarnessId, HarnessResult};
use serde::{Deserialize, Serialize};

/// Totals a device publishes about itself. Every device can read every
/// summary, so this is deliberately counts only: no accounts, projects, titles
/// or paths (TS `DeviceSummary`, summary.ts:9).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSummary {
    pub schema: i32,
    pub generated_at: String,
    pub tokens: i64,
    pub sessions: usize,
    pub cost_usd: Option<f64>,
    /// True when some usage had no known price, so costUsd is a floor.
    pub cost_has_unknown: bool,
    pub by_harness: Vec<DeviceHarnessTotal>,
    pub first_day: Option<String>,
    pub last_day: Option<String>,
    pub last7_tokens: i64,
    /// Harnesses that failed to read on the last sync; the totals above are
    /// LOW by that much.
    pub harnesses_failed: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceHarnessTotal {
    pub id: HarnessId,
    pub tokens: i64,
}

pub fn summarize(harnesses: &[HarnessResult], now_ms: i64) -> DeviceSummary {
    let all_sessions: Vec<crate::types::SessionUsage> = harnesses
        .iter()
        .flat_map(|h| h.sessions.iter().cloned())
        .collect();
    let agg = aggregate(&all_sessions);
    let since = day_key(now_ms - 6 * 86_400_000);
    let mut by_harness: Vec<DeviceHarnessTotal> = agg
        .by_harness
        .iter()
        .map(|(id, h)| DeviceHarnessTotal {
            id: id.clone(),
            tokens: h.total,
        })
        .collect();
    by_harness.sort_by_key(|h| std::cmp::Reverse(h.tokens));
    let generated_at = chrono::TimeZone::timestamp_millis_opt(&chrono::Local, now_ms)
        .single()
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default();
    DeviceSummary {
        schema: 1,
        generated_at,
        tokens: agg.grand_total,
        sessions: agg.session_count,
        cost_usd: agg.total_cost_usd,
        cost_has_unknown: agg.total_cost_has_unknown,
        by_harness,
        first_day: agg.by_day.first().map(|d| d.day.clone()),
        last_day: agg.by_day.last().map(|d| d.day.clone()),
        last7_tokens: agg
            .by_day
            .iter()
            .filter(|d| d.day.as_str() >= since.as_str())
            .map(|d| d.total)
            .sum(),
        harnesses_failed: harnesses
            .iter()
            .filter(|h| {
                h.installed
                    && matches!(
                        h.coverage.as_ref().map(|c| c.status),
                        Some(crate::types::CoverageStatus::Error)
                            | Some(crate::types::CoverageStatus::Timeout)
                    )
            })
            .count(),
    }
}
