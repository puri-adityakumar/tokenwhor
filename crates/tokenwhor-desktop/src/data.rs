use chrono::{DateTime, Local};
use gpui::{Context, Task};
use std::sync::Arc;
use tokenwhor_app::dashboard::{HarnessRow, Week, harness_rows, known_cost};
use tokenwhor_app::{StatsOptions, StatsService, StatsSnapshot};
use tokenwhor_core::format::{fmt_number, fmt_tokens};
use tokenwhor_core::types::{CostSource, total_tokens};

#[cfg(target_os = "macos")]
pub const LOCAL_DEVICE: &str = "This Mac";
#[cfg(not(target_os = "macos"))]
pub const LOCAL_DEVICE: &str = "This device";

pub struct Record {
    pub name: String,
    pub value: String,
    pub fields: Vec<(&'static str, String)>,
    pub searchable: String,
}

impl Record {
    fn new(name: impl Into<String>, value: String, fields: Vec<(&'static str, String)>) -> Self {
        let name = name.into();
        let mut searchable = name.to_lowercase();
        for (_, value) in &fields {
            searchable.push(' ');
            searchable.push_str(&value.to_lowercase());
        }
        Self {
            name,
            value,
            fields,
            searchable,
        }
    }
}

pub struct Data {
    pub week: Week,
    pub rows: Vec<HarnessRow>,
    pub totals: [String; 3],
    pub records: [Vec<Record>; 5],
    pub warning: Option<String>,
    pub location: String,
    pub paired: bool,
    pub sync_status: &'static str,
    pub last_sync: String,
    pub pending: String,
    pub paired_devices: usize,
    pub devices: Vec<tokenwhor_app::device_usage::DeviceUsage>,
    pub sync_error: Option<String>,
}

fn number(n: i64) -> String {
    fmt_number(n as f64)
}

fn time(at: Option<i64>) -> String {
    at.and_then(DateTime::from_timestamp_millis).map_or_else(
        || "—".into(),
        |at| at.with_timezone(&Local).format("%b %d, %H:%M").to_string(),
    )
}

fn basis(source: CostSource) -> String {
    match source {
        CostSource::Reported => "Reported",
        CostSource::Estimated => "Estimated",
        CostSource::Assumed => "Assumed",
        CostSource::Unknown => "Unknown",
    }
    .into()
}

impl Data {
    fn new(
        snapshot: &StatsSnapshot,
        recent: &StatsSnapshot,
        devices: Vec<tokenwhor_app::device_usage::DeviceUsage>,
    ) -> Self {
        let agg = &snapshot.aggregate;
        let rows = harness_rows(agg, &snapshot.harnesses);
        let now = DateTime::parse_from_rfc3339(&recent.generated_at).map_or_else(
            |_| Local::now().timestamp_millis(),
            |at| at.timestamp_millis(),
        );
        let week = Week::new(&recent.aggregate, &rows, now);
        let totals = [
            fmt_tokens(agg.grand_total as f64),
            agg.session_count.to_string(),
            known_cost(agg.total_cost_usd, agg.total_cost_has_unknown),
        ];
        let providers = agg
            .by_provider
            .iter()
            .map(|p| {
                Record::new(
                    &p.provider,
                    fmt_tokens(p.total as f64),
                    vec![
                        (
                            "Harnesses",
                            p.harnesses
                                .iter()
                                .map(|id| {
                                    tokenwhor_core::aggregate::harness_label(
                                        &snapshot.harnesses,
                                        id,
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(", "),
                        ),
                        ("Tokens", number(p.total)),
                        ("Known cost", known_cost(p.cost_usd, p.cost_has_unknown)),
                        ("Models", p.models.len().to_string()),
                    ],
                )
            })
            .collect();
        let models = agg
            .by_model
            .iter()
            .map(|m| {
                Record::new(
                    &m.key,
                    fmt_tokens(m.total as f64),
                    vec![
                        (
                            "Provider",
                            m.provider.clone().unwrap_or_else(|| "Unknown".into()),
                        ),
                        ("Tokens", number(m.total)),
                        ("Known cost", known_cost(m.cost_usd, m.cost_has_unknown)),
                        ("Pricing basis", basis(m.cost_source)),
                    ],
                )
            })
            .collect();
        let projects = agg
            .by_project
            .iter()
            .map(|p| {
                let name = std::path::Path::new(&p.project)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(&p.project);
                Record::new(
                    name,
                    fmt_tokens(p.tokens as f64),
                    vec![
                        ("Directory", p.project.clone()),
                        ("Tokens", number(p.tokens)),
                        ("Sessions", number(p.sessions)),
                        ("Known cost", known_cost(p.cost_usd, false)),
                    ],
                )
            })
            .collect();
        let mut sessions = snapshot.sessions.iter().collect::<Vec<_>>();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.last_active_at.max(s.started_at)));
        let sessions = sessions
            .into_iter()
            .map(|s| {
                let tokens = total_tokens(&s.tokens);
                Record::new(
                    &s.name,
                    fmt_tokens(tokens as f64),
                    vec![
                        ("Project", s.project.clone()),
                        (
                            "Harness",
                            tokenwhor_core::aggregate::harness_label(
                                &snapshot.harnesses,
                                &s.harness,
                            ),
                        ),
                        ("Model", s.model.clone()),
                        ("Tokens", number(tokens)),
                        ("Cost", known_cost(s.cost_usd, false)),
                        ("Pricing basis", basis(s.cost_source)),
                        ("Time", time(Some(s.last_active_at.max(s.started_at)))),
                    ],
                )
            })
            .collect();
        let mut failed = 0;
        let mut health = snapshot
            .source_health
            .iter()
            .map(|src| {
                let installed = snapshot
                    .harnesses
                    .iter()
                    .any(|h| h.id == src.id && h.installed);
                let error = src.error.as_ref().or(src.history_error.as_ref());
                failed += usize::from(error.is_some());
                let status = if error.is_some() {
                    "Error"
                } else if installed {
                    "Readable"
                } else {
                    "Not found"
                };
                let mut fields = vec![
                    ("Location", src.data_path.clone()),
                    ("Last successful scan", time(src.last_successful_scan_at)),
                ];
                if let Some(error) = error {
                    fields.push(("Error", error.clone()));
                }
                Record::new(&src.name, status.into(), fields)
            })
            .collect::<Vec<_>>();
        let hosted = &snapshot.hosted;
        let mut sync_fields = vec![
            ("Device", hosted.selected_device.clone()),
            ("Last sync", time(hosted.last_sync_at)),
            (
                "Pending changes",
                hosted
                    .pending_changes
                    .map_or_else(|| "—".into(), |n| n.to_string()),
            ),
        ];
        if let Some(error) = &hosted.error {
            sync_fields.push(("Error", error.clone()));
        }
        health.push(Record::new(
            "Cloud sync",
            hosted.cloud_state.into(),
            sync_fields,
        ));
        health.push(Record::new(
            "Pricing",
            if agg.total_cost_has_unknown {
                "Partial"
            } else {
                "Complete"
            }
            .into(),
            vec![
                (
                    "Coverage",
                    format!("{:.1}%", (1.0 - agg.unpriced_share) * 100.0),
                ),
                ("Unpriced tokens", number(agg.unpriced_tokens)),
                ("Known cost", totals[2].clone()),
            ],
        ));
        let location = match hosted.selected_device.as_str() {
            "this" => LOCAL_DEVICE,
            "all" if matches!(hosted.state, tokenwhor_app::load::HostedState::Off) => LOCAL_DEVICE,
            "all" => "All devices",
            id => hosted
                .devices
                .iter()
                .find(|device| device.id == id)
                .map_or(id, |device| device.name.as_str()),
        }
        .to_owned();
        let warning = (failed > 0).then(|| {
            format!(
                "{failed} source read error{} · totals may be low",
                if failed == 1 { "" } else { "s" }
            )
        });
        Self {
            week,
            rows,
            totals,
            records: [providers, models, projects, sessions, health],
            warning,
            location,
            paired: hosted.local_device_id.is_some(),
            sync_status: match hosted.cloud_state {
                "synced" => "Server synced",
                "pending" => "Sync in progress",
                "offline" => "Offline mode",
                "offline-cache" => "Showing cached usage",
                "off" => "Local storage",
                _ => "Connection error",
            },
            last_sync: time(hosted.last_sync_at),
            pending: hosted
                .pending_changes
                .map_or_else(|| "—".into(), |n| n.to_string()),
            paired_devices: hosted
                .devices
                .iter()
                .filter(|device| !device.revoked)
                .count(),
            devices,
            sync_error: hosted.error.clone(),
        }
    }
}

pub struct UsagePeriods {
    pub all_time: Arc<Data>,
    pub last_week: Arc<Data>,
}

impl UsagePeriods {
    fn read(service: &mut StatsService) -> Result<Self, String> {
        let [all_devices, weekly_devices] = service.refresh_device_ranges([None, Some(7)])?;
        let week = service.query(Some(7))?;
        let all = service.query(None)?;
        Ok(Self {
            all_time: Arc::new(Data::new(&all, &week, all_devices)),
            last_week: Arc::new(Data::new(&week, &week, weekly_devices)),
        })
    }

