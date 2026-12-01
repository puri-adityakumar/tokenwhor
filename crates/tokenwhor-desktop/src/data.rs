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
    fn new(snapshot: StatsSnapshot) -> Self {
        let agg = &snapshot.aggregate;
        let rows = harness_rows(agg, &snapshot.harnesses);
        let now = DateTime::parse_from_rfc3339(&snapshot.generated_at).map_or_else(
            |_| Local::now().timestamp_millis(),
            |at| at.timestamp_millis(),
        );
        let week = Week::new(agg, &rows, now);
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
        }
    }
}

pub struct Usage {
    service: Option<StatsService>,
    worker: Option<Task<()>>,
    updated: Option<std::time::Instant>,
    pub data: Option<Arc<Data>>,
    pub error: Option<String>,
    pub live_only: bool,
}

impl Usage {
    pub fn new(options: StatsOptions) -> Self {
        let live_only = options.no_history;
        Self {
            service: Some(StatsService::new(options)),
            worker: None,
            updated: None,
            data: None,
            error: None,
            live_only,
        }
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
            let result = service
                .refresh()
                .and_then(|()| service.query(Some(7)))
                .map(Data::new);
            (service, result)
        });
        self.worker = Some(cx.spawn(async move |entity, cx| {
            let (service, result) = load.await;
            let _ = entity.update(cx, |state, cx| {
                state.service = Some(service);
                state.updated = Some(std::time::Instant::now());
                match result {
                    Ok(data) => state.data = Some(Arc::new(data)),
                    Err(error) => state.error = Some(error),
                }
                state.worker = None;
                cx.notify();
            });
        }));
    }
}
