//! The one way every surface gets its numbers, ported from the TS
//! `packages/harnesses/src/providers/index.ts` (`loadAll`) and
//! `apps/cli/src/lib/hosted.ts` (`loadWithHistory`).
//!
//! Local history is primary; opt-in cloud data is read from a separate cache.

use crate::onboarding::Preferences;
use std::collections::BTreeMap;
use tokenwhor_core::history_merge::dedupe_sessions;
use tokenwhor_core::normalize::attribution_coverage;
use tokenwhor_core::summary::DeviceSummary;
use tokenwhor_core::types::{HarnessId, HarnessResult};
use tokenwhor_harnesses::identity_mappings::{apply_account_mappings, read_account_mappings};
use tokenwhor_harnesses::providers::registry::providers;
use tokenwhor_harnesses::scan::{DEFAULT_SCAN_TIMEOUT, scan_harnesses};
use tokenwhor_store::{
    BackupFile, HistoryDb, StoreError, data_dir, history_db_path, successful_scan_at,
};
use tokenwhor_sync::{projection, protocol::DeviceInfo};

/// Cloud freshness and device roster shown by JSON/TUI surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostedState {
    Off,
    On,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostedInfo {
    pub state: HostedState,
    pub cloud_state: &'static str,
    pub last_sync_at: Option<i64>,
    pub pending_changes: Option<i64>,
    pub selected_device: String,
    pub local_device_id: Option<String>,
    pub devices: Vec<DeviceInfo>,
    pub remote_counts: Vec<(String, usize)>,
    pub error: Option<String>,
}

impl HostedInfo {
    /// TS `noHosted('off')`.
    pub fn off() -> HostedInfo {
        HostedInfo {
            state: HostedState::Off,
            cloud_state: "off",
            last_sync_at: None,
            pending_changes: None,
            selected_device: "all".into(),
            local_device_id: None,
            devices: Vec::new(),
            remote_counts: Vec::new(),
            error: None,
        }
    }

    pub fn includes_local(&self) -> bool {
        matches!(self.selected_device.as_str(), "all" | "this")
            || self.local_device_id.as_deref() == Some(self.selected_device.as_str())
    }
}

/// The latest local scan diagnostics, independent of the selected usage device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceHealth {
    pub id: HarnessId,
    pub name: String,
    pub data_path: String,
    pub error: Option<String>,
    pub history_error: Option<String>,
    pub last_successful_scan_at: Option<i64>,
}

#[derive(Debug)]
pub struct LoadedHistory {
    pub harnesses: Vec<HarnessResult>,
    pub hosted: HostedInfo,
    pub source_health: Vec<SourceHealth>,
}

impl LoadedHistory {
    pub fn from_local(harnesses: Vec<HarnessResult>, hosted: HostedInfo) -> Self {
        let source_health = harnesses
            .iter()
            .map(|h| SourceHealth {
                id: h.id.clone(),
                name: h.name.clone(),
                data_path: h.data_path.clone(),
                error: h.error.clone(),
                history_error: h.coverage.as_ref().and_then(|c| c.history_error.clone()),
                last_successful_scan_at: successful_scan_at(h),
            })
            .collect();
        Self {
            harnesses,
            hosted,
            source_health,
        }
    }

    /// A live-only viewer can still remember an earlier successful scan in this run.
    pub fn keep_previous_scan_times(&mut self, previous: &[SourceHealth]) {
        for source in &mut self.source_health {
            let previous_at = previous
                .iter()
                .find(|source_before| source_before.id == source.id)
                .and_then(|source_before| source_before.last_successful_scan_at);
            source.last_successful_scan_at = source.last_successful_scan_at.max(previous_at);
        }
    }
}

/// TS `offlineRequested` (hosted.ts:30): the flag, or either env escape.
pub fn offline_requested(flag: bool) -> bool {
    flag || std::env::var("TOKENWHOR_OFFLINE").as_deref() == Ok("1")
}

