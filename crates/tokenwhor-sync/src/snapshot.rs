//! Privacy-reduced projection between local sessions and the shared wire type.
use crate::protocol::{UsageModel, UsageSnapshot};
use chrono::NaiveDate;
use sha2::{Digest, Sha256};
use tokenwhor_core::types::{ModelUsage, SessionUsage, TokenBreakdown};

/// Convert a locally retained session to a wire-safe snapshot. Names, paths,
/// account references and cumulative reported figures are intentionally omitted.
pub fn from_session(session: &SessionUsage) -> UsageSnapshot {
    let mut hash = Sha256::new();
    hash_field(&mut hash, session.harness.as_str().as_bytes());
    if let Some(account) = &session.account {
        hash_field(&mut hash, b"account");
        hash_field(&mut hash, account.id.as_bytes());
    } else {
        hash_field(&mut hash, b"no-account");
    }
    hash_field(&mut hash, session.id.as_bytes());
    let key: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let models = session
        .models
        .iter()
        .map(|m: &ModelUsage| UsageModel {
            model: sanitized_model(&m.model),
            provider: m
                .provider
                .as_deref()
                .filter(|v| safe_label(v))
                .map(str::to_owned),
            tokens: m.tokens,
            cost_usd: m.cost_usd,
            cost_source: m.cost_source,
            api_calls: m.api_calls,
        })
        .collect();
    let daily = session.daily.as_ref().map(|slices| {
        slices
            .iter()
            .filter(|d| valid_day(&d.day))
            .cloned()
            .collect()
    });
    UsageSnapshot {
        key,
        harness: session.harness.clone(),
        model: sanitized_model(&session.model),
        model_basis: session.model_basis,
        started_at: session.started_at,
        last_active_at: session.last_active_at,
        tokens: session.tokens,
        cost_usd: session.cost_usd,
        cost_source: session.cost_source,
        models,
        daily,
        day_basis: session.day_basis,
    }
}

/// Create a synthetic session ID scoped to both origin device and snapshot key.
pub fn to_session(device_id: &str, snapshot: &UsageSnapshot) -> SessionUsage {
    SessionUsage {
        id: format!("cloud:{device_id}:{}", snapshot.key),
        harness: snapshot.harness.clone(),
        account: None,
        model_basis: snapshot.model_basis,
        name: String::new(),
        project: String::new(),
        model: snapshot.model.clone(),
        started_at: snapshot.started_at,
        last_active_at: snapshot.last_active_at,
        tokens: snapshot.tokens,
        cost_usd: snapshot.cost_usd,
        cost_source: snapshot.cost_source,
        models: snapshot
            .models
            .iter()
            .map(|m| ModelUsage {
                model: m.model.clone(),
                provider: m.provider.clone(),
                account: None,
                tokens: m.tokens,
                cost_usd: m.cost_usd,
                cost_source: m.cost_source,
                api_calls: m.api_calls,
            })
            .collect(),
        daily: snapshot
            .daily
            .as_ref()
            .map(|days| days.iter().filter(|d| valid_day(&d.day)).cloned().collect()),
        day_basis: snapshot.day_basis,
        reported: None,
    }
}

fn sanitized_model(model: &str) -> String {
    if safe_label(model) {
        model.to_owned()
    } else {
        "unknown".into()
    }
}