    pub fn selected(&self, all_time: bool) -> &Arc<Data> {
        if all_time {
            &self.all_time
        } else {
            &self.last_week
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RefreshCooldown {
    ThirtySeconds,
    FifteenMinutes,
    OneHour,
    #[default]
    ThreeHours,
    Manual,
}

impl RefreshCooldown {
    pub const ALL: [Self; 5] = [
        Self::ThirtySeconds,
        Self::FifteenMinutes,
        Self::OneHour,
        Self::ThreeHours,
        Self::Manual,
    ];

    const FILE: &'static str = "refresh-cooldown";

    pub const fn id(self) -> &'static str {
        match self {
            Self::ThirtySeconds => "30s",
            Self::FifteenMinutes => "15m",
            Self::OneHour => "1h",
            Self::ThreeHours => "3h",
            Self::Manual => "manual",
        }
    }

    pub const fn control_id(self) -> &'static str {
        match self {
            Self::ThirtySeconds => "cooldown-30s",
            Self::FifteenMinutes => "cooldown-15m",
            Self::OneHour => "cooldown-1h",
            Self::ThreeHours => "cooldown-3h",
            Self::Manual => "cooldown-manual",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ThirtySeconds => "30s",
            Self::FifteenMinutes => "15m",
            Self::OneHour => "1h",
            Self::ThreeHours => "3h",
            Self::Manual => "Manual only",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::ThirtySeconds => {
                "Wait 30 seconds before auto-refreshing on window reopen. Manual refresh always works."
            }
            Self::FifteenMinutes => {
                "Wait 15 minutes before auto-refreshing on window reopen. Manual refresh always works."
            }
            Self::OneHour => {
                "Wait 1 hour before auto-refreshing on window reopen. Manual refresh always works."
            }
            Self::ThreeHours => {
                "Wait 3 hours before auto-refreshing on window reopen. Manual refresh always works."
            }
            Self::Manual => "Only refresh when you click Refresh or press r.",
        }
    }

    pub const fn seconds(self) -> Option<u64> {
        match self {
            Self::ThirtySeconds => Some(30),
            Self::FifteenMinutes => Some(15 * 60),
            Self::OneHour => Some(60 * 60),
            Self::ThreeHours => Some(3 * 60 * 60),
            Self::Manual => None,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "30s" => Some(Self::ThirtySeconds),
            "15m" => Some(Self::FifteenMinutes),
            "1h" => Some(Self::OneHour),
            "3h" => Some(Self::ThreeHours),
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }

    pub fn load() -> Self {
        Self::load_from(&tokenwhor_store::data_dir())
    }

    fn load_from(dir: &std::path::Path) -> Self {
        std::fs::read_to_string(dir.join(Self::FILE))
            .ok()
            .and_then(|raw| Self::parse(&raw))
            .unwrap_or_default()
    }

    pub fn save(self) -> std::io::Result<()> {
        self.save_to(&tokenwhor_store::data_dir())
    }

    fn save_to(self, dir: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join(Self::FILE), self.id())
    }

    pub fn is_stale_after(self, elapsed: Option<std::time::Duration>) -> bool {
        match elapsed {
            None => true,
            Some(elapsed) => self.seconds().is_some_and(|secs| elapsed.as_secs() >= secs),
        }
    }

    pub fn is_stale(self, updated: Option<std::time::Instant>) -> bool {
        self.is_stale_after(updated.map(|at| at.elapsed()))
    }
}

pub struct Usage {
    pub options: StatsOptions,
    service: Option<StatsService>,
    worker: Option<Task<()>>,
    updated: Option<std::time::Instant>,
    refresh_cooldown: RefreshCooldown,
    pub periods: Option<UsagePeriods>,
    pub error: Option<String>,
    pub live_only: bool,
}

impl Usage {
    pub fn new(options: StatsOptions) -> Self {
        let live_only = options.no_history;
        Self {
            options: options.clone(),
            service: Some(StatsService::new(options)),
            worker: None,
            updated: None,
            refresh_cooldown: RefreshCooldown::load(),
            periods: None,
            error: None,
            live_only,
        }
    }