/// `Number(process.env.TOKENWHOR_SCAN_TIMEOUT_MS)` (providers/index.ts:41):
/// finite and `> 0` wins, anything else (absent, empty, garbage) falls back.
fn env_scan_timeout() -> Option<u64> {
    let raw = std::env::var("TOKENWHOR_SCAN_TIMEOUT_MS").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None; // Number('') === 0, rejected by the > 0 test
    }
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| n.ceil() as u64)
}

/// Scan the requested or saved sources, falling back to every provider.
pub fn load_all(
    only: Option<&[HarnessId]>,
    timeout_ms: Option<u64>,
) -> Result<Vec<HarnessResult>, String> {
    let prefs = Preferences::load()?;
    let selected = only.or_else(|| prefs.as_ref().map(|p| p.sources.as_slice()));
    load_with_paths(selected, timeout_ms, prefs.as_ref().map(|p| &p.paths))
}

pub(crate) fn load_with_paths(
    only: Option<&[HarnessId]>,
    timeout_ms: Option<u64>,
    paths: Option<&BTreeMap<String, String>>,
) -> Result<Vec<HarnessResult>, String> {
    let mut all = providers();
    for p in &mut all {
        if let Some(path) = paths.and_then(|paths| paths.get(p.info.id.as_str())) {
            p.info.data_path.clone_from(path);
        }
    }
    let selected: Vec<_> = match only {
        Some(list) => all
            .into_iter()
            .filter(|p| list.contains(&p.info.id))
            .collect(),
        None => all,
    };
    let timeout = timeout_ms
        .or_else(env_scan_timeout)
        .unwrap_or(DEFAULT_SCAN_TIMEOUT);
    let mut results = scan_harnesses(&selected, timeout)?;

    // Explicit session mappings only. All-or-nothing like the TS `map`:
    // a throw mid-way leaves every result original.
    let mappings = std::env::var_os("TOKENWHOR_ACCOUNT_MAPPINGS")
        .map(|path| read_account_mappings(std::path::Path::new(&path)));
    match mappings {
        None => {}
        Some(Ok(mappings)) => {
            let mapped: Result<Vec<HarnessResult>, String> = results
                .iter()
                .map(|r| apply_account_mappings(r, &mappings))
                .collect();
            if let Ok(merged) = mapped {
                results = merged;
            } else {
                results = results.into_iter().map(mapping_unreadable).collect();
            }
        }
        Some(Err(_)) => results = results.into_iter().map(mapping_unreadable).collect(),
    }

    // One session counted twice must never reach an aggregate (the store
    // merge applies the same rule with retention; this covers the rest).
    results = results
        .into_iter()
        .map(|mut result| {
            let before = result.sessions.len();
            let sessions = dedupe_sessions(std::mem::take(&mut result.sessions));
            if sessions.len() != before
                && let Some(coverage) = result.coverage.as_mut()
            {
                let attribution = attribution_coverage(&sessions);
                coverage.fresh_sessions = sessions.len() as i64;
                coverage.provider_tokens = attribution.provider_tokens;
                coverage.account_tokens = attribution.account_tokens;
                coverage.model_tokens = attribution.model_tokens;
            }
            result.sessions = sessions;
            result
        })
        .collect();
    Ok(results)
}

/// `error: r.error ?? 'Account mappings could not be read; identities remain
/// unchanged'` (providers/index.ts:57) — being unable to read mappings is not
/// a failed harness read, so it rides on `error`, not coverage.
fn mapping_unreadable(mut result: HarnessResult) -> HarnessResult {
    if result.error.is_none() {
        result.error =
            Some("Account mappings could not be read; identities remain unchanged".to_string());
    }
    result
}

