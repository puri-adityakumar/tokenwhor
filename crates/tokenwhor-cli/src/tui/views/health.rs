//! The health view — the ratatui port of `HealthView.tsx`: every probed
//! harness, its detection status, and where the data comes from. This is the
//! honest "what did you actually find" screen, including the two ways a
//! harness can be installed yet still under-report:
//! - threads it has pruned: the parsed-vs-reported gap (a floor, never a parse
//!   failure), and
//! - sessions it cannot date per request: the day-attribution accuracy
//!   (`dayAccuracy` in `--json`).

use ratatui::text::{Line, Span};

use tokenwhor_app::load::{HostedInfo, SourceHealth};
use tokenwhor_core::aggregate::Aggregate;
use tokenwhor_core::format::{fit, fmt_cost, fmt_tokens, pad_end_to, pad_start_to, slice_to_width};
use tokenwhor_core::types::{HarnessResult, total_tokens};

use super::charts::{fmt_short, short_path};
use super::{display_w, failed_line, section_title};
use crate::tui::identity::{harness_abbr, harness_glyph, harness_role, harness_steps};
use crate::tui::theme::{Role, Theme};

fn utc_timestamp(at: Option<i64>) -> String {
    at.and_then(chrono::DateTime::from_timestamp_millis)
        .map_or_else(
            || "unknown".into(),
            |time| time.format("%Y-%m-%d %H:%M:%S").to_string(),
        )
}

/// Keep full path and error text available when the terminal is narrow.
fn append_detail(
    out: &mut Vec<Line<'static>>,
    text: &str,
    width: usize,
    theme: &Theme,
    role: Role,
) {
    let text = text.replace(char::is_control, " ");
    let mut remaining = text.as_str();
    let width = width.max(2);
    while !remaining.is_empty() {
        let chunk = slice_to_width(remaining, width);
        remaining = &remaining[chunk.len()..];
        out.push(Line::styled(chunk, theme.style(role)));
    }
}

pub fn health_status_lines(
    theme: &Theme,
    hosted: &HostedInfo,
    sources: &[SourceHealth],
    scan_error: Option<&str>,
    scanning: bool,
    width: usize,
) -> Vec<Line<'static>> {
    let selected = hosted
        .devices
        .iter()
        .find(|device| device.id == hosted.selected_device);
    let device_label = match hosted.selected_device.as_str() {
        "" | "all" => "All devices".into(),
        "this" => "This device".into(),
        id => selected.map_or_else(
            || id.to_string(),
            |device| format!("{} ({id})", device.name),
        ),
    };
    let state = match hosted.cloud_state {
        "off" => "Cloud off",
        "synced" => "Cloud online",
        "offline" => "Cloud offline",
        "offline-cache" => "Cloud sync incomplete",
        "error" => "Cloud config error",
        _ => "Cloud enabled",
    };
    let mut out = vec![section_title(
        "sync",
        Some(if scanning {
            "Refreshing…"
        } else {
            "[r] Retry · [j/k] Scroll"
        }),
        width,
        Role::Accent,
        theme,
    )];
    append_detail(
        &mut out,
        &format!("Selected device: {device_label}"),
        width,
        theme,
        Role::Fg,
    );
    if let Some(pending) = hosted.pending_changes {
        out.push(Line::styled(
            format!("{state} · {pending} pending locally"),
            theme.style(Role::Fg),
        ));
    } else {
        out.push(Line::styled(state, theme.style(Role::Fg)));
    }
    let last_sync = match hosted.last_sync_at {
        Some(at) => format!("{} UTC", utc_timestamp(Some(at))),
        None if hosted.pending_changes.is_none() || hosted.cloud_state == "error" => {
            "unavailable".into()
        }
        None => "never".into(),
    };
    out.push(Line::styled(
        format!("Last sync (this device): {last_sync}"),
        theme.style(Role::Dim),
    ));
    if let Some(device) = selected
        && hosted.local_device_id.as_deref() != Some(device.id.as_str())
        && let Some(at) = device.last_sync_at
    {
        out.push(Line::styled(
            format!(
                "Selected device last upload: {} UTC",
                utc_timestamp(Some(at))
            ),
            theme.style(Role::Dim),
        ));
    }
    if let Some(error) = &hosted.error {
        append_detail(&mut out, error, width, theme, Role::Warn);
    }
    if let Some(error) = scan_error {
        append_detail(
            &mut out,
            &format!("Refresh failed: {error}"),
            width,
            theme,
            Role::Danger,
        );
    }
    for source in sources {
        if source.error.is_none() && source.history_error.is_none() {
            continue;
        }
        if let Some(error) = &source.error {
            append_detail(
                &mut out,
                &format!("{} · {error}", source.name),
                width,
                theme,
                Role::Danger,
            );
        }
        if let Some(error) = &source.history_error {
            append_detail(
                &mut out,
                &format!("{} history · {error}", source.name),
                width,
                theme,
                Role::Warn,
            );
        }
        if !source.data_path.is_empty() {
            append_detail(
                &mut out,
                &format!("  Path: {}", short_path(&source.data_path)),
                width,
                theme,
                Role::Dim,
            );
        }
        let at = source
            .last_successful_scan_at
            .map(|at| format!("{} UTC", utc_timestamp(Some(at))))
            .unwrap_or_else(|| "unknown".into());
        out.push(Line::styled(
            format!("  Last good scan: {at}"),
            theme.style(Role::Dim),
        ));
    }
    out
}

