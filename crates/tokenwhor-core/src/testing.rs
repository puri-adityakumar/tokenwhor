//! Test builders, ported from the TS repo's `packages/core/src/testing.ts`
//! plus the `R`/`P` fixtures of `apps/cli/tests/fixtures/builders.ts`.
//!
//! `t` = a token breakdown with only input set; `s` = a one-model session
//! around it; `r` = a normalized `HarnessResult` for one harness. The
//! `account()` builder (which hashes identities the way the harnesses crate's
//! `account_from_metadata` will) lives in each crate's test support, because
//! hashing is a harnesses-crate concern.

use crate::normalize::normalize_result;
use crate::types::{
    CostSource, HarnessResult, ModelBasis, ModelUsage, ProviderInfo, SessionUsage, TokenBreakdown,
    empty_tokens,
};

pub fn t(input: i64) -> TokenBreakdown {
    TokenBreakdown {
        input,
        ..empty_tokens()
    }
}

pub fn s(input: i64) -> SessionUsage {
    SessionUsage {
        id: "s".to_string(),
        harness: crate::types::HarnessId::new("codex"),
        account: None,
        model_basis: Some(ModelBasis::Request),
        name: "Private prompt title".to_string(),
        project: "/private/project".to_string(),
        model: "m".to_string(),
        started_at: 1000,
        last_active_at: 2000,
        tokens: t(input),
        cost_usd: None,
        cost_source: CostSource::Unknown,
        models: vec![ModelUsage {
            model: "m".to_string(),
            provider: Some("gmi".to_string()),
            account: None,
            tokens: t(input),
            cost_usd: None,
            cost_source: CostSource::Unknown,
            api_calls: None,
        }],
        daily: None,
        day_basis: None,
        reported: None,
    }
}

/// TS `R(sessions, id, options)`: a normalized result for one harness, with
/// the TS `Partial<HarnessResult>` options applied to the RAW result before
/// normalization (that ordering is observable: `installed: false` must yield
/// coverage `missing`, which normalization computes).
pub fn r_with(
    sessions: Vec<SessionUsage>,
    id: &str,
    customize: impl FnOnce(&mut HarnessResult),
) -> HarnessResult {
    let provider = ProviderInfo::new(id, id, "");
    let mut raw = HarnessResult {
        id: crate::types::HarnessId::new(id),
        name: id.to_string(),
        data_path: String::new(),
        installed: true,
        sessions,
        error: None,
        coverage: None,
        quotas: None,
    };
    customize(&mut raw);
    normalize_result(raw, &provider)
}

pub fn r(sessions: Vec<SessionUsage>, id: &str) -> HarnessResult {
    r_with(sessions, id, |_| {})
}
