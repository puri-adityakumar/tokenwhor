//! Settings totals are grouped by installation before the dashboard selects a device.
use crate::{load::HostedInfo, sessions_for_range};
use std::collections::{BTreeMap, BTreeSet};
use tokenwhor_core::types::{HarnessId, HarnessResult, SessionUsage, total_tokens};
use tokenwhor_sync::{protocol::UsageSnapshot, snapshot::to_session};

#[derive(Debug, Default)]
pub struct DeviceUsage {
    pub id: String,
    pub name: String,
    pub local: bool,
    pub revoked: bool,
    pub tokens: i64,
    pub sessions: usize,
    pub agents: BTreeSet<HarnessId>,
}

impl DeviceUsage {
    fn count(&mut self, sessions: &[SessionUsage], days: Option<u64>, now: i64) {
        let clipped;
        let sessions = if let Some(days) = days {
            clipped = sessions_for_range(sessions, days, now);
            clipped.as_slice()
        } else {
            sessions
        };
        for session in sessions {
            self.sessions += 1;
            self.tokens = self.tokens.saturating_add(total_tokens(&session.tokens));
            self.agents.insert(session.harness.clone());
        }
    }
}

pub(crate) fn summarize(
    local: &[HarnessResult],
    remote: &[(String, UsageSnapshot)],
    hosted: &HostedInfo,
    only: Option<&[HarnessId]>,
    days: Option<u64>,
    now: i64,
) -> Vec<DeviceUsage> {
    let own = hosted.local_device_id.as_deref().unwrap_or("");
    let mut devices = BTreeMap::new();
    for device in &hosted.devices {
        devices.insert(
            device.id.clone(),
            DeviceUsage {
                name: device.name.clone(),
                revoked: device.revoked,
                ..Default::default()
            },
        );
    }
    let here = devices.entry(own.to_owned()).or_default();
    here.local = true;
    for harness in local
        .iter()
        .filter(|harness| only.is_none_or(|ids| ids.contains(&harness.id)))
    {
        here.count(&harness.sessions, days, now);
    }
    let mut by_origin = BTreeMap::<&str, Vec<SessionUsage>>::new();
    for (origin, snapshot) in remote {
        if origin != own && only.is_none_or(|ids| ids.contains(&snapshot.harness)) {
            by_origin
                .entry(origin)
                .or_default()
                .push(to_session(origin, snapshot));
        }
    }
    for (origin, sessions) in by_origin {
        devices
            .entry(origin.to_owned())
            .or_default()
            .count(&sessions, days, now);
    }
    let mut rows: Vec<_> = devices
        .into_iter()
        .map(|(id, mut row)| {
            if row.name.is_empty() {
                row.name.clone_from(&id);
            }
            row.id = id;
            row
        })
        .filter(|row| !row.revoked || row.sessions > 0)
        .collect();
    rows.sort_by(|a, b| {
        b.local
            .cmp(&a.local)
            .then_with(|| b.tokens.cmp(&a.tokens))
            .then_with(|| a.name.cmp(&b.name))
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::testing::{r, s};
    use tokenwhor_sync::{protocol::DeviceInfo, snapshot::from_session};

    #[test]
    fn totals_include_other_devices_even_in_local_scope_without_counting_the_local_cache_twice() {
        let now = 1_800_000_000_000;
        let mut recent = s(120);
        recent.last_active_at = now;
        let local = r(vec![recent.clone()], "codex");
        let mut other = recent.clone();
        other.tokens.input = 70;
        let remote = vec![
            ("a".into(), from_session(&recent)),
            ("b".into(), from_session(&other)),
            ("b".into(), from_session(&s(500))),
        ];
        let hosted = HostedInfo {
            selected_device: "this".into(),
            local_device_id: Some("a".into()),
            devices: ["a", "b", "c"]
                .map(|id| DeviceInfo {
                    id: id.into(),
                    name: id.into(),
                    last_sync_at: None,
                    revoked: false,
                })
                .to_vec(),
            ..HostedInfo::off()
        };
        let all = summarize(
            std::slice::from_ref(&local),
            &remote,
            &hosted,
            None,
            None,
            now,
        );
        assert_eq!((all[1].tokens, all[1].sessions), (570, 2));
        let rows = summarize(&[local], &remote, &hosted, None, Some(7), now);
        assert_eq!(
            rows.iter()
                .map(|d| (d.id.as_str(), d.sessions, d.tokens))
                .collect::<Vec<_>>(),
            [("a", 1, 120), ("b", 1, 70), ("c", 0, 0)]
        );
    }
}