/// build the health view for `width` display columns. `harnesses` is the
/// SHOWN harness list (active-only filtered by the caller, like the TS
/// `shown`), `agg` the range aggregate.
pub fn health_lines(
    theme: &Theme,
    harnesses: &[HarnessResult],
    sources: &[SourceHealth],
    agg: &Aggregate,
    failed: usize,
    width: usize,
) -> Vec<Line<'static>> {
    let mut out: Vec<Line> = Vec::new();

    let installed = harnesses.iter().filter(|h| h.installed);
    // A harness can be absent from this machine and still carry usage, because
    // retained history kept what an earlier scan saw. Listing it as "not
    // installed" beside 135M tokens contradicted the row above it.
    let history_only: Vec<&HarnessResult> = harnesses
        .iter()
        .filter(|h| !h.installed && !h.sessions.is_empty())
        .collect();
    let missing: Vec<&HarnessResult> = harnesses
        .iter()
        .filter(|h| !h.installed && h.sessions.is_empty())
        .collect();
    let installed_n = installed.count();
    let mut right = format!("{installed_n} found");
    if !history_only.is_empty() {
        right.push_str(&format!(" \u{b7} {} history only", history_only.len()));
    }
    right.push_str(&format!(" \u{b7} {} not installed", missing.len()));
    out.push(section_title(
        "detection",
        Some(&right),
        width,
        Role::Accent,
        theme,
    ));
    if failed > 0 {
        out.push(failed_line(failed, theme));
    }

    // The timestamp fits at the minimum width. Extra room goes to the name,
    // numeric columns, abbreviation and data path.
    let show_path = width >= 90;
    let show_abbr = width >= 80;
    let (name_w, token_w, sessions_w, cost_w) = if width >= 72 {
        (16, 9, 6, 9)
    } else {
        (10, 7, 4, 7)
    };

    // ramp over the order the rows are listed in, biggest first
    let mut by_volume: Vec<&HarnessResult> = harnesses.iter().collect();
    by_volume.sort_by_key(|h| {
        std::cmp::Reverse(agg.by_harness.get(&h.id).map(|b| b.total).unwrap_or(0))
    });
    let steps = harness_steps(
        &by_volume.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
        &by_volume
            .iter()
            .map(|h| agg.by_harness.get(&h.id).map(|b| b.total).unwrap_or(0))
            .collect::<Vec<_>>(),
    );

    // header, built from the SAME column widths the rows use (the TS header
    // was hand-spaced strings and drifted 2 columns off the status cell)
    let mut head: Vec<Span> = vec![
        Span::styled(" ".repeat(2), theme.style(Role::Dim)),
        Span::styled(pad_end_to("harness", name_w), theme.style(Role::Dim)),
    ];
    if show_abbr {
        head.push(Span::styled(" ".repeat(5), theme.style(Role::Dim)));
    }
    head.push(Span::styled(
        pad_end_to("status", 10),
        theme.style(Role::Dim),
    ));
    head.push(Span::styled(
        pad_end_to("Local success (UTC)", 20),
        theme.style(Role::Dim),
    ));
    head.push(Span::styled(
        pad_start_to("tokens", token_w),
        theme.style(Role::Dim),
    ));
    head.push(Span::styled(
        pad_start_to("sess", sessions_w),
        theme.style(Role::Dim),
    ));
    head.push(Span::styled(
        pad_start_to("cost", cost_w),
        theme.style(Role::Dim),
    ));
    out.push(Line::from(head));

    for h in harnesses {
        let b = agg.by_harness.get(&h.id);
        let color = if h.installed || !h.sessions.is_empty() {
            harness_role(steps.get(h.id.as_str()).copied())
        } else {
            Role::Dim
        };
        let st = status_of(h);
        let mut spans: Vec<Span> = vec![
            Span::styled(pad_end_to(&harness_glyph(&h.id), 2), theme.style(color)),
            Span::styled(
                pad_end_to(&fit(&h.name, name_w - 1), name_w),
                theme.style(color),
            ),
        ];
        if show_abbr {
            spans.push(Span::styled(
                pad_end_to(&harness_abbr(&h.id), 5),
                theme.style(Role::Dim),
            ));
        }
        spans.push(Span::styled(pad_end_to(st.0, 10), theme.style(st.1)));
        let source = sources.iter().find(|source| source.id == h.id);
        let last_scan = source.map_or_else(
            || "–".into(),
            |source| utc_timestamp(source.last_successful_scan_at),
        );
        spans.push(Span::styled(
            pad_end_to(&last_scan, 20),
            theme.style(Role::Dim),
        ));
        spans.push(Span::styled(
            pad_start_to(
                &b.map(|b| fmt_short(b.total))
                    .unwrap_or_else(|| "\u{2013}".to_string()),
                token_w,
            ),
            theme.style(Role::Fg),
        ));
        spans.push(Span::styled(
            pad_start_to(
                &b.map(|b| b.sessions.to_string())
                    .unwrap_or_else(|| "0".into()),
                sessions_w,
            ),
            theme.style(Role::Fg),
        ));
        spans.push(Span::styled(
            pad_start_to(&fmt_cost(b.and_then(|b| b.cost_usd)), cost_w),
            theme.style(Role::Fg),
        ));
        if show_path {
            let room = width.saturating_sub(line_width(&spans));
            spans.push(Span::styled(
                fit(&format!(" {}", short_path(&h.data_path)), room),
                theme.style(Role::Dim),
            ));
        }
        out.push(Line::from(spans));
    }
    for source in sources.iter().filter(|source| {
        !harnesses.iter().any(|harness| source.id == harness.id)
            && (source.last_successful_scan_at.is_some() || source.error.is_some())
    }) {
        let time = utc_timestamp(source.last_successful_scan_at);
        out.push(Line::styled(
            format!("{}  {time}", pad_end_to(&source.name, name_w + 12)),
            theme.style(Role::Dim),
        ));
    }

    // ---- parsed vs reported ----------------------------------------------------
    let reported: Vec<(&HarnessResult, i64, i64, f64)> = harnesses
        .iter()
        .filter_map(|h| {
            let r = h
                .sessions
                .iter()
                .find(|s| s.reported.is_some())?
                .reported
                .as_ref()?;
            let parsed: i64 = h.sessions.iter().map(|s| total_tokens(&s.tokens)).sum();
            let coverage = if r.total_tokens > 0 {
                parsed as f64 / r.total_tokens as f64
            } else {
                1.0
            };
            Some((h, parsed, r.total_tokens, coverage))
        })
        .collect();
    if !reported.is_empty() {
        out.push(Line::from(""));
        out.push(section_title(
            "parsed vs reported",
            None,
            width,
            Role::Warn,
            theme,
        ));
        for (h, parsed, total, coverage) in &reported {
            let gap = *coverage < 0.9;
            let pct = if *coverage > 0.0 && *coverage < 0.001 {
                "<0.1%".to_string()
            } else {
                format!(
                    "{:.*}%",
                    if *coverage < 0.01 { 2 } else { 1 },
                    coverage * 100.0
                )
            };
            let coverage_color = if gap { Role::Warn } else { Role::Fg };
            out.push(Line::from(vec![
                Span::styled(
                    fit(&harness_glyph(&h.id), 3),
                    theme.style(harness_role(steps.get(h.id.as_str()).copied())),
                ),
                Span::styled(pad_end_to(&h.name, 13), theme.style(Role::Fg)),
                Span::styled(
                    fit(
                        &format!(
                            "parsed {} of {} reported{}",
                            fmt_tokens(*parsed as f64),
                            fmt_tokens(*total as f64),
                            if gap {
                                format!("  ({pct})")
                            } else {
                                "  (complete)".to_string()
                            }
                        ),
                        width.saturating_sub(16),
                    ),
                    theme.style(coverage_color),
                ),
            ]));
            if let Some(r) = h
                .sessions
                .iter()
                .find(|s| s.reported.is_some())
                .and_then(|s| s.reported.as_ref())
            {
                let mut detail = r.detail.clone().unwrap_or_default();
                if let Some(Some(c)) = &r.cost_usd {
                    detail.push_str(&format!(" \u{b7} app-reported cost {}", fmt_cost(Some(*c))));
                }
                if let Some(as_of) = r.as_of
                    && let Some(ts) = chrono::DateTime::from_timestamp_millis(as_of)
                {
                    detail.push_str(&format!(" \u{b7} snapshot {}", ts.format("%Y-%m-%d")));
                }
                out.push(Line::from(Span::styled(
                    fit(&format!("   {detail}"), width),
                    theme.style(Role::Dim),
                )));
            }
        }
        out.push(Line::from(Span::styled(
            fit(
                "   pruned history is not recoverable from local files; the gap is real, not a parse failure",
                width,
            ),
            theme.style(Role::Dim),
        )));
    }

    // ---- daily attribution (dayAccuracy) ----------------------------------------
    // how much of the daily chart rests on per-request timestamps
    let exact = agg.day_exactness.exact_tokens;
    let inexact = agg.day_exactness.inexact_tokens;
    let day_total = exact + inexact;
    let day_pct = if day_total > 0 {
        exact as f64 / day_total as f64
    } else {
        1.0
    };
    if day_pct < 1.0 {
        let inexact_harnesses: Vec<&HarnessResult> = harnesses
            .iter()
            .filter(|h| {
                h.sessions.iter().any(|s| {
                    total_tokens(&s.tokens) > 0 && s.daily.as_ref().is_none_or(|d| d.is_empty())
                })
            })
            .collect();
        out.push(Line::from(""));
        out.push(section_title(
            "daily attribution",
            Some(&format!("{:.1}% per-request", day_pct * 100.0)),
            width,
            Role::Warn,
            theme,
        ));
        out.push(Line::from(Span::styled(
            fit(
                &format!(
                    "{} of {} tokens come from harnesses that only record one timestamp per session",
                    fmt_tokens(inexact as f64),
                    fmt_tokens(day_total as f64)
                ),
                width,
            ),
            theme.style(Role::Dim),
        )));
        out.push(Line::from(Span::styled(
            fit(
                &format!(
                    "{} \u{2014} their sessions collapse onto the last active day, so ranges overstate those days",
                    if inexact_harnesses.is_empty() {
                        "none".to_string()
                    } else {
                        inexact_harnesses.iter().map(|h| h.name.clone()).collect::<Vec<_>>().join(", ")
                    }
                ),
                width,
            ),
            theme.style(Role::Dim),
        )));
    }

    // ---- the absent and the broken, spelled out ----------------------------------
    if !history_only.is_empty() {
        out.push(Line::from(Span::styled(
            fit(
                &format!(
                    "\u{25c7} history only ({}): {} \u{b7} not on this machine, kept by retained history",
                    history_only.len(),
                    history_only.iter().map(|h| h.name.clone()).collect::<Vec<_>>().join(", ")
                ),
                width,
            ),
            theme.style(Role::Dim),
        )));
    }
    if !missing.is_empty() {
        out.push(Line::from(Span::styled(
            fit(
                &format!(
                    "\u{25cb} not installed ({}): {}",
                    missing.len(),
                    missing
                        .iter()
                        .map(|h| h.name.clone())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                width,
            ),
            theme.style(Role::Dim),
        )));
    }
    out.push(Line::from(Span::styled(
        "legend: \u{2713} active  \u{00b7} empty  \u{25c7} history  \u{25cb} absent  \u{2717} error",
        theme.style(Role::Dim),
    )));
    let note = "costs are API-equivalent estimates from public list prices — not what you paid";
    let mut line = String::new();
    for word in note.split_whitespace() {
        if !line.is_empty() && display_w(&line) + 1 + display_w(word) > width {
            out.push(Line::styled(
                std::mem::take(&mut line),
                theme.style(Role::Dim),
            ));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    out.push(Line::styled(line, theme.style(Role::Dim)));
    out
}

/// the detection status of one harness (HealthView.tsx `status`): a reader
/// that FAILED has no aggregate at all, so its row must say error first
fn status_of(h: &HarnessResult) -> (&'static str, Role) {
    if h.error.is_some() {
        ("\u{2717} error", Role::Danger)
    } else if !h.installed {
        if !h.sessions.is_empty() {
            ("\u{25c7} history", Role::Muted)
        } else {
            ("\u{25cb} absent", Role::Dim)
        }
    } else if !h.sessions.is_empty() {
        ("\u{2713} active", Role::Fg)
    } else {
        ("\u{00b7} empty", Role::Dim)
    }
}

fn line_width(spans: &[Span]) -> usize {
    spans.iter().map(|s| display_w(s.content.as_ref())).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::theme::Theme;
    use tokenwhor_core::aggregate::aggregate;
    use tokenwhor_core::testing::{r, r_with, s};
    use tokenwhor_core::types::{HarnessId, ReportedUsage};

    fn theme() -> Theme {
        Theme::new("champagne-dark", 3)
    }

    fn text(l: &Line) -> String {
        l.spans.iter().map(|x| x.content.clone()).collect()
    }

    fn agg_of(harnesses: &[HarnessResult]) -> Aggregate {
        let all: Vec<tokenwhor_core::types::SessionUsage> = harnesses
            .iter()
            .flat_map(|h| h.sessions.iter().cloned())
            .collect();
        aggregate(&all)
    }

    #[test]
    fn detection_rows_carry_every_status() {
        let theme = theme();
        let active = r(vec![s(500_000)], "codex");
        let empty = r(vec![], "claude");
        let absent = r_with(vec![], "goose", |raw| raw.installed = false);
        let broken = r_with(vec![], "hermes", |raw| {
            raw.error = Some("permission denied".into());
        });
        let harnesses = vec![active, empty, absent, broken];
        let agg = agg_of(&harnesses);
        let lines = health_lines(&theme, &harnesses, &[], &agg, 1, 100);
        let all = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(all.contains("\u{2713} active"), "{all}");
        assert!(all.contains("\u{00b7} empty"), "{all}");
        assert!(all.contains("\u{25cb} absent"), "{all}");
        assert!(all.contains("\u{2717} error"), "{all}");
        assert!(all.contains("totals are LOW"), "{all}");
        // found = installed (the broken hermes reader is installed too)
        assert!(all.contains("3 found"), "{all}");
        assert!(all.contains("1 not installed"), "{all}");
    }

    #[test]
    fn a_harness_with_history_but_no_install_is_history_not_absent() {
        let theme = theme();
        let mut carried = r(vec![s(500_000)], "goose");
        carried.installed = false;
        let harnesses = vec![carried, r(vec![], "claude")];
        let agg = agg_of(&harnesses);
        let lines = health_lines(&theme, &harnesses, &[], &agg, 0, 100);
        let all = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(all.contains("\u{25c7} history"), "{all}");
        assert!(all.contains("history only (1)"), "{all}");
        assert!(all.contains("kept by retained history"), "{all}");
    }

    #[test]
    fn parsed_vs_reported_shows_the_gap_and_the_floor_note() {
        let theme = theme();
        let mut session = s(400_000);
        session.reported = Some(ReportedUsage {
            total_tokens: 1_000_000,
            cost_usd: Some(Some(2.5)),
            detail: Some("cumulative from the app's own counter".into()),
            as_of: Some(1_760_000_000_000),
        });
        let harnesses = vec![r(vec![session], "codex")];
        let agg = agg_of(&harnesses);
        let lines = health_lines(&theme, &harnesses, &[], &agg, 0, 120);
        let all = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(all.contains("parsed vs reported"), "{all}");
        assert!(all.contains("parsed 400K of 1.00M reported"), "{all}");
        assert!(all.contains("40.0%"), "{all}");
        assert!(all.contains("app-reported cost $2.50"), "{all}");
        assert!(all.contains("snapshot"), "{all}");
        assert!(all.contains("pruned history is not recoverable"), "{all}");
    }

    #[test]
    fn a_complete_reported_coverage_reads_complete() {
        let theme = theme();
        let mut session = s(1_000_000);
        session.reported = Some(ReportedUsage {
            total_tokens: 1_000_000,
            cost_usd: None,
            detail: None,
            as_of: None,
        });
        let harnesses = vec![r(vec![session], "codex")];
        let agg = agg_of(&harnesses);
        let lines = health_lines(&theme, &harnesses, &[], &agg, 0, 120);
        let all = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(all.contains("(complete)"), "{all}");
    }

    #[test]
    fn daily_attribution_shows_the_inexact_share() {
        let theme = theme();
        // sessions with NO per-request slices: all day attribution is inexact
        let harnesses = vec![r(vec![s(500_000)], "codex")];
        let agg = agg_of(&harnesses);
        assert_eq!(agg.day_exactness.inexact_tokens, 500_000);
        let lines = health_lines(&theme, &harnesses, &[], &agg, 0, 120);
        let all = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(all.contains("daily attribution"), "{all}");
        assert!(all.contains("0.0% per-request"), "{all}");
        assert!(all.contains("500K of 500K tokens"), "{all}");
        assert!(all.contains("collapse onto the last active day"), "{all}");
        // per-request slices make the section disappear
        let mut dated = s(500_000);
        dated.daily = Some(vec![tokenwhor_core::types::DaySlice {
            day: "2026-10-25".into(),
            tokens: tokenwhor_core::testing::t(500_000),
            cost_usd: None,
            exact: None,
        }]);
        let exact_agg = aggregate(&[dated]);
        let lines = health_lines(&theme, &harnesses, &[], &exact_agg, 0, 120);
        assert!(!lines.iter().any(|l| text(l).contains("daily attribution")));
    }

    #[test]
    fn columns_degrade_and_every_line_fits() {
        let theme = theme();
        let mut session = s(400_000);
        session.reported = Some(ReportedUsage {
            total_tokens: 1_000_000,
            cost_usd: Some(Some(2.5)),
            detail: Some("detail line".into()),
            as_of: None,
        });
        let harnesses = vec![
            r(vec![session], "codex"),
            r(vec![], "claude"),
            r_with(vec![], "hermes", |raw| {
                raw.error = Some("permission denied reading ~/.hermes and a very long error message that must be fitted".into());
            }),
        ];
        let agg = agg_of(&harnesses);
        for width in [60usize, 64, 74, 100, 132] {
            let lines = health_lines(&theme, &harnesses, &[], &agg, 1, width);
            for (i, line) in lines.iter().enumerate() {
                let w: usize = line
                    .spans
                    .iter()
                    .map(|s| display_w(s.content.as_ref()))
                    .sum();
                assert!(w <= width, "width {width} line {i}: {w} cols: {line:?}");
            }
        }
        // the abbr column appears at 64
        let wide = health_lines(&theme, &harnesses, &[], &agg, 0, 100);
        assert!(text(&wide[1]).contains("status"));
        let narrow = health_lines(&theme, &harnesses, &[], &agg, 0, 60);
        assert!(text(&narrow[1]).contains("status"));
    }

    #[test]
    fn the_legend_and_the_cost_caveat_close_the_view() {
        let theme = theme();
        let harnesses = vec![r(vec![], "codex")];
        let agg = agg_of(&harnesses);
        let lines = health_lines(&theme, &harnesses, &[], &agg, 0, 100);
        let all = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(all.contains("legend:"), "{all}");
        assert!(all.contains("API-equivalent estimates"), "{all}");
    }

    #[test]
    fn an_unknown_harness_id_still_renders_a_row() {
        let theme = theme();
        let harnesses = vec![r_with(vec![s(1_000)], "mystery-harness", |_| {})];
        let agg = agg_of(&harnesses);
        let lines = health_lines(&theme, &harnesses, &[], &agg, 0, 100);
        assert!(lines.iter().any(|l| text(l).contains("mystery-harness")));
        let _ = HarnessId::new("x");
    }
}
