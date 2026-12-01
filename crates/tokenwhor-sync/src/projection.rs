//! Device-aware projection for `this`, `all`, and one remote device.
use crate::{protocol::UsageSnapshot, snapshot};
use std::collections::BTreeMap;
use tokenwhor_core::types::{HarnessId, HarnessResult};

/// Project retained local data and separately cached remote snapshots. Local
/// rows always win over a cached copy of this installation's cloud origin.
pub fn combine(
    local: Vec<HarnessResult>,
    remote: &[(String, UsageSnapshot)],
    own_cloud_id: Option<&str>,
    selector: &str,
) -> Result<Vec<HarnessResult>, String> {
    let local_selected = selector == "this" || own_cloud_id == Some(selector);
    let selected = if selector == "all" {
        None
    } else {
        Some(selector)
    };
    // A device-specific view contains only that remote device's cache.
    let mut local = if selected.is_some() && !local_selected {
        Vec::new()
    } else {
        local
    };
    let mut indices: BTreeMap<String, usize> = local
        .iter()
        .enumerate()
        .map(|(i, h)| (h.id.to_string(), i))
        .collect();
    for (device, snap) in remote {
        if local_selected {
            break;
        }
        if own_cloud_id == Some(device.as_str()) {
            continue;
        }
        if let Some(wanted) = selected
            && wanted != device
        {
            continue;
        }
        let key = snap.harness.to_string();
        let idx = *indices.entry(key.clone()).or_insert_with(|| {
            let i = local.len();
            local.push(HarnessResult {
                id: HarnessId::new(&key),
                name: key.clone(),
                installed: false,
                data_path: String::new(),
                sessions: vec![],
                error: None,
                coverage: None,
                quotas: None,
            });
            i
        });
        local[idx].sessions.push(snapshot::to_session(device, snap));
        if let Some(c) = local[idx].coverage.as_mut() {
            c.retained_sessions = c.retained_sessions.saturating_add(1);
        }
    }
    // Cloud data is untrusted. Refuse impossible aggregate magnitudes before
    // the legacy domain's integer arithmetic can overflow or wrap.
    let mut mass = 0i64;
    let mut cost = 0.0f64;
    for session in local.iter().flat_map(|h| &h.sessions) {
        let parts = std::iter::once(&session.tokens)
            .chain(session.models.iter().map(|m| &m.tokens))
            .chain(session.daily.iter().flatten().map(|d| &d.tokens));
        for tokens in parts {
            for n in [
                tokens.input,
                tokens.output,
                tokens.cache_read,
                tokens.cache_write,
                tokens.reasoning,
            ] {
                if n < 0 {
                    return Err("invalid negative usage in cached history".into());
                }
                mass = mass
                    .checked_add(n)
                    .filter(|n| *n <= i64::MAX / 4)
                    .ok_or("combined usage exceeds supported numeric range")?;
            }
        }
        for n in std::iter::once(session.cost_usd)
            .chain(session.models.iter().map(|model| model.cost_usd))
            .chain(
                session
                    .daily
                    .iter()
                    .flatten()
                    .map(|day| day.cost_usd.flatten()),
            )
            .flatten()
        {
            cost += n;
            if n < 0.0 || !cost.is_finite() {
                return Err("invalid cost in cached history".into());
            }
        }
    }
    Ok(local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::UsageSnapshot;
    use tokenwhor_core::types::{CostSource, TokenBreakdown};
    fn snap(key: &str, tokens: i64) -> UsageSnapshot {
        UsageSnapshot {
            key: key.into(),
            harness: HarnessId::new("codex"),
            model: "m".into(),
            model_basis: None,
            started_at: 0,
            last_active_at: 0,
            tokens: TokenBreakdown {
                input: tokens,
                ..Default::default()
            },
            cost_usd: None,
            cost_source: CostSource::Unknown,
            models: vec![],
            daily: None,
            day_basis: None,
        }
    }
    #[test]
    fn additive_without_cross_device_dedupe_and_filters() {
        let remote = vec![
            ("d1".into(), snap("same", 10_000_000)),
            ("d2".into(), snap("same", 5_000_000)),
            ("self".into(), snap("own", 99)),
        ];
        let all = combine(vec![], &remote, Some("self"), "all").unwrap();
        assert_eq!(all[0].sessions.len(), 2);
        assert_eq!(
            all[0].sessions.iter().map(|s| s.tokens.input).sum::<i64>(),
            15_000_000
        );
        assert_ne!(all[0].sessions[0].id, all[0].sessions[1].id);
        let local_only = HarnessResult {
            id: HarnessId::new("local-only"),
            name: "local-only".into(),
            installed: true,
            data_path: "/local".into(),
            sessions: vec![],
            error: None,
            coverage: None,
            quotas: None,
        };
        let device = combine(vec![local_only], &remote, None, "d1").unwrap();
        assert_eq!(device.len(), 1);
        assert_eq!(device[0].sessions.len(), 1);
        assert_eq!(device[0].sessions[0].tokens.input, 10_000_000);
    }

    #[test]
    fn selecting_own_device_id_uses_local_history_not_cached_copy() {
        let local = HarnessResult {
            id: "codex".into(),
            name: "Codex".into(),
            installed: true,
            data_path: String::new(),
            sessions: vec![snapshot::to_session("self", &snap("own", 120))],
            error: None,
            coverage: None,
            quotas: None,
        };
        let remote = vec![("self".into(), snap("own", 100))];
        let selected = combine(vec![local], &remote, Some("self"), "self").unwrap();
        assert_eq!(selected[0].sessions[0].tokens.input, 120);
    }

    #[test]
    fn unsafe_cached_numeric_mass_is_rejected_before_aggregation() {
        let remote = vec![("other".into(), snap("key", i64::MAX))];
        assert!(combine(vec![], &remote, Some("self"), "all").is_err());
    }
}