fn valid_day(s: &str) -> bool {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn hash_field(hash: &mut Sha256, value: &[u8]) {
    hash.update((value.len() as u64).to_be_bytes());
    hash.update(value);
}

/// Keep model/provider labels useful while excluding path separators,
/// email-like strings, whitespace, and oversized values from the wire.
fn safe_label(s: &str) -> bool {
    let credential_prefix = [
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
    ];
    let lower = s.to_ascii_lowercase();
    !s.is_empty()
        && s.len() <= 128
        && !credential_prefix.iter().any(|p| lower.starts_with(p))
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}

const MAX_KEY_BYTES: usize = 128;
const MAX_SNAPSHOT_MODELS: usize = 100;
const MAX_SNAPSHOT_DAYS: usize = 500;

pub fn valid_snapshot_key(key: &str) -> bool {
    !key.trim().is_empty() && key.len() <= MAX_KEY_BYTES && !key.chars().any(char::is_control)
}

fn valid_tokens(t: TokenBreakdown) -> bool {
    [t.input, t.output, t.cache_read, t.cache_write, t.reasoning]
        .into_iter()
        .try_fold(
            0i64,
            |sum, v| if v >= 0 { sum.checked_add(v) } else { None },
        )
        .is_some_and(|sum| sum <= 1_000_000_000_000)
}
/// Check the v1 wire limits before a snapshot is stored or aggregated.
pub fn valid_snapshot(s: &UsageSnapshot) -> bool {
    let short =
        |x: &str, max: usize| !x.is_empty() && x.len() <= max && !x.chars().any(char::is_control);
    if !valid_snapshot_key(&s.key)
        || !tokenwhor_core::types::HARNESS_IDS.contains(&s.harness.as_str())
        || s.harness.as_str().chars().any(char::is_control)
        || !short(&s.model, 256)
        || s.started_at < 0
        || s.last_active_at < s.started_at
        || !valid_tokens(s.tokens)
        || s.cost_usd
            .is_some_and(|v| !v.is_finite() || !(0.0..=1.0e9).contains(&v))
        || s.models.len() > MAX_SNAPSHOT_MODELS
        || s.daily
            .as_ref()
            .is_some_and(|v| v.len() > MAX_SNAPSHOT_DAYS)
    {
        return false;
    }
    if serde_json::to_vec(s).map_or(true, |bytes| bytes.len() > 256 * 1024) {
        return false;
    }
    for m in &s.models {
        if !short(&m.model, 256)
            || m.provider.as_ref().is_some_and(|v| !short(v, 128))
            || !valid_tokens(m.tokens)
            || m.cost_usd
                .is_some_and(|v| !v.is_finite() || !(0.0..=1.0e9).contains(&v))
            || m.api_calls.is_some_and(|v| v < 0)
        {
            return false;
        }
    }
    if let Some(days) = &s.daily {
        for d in days {
            if !short(&d.day, 10)
                || chrono::NaiveDate::parse_from_str(&d.day, "%Y-%m-%d").is_err()
                || !valid_tokens(d.tokens)
                || d.cost_usd
                    .flatten()
                    .is_some_and(|v| !v.is_finite() || !(0.0..=1.0e9).contains(&v))
            {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::types::{AccountRef, AccountSource};
    use tokenwhor_core::types::{CostSource, HarnessId};
    #[test]
    fn token_limits_reject_overflow_and_extreme_snapshots() {
        assert!(!valid_tokens(TokenBreakdown {
            input: 5_000_000_000_000_000_000,
            output: 5_000_000_000_000_000_000,
            ..Default::default()
        }));
        assert!(!valid_tokens(TokenBreakdown {
            input: -1,
            ..Default::default()
        }));
        assert!(valid_tokens(TokenBreakdown {
            input: 10_000_000,
            ..Default::default()
        }));
    }
    #[test]
    fn credential_shaped_model_and_provider_labels_are_private() {
        assert_eq!(sanitized_model("sk-example-only"), "unknown");
        assert!(!safe_label("GHP_example_only"));
        assert!(safe_label("gpt-5-mini"));
    }

    #[test]
    fn strips_private_fields_and_qualifies_ids() {
        let s = SessionUsage {
            id: "raw-session".into(),
            harness: HarnessId::new("codex"),
            account: Some(AccountRef {
                id: "private-account".into(),
                source: AccountSource::Recorded,
            }),
            model_basis: None,
            name: "secret title".into(),
            project: "/private/path".into(),
            model: "/Users/private/project".into(),
            started_at: 1,
            last_active_at: 2,
            tokens: TokenBreakdown::default(),
            cost_usd: None,
            cost_source: CostSource::Unknown,
            models: vec![ModelUsage {
                model: "/Users/private/project".into(),
                provider: Some("user@example.com".into()),
                account: None,
                tokens: TokenBreakdown::default(),
                cost_usd: None,
                cost_source: CostSource::Unknown,
                api_calls: None,
            }],
            daily: None,
            day_basis: None,
            reported: None,
        };
        let snap = from_session(&s);
        let encoded = serde_json::to_string(&snap).unwrap();
        for secret in [
            "raw-session",
            "private-account",
            "secret title",
            "/private/path",
            "/Users/private/project",
            "user@example.com",
        ] {
            assert!(!encoded.contains(secret));
        }
        assert_eq!(snap.model, "unknown");
        assert_eq!(snap.models[0].model, "unknown");
        assert_eq!(snap.models[0].provider, None);
        assert_ne!(to_session("d1", &snap).id, to_session("d2", &snap).id);
        assert!(to_session("d1", &snap).name.is_empty());
    }

    #[test]
    fn redacted_model_keeps_its_share_of_usage() {
        let mut snapshot = UsageSnapshot {
            key: "fixture".into(),
            harness: HarnessId::new("codex"),
            model: "gpt-5".into(),
            model_basis: None,
            started_at: 0,
            last_active_at: 0,
            tokens: TokenBreakdown {
                input: 100,
                ..Default::default()
            },
            cost_usd: Some(1.0),
            cost_source: CostSource::Unknown,
            models: vec![],
            daily: None,
            day_basis: None,
        };
        snapshot.models = [("gpt-5", 40, Some(1.0)), ("vendor/private-model", 60, None)]
            .into_iter()
            .map(|(model, input, cost_usd)| UsageModel {
                model: model.into(),
                provider: None,
                tokens: TokenBreakdown {
                    input,
                    ..Default::default()
                },
                cost_usd,
                cost_source: if cost_usd.is_some() {
                    CostSource::Estimated
                } else {
                    CostSource::Unknown
                },
                api_calls: None,
            })
            .collect();
        let uploaded = from_session(&to_session("local", &snapshot));
        let remote = to_session("remote", &uploaded);
        assert_eq!(remote.models[0].tokens.input, 40);
        assert_eq!(remote.models[1].model, "unknown");
        assert_eq!(remote.models[1].tokens.input, 60);
        assert_eq!(remote.models[1].cost_usd, None);
    }
}
