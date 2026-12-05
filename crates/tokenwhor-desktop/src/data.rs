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

pub struct Usage {
    pub options: StatsOptions,
    service: Option<StatsService>,
    worker: Option<Task<()>>,
    updated: Option<std::time::Instant>,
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
            periods: None,
            error: None,
            live_only,
        }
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
        if self.updated.is_none_or(|at| at.elapsed().as_secs() >= 30) {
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
                state.updated = Some(std::time::Instant::now());
                match result {
                    Ok(periods) => state.periods = Some(periods),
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
}
