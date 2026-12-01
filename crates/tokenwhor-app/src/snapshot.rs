//! Load a scan once, then project it into one or more date ranges.

use tokenwhor_core::aggregate::{aggregate, clip_sessions_to_range, sessions_since};
use tokenwhor_core::types::{HarnessId, HarnessResult, SessionUsage};
use tokenwhor_store::backup::iso_now;

use crate::load::{HostedInfo, LoadedHistory, SourceHealth, load_with_history};
use crate::stats::{FlexStats, compute_stats};

/// Usage, range-specific totals, and history status for one view.
#[derive(Debug, Clone)]
pub struct StatsSnapshot {
    pub schema_version: i32,
    /// UTC timestamp when this snapshot was built.
    pub generated_at: String,
    /// System timezone name used in the JSON report.
    pub timezone: String,
    pub days: Option<u64>,
    pub harnesses: Vec<HarnessResult>,
    pub sessions: Vec<SessionUsage>,
    pub aggregate: tokenwhor_core::aggregate::Aggregate,
    pub stats: FlexStats,
    /// Local and cloud history status at the time of the scan.
    pub hosted: HostedInfo,
    pub source_health: Vec<SourceHealth>,
}

/// Report the named zone used for local day bucketing.
fn local_timezone() -> String {
    #[cfg(unix)]
    if let Ok(tz) = std::env::var("TZ") {
        let name = tz.trim_start_matches(':');
        if name == "UTC" || name == "Etc/UTC" {
            return name.to_owned();
        }
        // Accept installed IANA names, including links. POSIX rules and
        // arbitrary filesystem paths are not IANA zone names.
        let path = std::path::Path::new(name);
        if path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
            && std::path::Path::new("/usr/share/zoneinfo")
                .join(path)
                .is_file()
        {
            return name.to_owned();
        }
    }
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        let text = target.to_string_lossy();
        if let Some(pos) = text.find("zoneinfo/") {
            let name = &text[pos + "zoneinfo/".len()..];
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_string())
}

/// Build a view from collected observations. The scan time anchors day windows and streaks.
pub fn snapshot_from_harnesses(
    harnesses: Vec<HarnessResult>,
    days: Option<u64>,
    now_ms: i64,
    hosted: HostedInfo,
) -> Result<StatsSnapshot, String> {
    if days == Some(0) {
        return Err("Days must be a positive integer".to_string());
    }
    let all = harnesses
        .iter()
        .flat_map(|h| &h.sessions)
        .cloned()
        .collect::<Vec<_>>();
    let sessions = match days {
        None => all,
        Some(days) => sessions_for_range(&all, days, now_ms),
    };
    let agg = aggregate(&sessions);
    let stats = compute_stats(&agg, &sessions, now_ms);
    Ok(StatsSnapshot {
        schema_version: 1,
        generated_at: iso_now(),
        timezone: local_timezone(),
        days,
        harnesses,
        sessions,
        aggregate: agg,
        stats,
        hosted,
        source_health: Vec::new(),
    })
}

/// Clip flattened observations to a viewer's active range.
pub fn sessions_for_range(all: &[SessionUsage], days: u64, now_ms: i64) -> Vec<SessionUsage> {
    clip_sessions_to_range(
        &sessions_since(all, days as i64, now_ms),
        days as i64,
        now_ms,
    )
}

/// Sources, history policy, timeout and device selection for a client.
#[derive(Debug, Clone, Default)]
pub struct StatsOptions {
    pub only: Option<Vec<HarnessId>>,
    pub offline: bool,
    pub no_history: bool,
    pub device: String,
    pub scan_timeout_ms: Option<u64>,
}

#[derive(Debug)]
struct Scan {
    loaded: LoadedHistory,
    scanned_at: i64,
}

impl Scan {
    fn read(options: &StatsOptions) -> Result<Self, String> {
        let loaded = load_with_history(
            options.only.as_deref(),
            options.offline,
            options.no_history,
            options.scan_timeout_ms,
            &options.device,
        )?;
        Ok(Self {
            loaded,
            scanned_at: tokenwhor_core::normalize::now_ms(),
        })
    }
}

/// Queries share one scan across date ranges until the client explicitly refreshes it.
#[derive(Debug, Default)]
pub struct StatsService {
    options: StatsOptions,
    current: Option<Scan>,
}

impl StatsService {
    pub fn new(options: StatsOptions) -> Self {
        Self {
            options,
            current: None,
        }
    }

    /// Scan on first use, then compute a snapshot for the requested date range.
    pub fn query(&mut self, days: Option<u64>) -> Result<StatsSnapshot, String> {
        if days == Some(0) {
            return Err("Days must be a positive integer".to_string());
        }
        let scan = match &mut self.current {
            Some(scan) => scan,
            slot @ None => slot.insert(Scan::read(&self.options)?),
        };
        let mut snapshot = snapshot_from_harnesses(
            scan.loaded.harnesses.clone(),
            days,
            scan.scanned_at,
            scan.loaded.hosted.clone(),
        )?;
        snapshot
            .source_health
            .clone_from(&scan.loaded.source_health);
        Ok(snapshot)
    }

    /// Replace the observations after a successful scan, retaining the last scan on error.
    pub fn refresh(&mut self) -> Result<(), String> {
        let mut scan = Scan::read(&self.options)?;
        if let Some(previous) = &self.current {
            scan.loaded
                .keep_previous_scan_times(&previous.loaded.source_health);
        }
        self.current = Some(scan);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::testing::{r, s};

    #[test]
    fn query_reuses_observations_until_the_next_refresh() {
        let mut service = StatsService::new(StatsOptions {
            only: Some(vec![]),
            no_history: true,
            ..Default::default()
        });
        service.current = Some(Scan {
            loaded: LoadedHistory::from_local(vec![r(vec![s(100)], "codex")], HostedInfo::off()),
            scanned_at: tokenwhor_core::normalize::now_ms(),
        });
        assert_eq!(service.query(None).unwrap().aggregate.grand_total, 100);
        service.refresh().unwrap();
        assert_eq!(service.query(None).unwrap().aggregate.grand_total, 0);
    }
}
