//! Ported 1:1 from the TS repo's `packages/core/src/normalize.ts`.

use crate::aggregate::aggregate;
use crate::types::{
    CoverageStatus, HarnessCoverage, HarnessId, HarnessResult, ProviderInfo, SessionUsage,
    TokenBreakdown, disjointize,
};

/// Attribution coverage of a session set (TS `attributionCoverage`,
/// normalize.ts:5). "Counts describe attribution coverage, not completeness of
/// lifetime usage."
pub struct AttributionCoverage {
    pub provider_tokens: i64,
    pub account_tokens: i64,
    pub model_tokens: i64,
}

pub fn attribution_coverage(sessions: &[SessionUsage]) -> AttributionCoverage {
    let rows = &aggregate(sessions).by_attribution;
    let mut out = AttributionCoverage {
        provider_tokens: 0,
        account_tokens: 0,
        model_tokens: 0,
    };
    for r in rows {
        if let Some(provider) = &r.provider
            && provider != "unknown"
            && !provider.starts_with("unidentified")
        {
            out.provider_tokens += r.total;
        }
        if r.account.is_some() {
            out.account_tokens += r.total;
        }
        if !r.model.is_empty() && r.model != "unknown" {
            out.model_tokens += r.total;
        }
    }
    out
}

/// Wall-clock now in epoch ms. TS calls `Date.now()`; the only environment
/// read either version makes.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Clamp one breakdown to a finite, non-negative integer at the boundary
/// (TS `normalize`, normalize.ts:21). Rust values are already integers, so the
/// Number()/NaN coercion collapses to the non-negativity clamp.
fn normalize_breakdown(t: &mut TokenBreakdown) {
    t.input = t.input.max(0);
    t.output = t.output.max(0);
    t.cache_read = t.cache_read.max(0);
    t.cache_write = t.cache_write.max(0);
    t.reasoning = t.reasoning.max(0);
    disjointize(t);
}

/// Normalize once, including providers that reuse a token object in their model
/// (TS `normalizeResult`, normalize.ts:15). The TS WeakSet guards against
/// double-`disjointize` of a SHARED object; Rust breakdowns are values, so each
/// is normalized exactly once by construction.
pub fn normalize_result(mut result: HarnessResult, provider: &ProviderInfo) -> HarnessResult {
    result.id = provider.id.clone();
    result.name = provider.name.clone();
    let mut skipped = result
        .coverage
        .as_ref()
        .map(|c| c.skipped_records)
        .unwrap_or(0);

    let mut sessions: Vec<SessionUsage> = Vec::new();
    for mut s in result.sessions {
        // TS validates `typeof s.id === 'string' && s.id && Array.isArray(s.models)`
        // against untyped provider output; the Vec/SessionUsage types already
        // guarantee the models shape, leaving the empty-id check.
        if s.id.is_empty() {
            skipped += 1;
            continue;
        }
        s.harness = provider.id.clone();
        normalize_breakdown(&mut s.tokens);
        for m in &mut s.models {
            normalize_breakdown(&mut m.tokens);
        }
        if let Some(daily) = &mut s.daily {
            for d in daily.iter_mut() {
                normalize_breakdown(&mut d.tokens);
            }
        }
        sessions.push(s);
    }
    result.sessions = sessions;

    if skipped > 0 && result.error.is_none() {
        result.error = Some(format!(
            "{skipped} record(s) could not be read or normalized"
        ));
    }

    let status = match &result.coverage {
        Some(c) if c.status == CoverageStatus::Timeout => CoverageStatus::Timeout,
        _ => {
            if result.error.is_some() {
                if result.sessions.is_empty() {
                    CoverageStatus::Error
                } else {
                    CoverageStatus::Partial
                }
            } else if !result.installed {
                CoverageStatus::Missing
            } else if result.sessions.is_empty() {
                CoverageStatus::Empty
            } else {
                CoverageStatus::Ok
            }
        }
    };
    let now = now_ms();
    let coverage = attribution_coverage(&result.sessions);
    result.coverage = Some(HarnessCoverage {
        status,
        scanned_at: now,
        fresh_sessions: result.sessions.len() as i64,
        retained_sessions: 0,
        skipped_records: skipped,
        provider_tokens: coverage.provider_tokens,
        account_tokens: coverage.account_tokens,
        model_tokens: coverage.model_tokens,
        last_observed_at: Some(now),
        history_error: None,
    });
    result
}

impl ProviderInfo {
    /// The TS `Pick<Provider, 'id' | 'name' | 'dataPath'>` test builders use.
    pub fn new(id: &str, name: &str, data_path: &str) -> Self {
        ProviderInfo {
            id: HarnessId::new(id),
            name: name.to_string(),
            data_path: data_path.to_string(),
        }
    }
}