    pub fn refresh_cooldown(&self) -> RefreshCooldown {
        self.refresh_cooldown
    }

    pub fn set_refresh_cooldown(
        &mut self,
        cooldown: RefreshCooldown,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        self.refresh_cooldown = cooldown;
        let result = cooldown.save();
        cx.notify();
        result
    }

    pub fn apply_profile(
        &mut self,
        prefs: &tokenwhor_app::onboarding::Preferences,
        cx: &mut Context<Self>,
    ) {
        self.restart(Some(prefs), cx);
    }

    pub fn reset_remote_device(&mut self) {
        if !matches!(self.options.device.as_str(), "all" | "this") {
            self.options.device = "all".into();
        }
    }

    pub fn restart(
        &mut self,
        prefs: Option<&tokenwhor_app::onboarding::Preferences>,
        cx: &mut Context<Self>,
    ) {
        let mut options = self.options.clone();
        options.local_sources = prefs.map(|p| p.sources.clone());
        self.worker.take();
        self.service = Some(StatsService::new(options));
        self.periods = None;
        self.refresh(cx);
    }
    pub fn refreshing(&self) -> bool {
        self.worker.is_some()
    }

    pub fn refresh_if_stale(&mut self, cx: &mut Context<Self>) {
        if self.refresh_cooldown.is_stale(self.updated) {
            self.refresh(cx);
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(mut service) = self.service.take() else {
            return;
        };
        self.error = None;
        cx.notify();
        let load = cx.background_executor().spawn(async move {
            let result = UsagePeriods::read(&mut service);
            (service, result)
        });
        self.worker = Some(cx.spawn(async move |entity, cx| {
            let (service, result) = load.await;
            let _ = entity.update(cx, |state, cx| {
                state.service = Some(service);
                match result {
                    Ok(periods) => {
                        state.periods = Some(periods);
                        state.updated = Some(std::time::Instant::now());
                    }
                    Err(error) => state.error = Some(error),
                }
                state.worker = None;
                cx.notify();
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "tokenwhor-desktop-{name}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn disconnect_resets_the_remote_selector_and_keeps_local_selection() {
        let mut usage = Usage::new(StatsOptions {
            device: "remote-device".into(),
            ..StatsOptions::default()
        });
        usage.reset_remote_device();
        assert_eq!(usage.options.device, "all");
        usage.options.device = "this".into();
        usage.reset_remote_device();
        assert_eq!(usage.options.device, "this");
    }

    #[test]
    fn default_refresh_cooldown_is_three_hours() {
        assert_eq!(RefreshCooldown::default(), RefreshCooldown::ThreeHours);
        assert_eq!(RefreshCooldown::ThreeHours.seconds(), Some(3 * 60 * 60));
    }

    #[test]
    fn refresh_cooldown_persists_and_falls_back_to_default() {
        let dir = TempDir::new("cooldown");
        assert_eq!(
            RefreshCooldown::load_from(&dir.0),
            RefreshCooldown::ThreeHours
        );

        for option in RefreshCooldown::ALL {
            option.save_to(&dir.0).unwrap();
            assert_eq!(RefreshCooldown::load_from(&dir.0), option);
        }

        std::fs::write(dir.0.join(RefreshCooldown::FILE), "bogus\n").unwrap();
        assert_eq!(
            RefreshCooldown::load_from(&dir.0),
            RefreshCooldown::ThreeHours
        );
    }

    #[test]
    fn refresh_cooldown_staleness_handles_initial_load_boundaries_and_manual() {
        for option in RefreshCooldown::ALL {
            assert!(option.is_stale_after(None));
            assert!(!option.is_stale_after(Some(Duration::from_secs(0))));
        }

        assert!(!RefreshCooldown::ThirtySeconds.is_stale_after(Some(Duration::from_secs(29))));
        assert!(RefreshCooldown::ThirtySeconds.is_stale_after(Some(Duration::from_secs(30))));

        assert!(!RefreshCooldown::ThreeHours.is_stale_after(Some(Duration::from_secs(10_799))));
        assert!(RefreshCooldown::ThreeHours.is_stale_after(Some(Duration::from_secs(10_800))));

        assert!(!RefreshCooldown::Manual.is_stale_after(Some(Duration::from_secs(86_400))));
    }
}