/// Merge a scan with this machine's retained history. Viewer loads persist
/// the successful scan so history grows on ordinary use. A store failure degrades per harness with
/// `historyError` — offline is not a failed read, so no `error` is set.
pub fn merge_history(
    results: Vec<HarnessResult>,
    db: &HistoryDb,
    write: bool,
) -> Vec<HarnessResult> {
    if results.is_empty() {
        return results;
    }
    // The Vec goes in by value (one transaction, TS `mergeAll`); the clone is
    // what lets a store failure degrade to the ORIGINAL live scan the way
    // the TS throw-past-the-assignment kept `results` intact.
    match db.merge_all(results.clone(), write) {
        Ok(merged) => merged,
        Err(err) => results
            .into_iter()
            .map(|mut result| {
                if let Some(coverage) = result.coverage.as_mut() {
                    coverage.history_error = Some(err.to_string());
                }
                result
            })
            .collect(),
    }
}

/// Feed retained sources through the normal history merge without scanning their logs.
fn include_retained_sources(live: &mut Vec<HarnessResult>, db: &HistoryDb) -> Result<(), String> {
    for id in db
        .retained_session_sources()
        .map_err(|err| err.to_string())?
    {
        if !live.iter().any(|source| source.id == id) {
            live.push(HarnessResult {
                name: id.to_string(),
                id,
                installed: false,
                data_path: String::new(),
                sessions: vec![],
                error: None,
                coverage: None,
                quotas: None,
            });
        }
    }
    Ok(())
}

/// Scan enabled agents and prepare the summary and backup for all retained history.
pub fn load_for_sync(
    db: &HistoryDb,
    timeout_ms: Option<u64>,
) -> Result<(DeviceSummary, BackupFile), String> {
    let live = load_all(None, timeout_ms).map_err(|err| format!("sync failed: {err}"))?;
    db.merge_for_sync(live)
        .map_err(|err| format!("sync failed: {err}"))?
        .map_err(|err| format!("local history saved; summary or backup failed: {err}"))
}

/// Scan local logs, persist them, and merge retained history. Offline disables
/// cloud networking at the caller; local history stays available. `no_history`
/// is the explicit live-only mode.
pub fn load_with_history(
    only: Option<&[HarnessId]>,
    offline: bool,
    no_history: bool,
    scan_timeout_ms: Option<u64>,
    device_selector: &str,
) -> Result<LoadedHistory, String> {
    load_for_view(&crate::StatsOptions {
        only: only.map(<[HarnessId]>::to_vec),
        offline,
        no_history,
        scan_timeout_ms,
        device: device_selector.into(),
        ..Default::default()
    })
}

pub fn load_for_view(options: &crate::StatsOptions) -> Result<LoadedHistory, String> {
    load_observing_devices(options, |_, _, _| {})
}

pub(crate) fn load_observing_devices(
    options: &crate::StatsOptions,
    observe: impl FnOnce(
        &[HarnessResult],
        &[(String, tokenwhor_sync::protocol::UsageSnapshot)],
        &HostedInfo,
    ),
) -> Result<LoadedHistory, String> {
    let only = options.only.as_deref();
    let prefs = Preferences::load()?;
    let scan_sources = only
        .or(options.local_sources.as_deref())
        .or_else(|| prefs.as_ref().map(|p| p.sources.as_slice()));
    let paths = prefs.as_ref().map(|p| &p.paths);
    let scan_timeout_ms = options.scan_timeout_ms;
    let device_selector = options.device.as_str();
    let device_selector = if device_selector.is_empty() {
        "all"
    } else {
        device_selector
    };
    let hosted = HostedInfo {
        selected_device: device_selector.into(),
        ..HostedInfo::off()
    };
    if options.no_history {
        if device_selector != "all" && device_selector != "this" {
            return Err("--device selection requires retained history".into());
        }
        let local = load_with_paths(scan_sources, scan_timeout_ms, paths)?;
        observe(&local, &[], &hosted);
        return Ok(LoadedHistory::from_local(local, hosted));
    }
    let db = HistoryDb::open(&history_db_path())
        .map_err(|err| format!("local history unavailable: {err}"))?;
    let mut live = load_with_paths(scan_sources, scan_timeout_ms, paths)?;
    if only.is_none() {
        include_retained_sources(&mut live, &db)?;
    }
    let mut loaded = LoadedHistory::from_local(merge_history(live, &db, true), hosted);
    if let Some(selected) = scan_sources {
        loaded
            .source_health
            .retain(|source| selected.contains(&source.id));
    }
    let stored_scans = db.last_successful_scans().map_err(|e| e.to_string())?;
    for source in &mut loaded.source_health {
        source.last_successful_scan_at = source
            .last_successful_scan_at
            .max(stored_scans.get(&source.id).copied());
    }
    let local = &mut loaded.harnesses;
    let hosted = &mut loaded.hosted;
    let cloud = match db.configured_cloud(&data_dir()) {
        Ok(cloud) => cloud,
        Err(StoreError::CloudConfig(error)) => {
            hosted.cloud_state = "error";
            hosted.error = Some(error);
            None
        }
        Err(error) => return Err(error.to_string()),
    };
    if let Some(cloud) = cloud {
        let config = cloud.config();
        hosted.local_device_id = Some(config.device_id.clone());
        hosted.state = HostedState::On;
        if offline_requested(options.offline) {
            hosted.cloud_state = "offline";
        } else if let Err(error) = crate::sync::sync_cloud(&cloud) {
            hosted.cloud_state =
                if error == crate::sync::SYNC_PENDING || error == crate::sync::SYNC_BUSY {
                    "pending"
                } else {
                    "offline-cache"
                };
            hosted.error = Some(error);
        } else {
            hosted.cloud_state = "synced";
        }
        let cache = match cloud.cache() {
            Ok(cache) => cache,
            Err(err) if hosted.includes_local() => {
                if matches!(err, StoreError::CloudBindingChanged) {
                    *hosted = HostedInfo {
                        selected_device: device_selector.into(),
                        ..HostedInfo::off()
                    };
                }
                hosted.cloud_state = "error";
                hosted.error = Some(err.to_string());
                observe(local, &[], hosted);
                if let Some(selected) = only {
                    local.retain(|h| selected.contains(&h.id));
                }
                return Ok(loaded);
            }
            Err(err) => return Err(err.to_string()),
        };
        hosted.devices = cache.devices;
        let remote = cache.remote_sessions;
        hosted.last_sync_at = cache.last_sync_at;
        hosted.pending_changes = Some(cache.pending_changes);
        let mut counts = BTreeMap::<String, usize>::new();
        for (origin, _) in &remote {
            *counts.entry(origin.clone()).or_default() += 1;
        }
        hosted.remote_counts = counts.into_iter().collect();
        if !hosted.includes_local() && !hosted.devices.iter().any(|d| d.id == device_selector) {
            return Err(format!("unknown device ID: {device_selector}"));
        }
        observe(local, &remote, hosted);
        *local = projection::combine(
            std::mem::take(local),
            &remote,
            Some(&config.device_id),
            device_selector,
        )?;
    } else {
        if device_selector != "all" && device_selector != "this" {
            return Err("--device ID requires an enrolled cloud device".into());
        }
        hosted.pending_changes = Some(db.pending_change_count().map_err(|e| e.to_string())?);
        observe(local, &[], hosted);
    }
    if let Some(selected) = only {
        local.retain(|h| selected.contains(&h.id));
    }
    Ok(loaded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::testing::{r, s};

    #[test]
    fn an_agent_excluded_from_new_scans_keeps_its_retained_sessions() {
        let db = HistoryDb::open_in_memory().unwrap();
        db.merge(r(vec![s(120)], "grok"), true).unwrap();
        let mut live = vec![r(vec![s(50)], "codex")];
        include_retained_sources(&mut live, &db).unwrap();
        let merged = merge_history(live, &db, true);
        let saved = merged
            .iter()
            .find(|source| source.id.as_str() == "grok")
            .unwrap();
        assert_eq!(saved.sessions.len(), 1);
        assert_eq!(saved.sessions[0].tokens.input, 120);
        assert_eq!(saved.coverage.as_ref().unwrap().fresh_sessions, 0);
    }
}
