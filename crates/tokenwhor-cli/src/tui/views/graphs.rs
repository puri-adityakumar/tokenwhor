//! Eight views of dated usage share one cursor, measured backward from the latest day.
use std::collections::BTreeMap;

use super::failed_line;
use crate::tui::{
    identity::SPARK_LEVELS,
    theme::{Role, Theme},
};
use chrono::{Datelike, Days, NaiveDate};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Modifier,
    symbols::Marker,
    text::{Line, Span},
    widgets::{Axis, Chart, Dataset, GraphType, Widget},
};
use tokenwhor_core::{
    aggregate::DayBucket,
    format::{fit, fmt_cost, fmt_tokens},
    types::HarnessId,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Graph {
    Stacked,
    Towers,
    Braille,
    Area,
    Multiples,
    Calendar,
    Cumulative,
    Weekly,
}
use Graph::*;

const MODES: [(Graph, &str); 8] = [
    (Stacked, "STACKED DAILY"),
    (Towers, "3D COLUMNS"),
    (Braille, "BRAILLE LINES"),
    (Area, "FILLED AREA"),
    (Multiples, "SMALL MULTIPLES"),
    (Calendar, "CALENDAR"),
    (Cumulative, "CUMULATIVE PACE"),
    (Weekly, "WEEKLY LEDGER"),
];
pub const MODE_COUNT: usize = MODES.len();

fn sources(days: &[DayBucket]) -> Vec<&HarnessId> {
    let mut totals = BTreeMap::new();
    for d in days {
        for (id, amount) in &d.by_harness {
            *totals.entry(id).or_insert(0) += amount;
        }
    }
    let mut entries: Vec<_> = totals.into_iter().filter(|(_, n)| *n > 0).collect();
    entries.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    entries.into_iter().map(|(id, _)| id).collect()
}

fn line_chart(
    series: &[f64],
    reference: &[f64],
    width: usize,
    height: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let points = |values: &[f64]| {
        values
            .iter()
            .enumerate()
            .map(|(i, v)| (i as f64, *v))
            .collect::<Vec<_>>()
    };
    let daily = points(series);
    let benchmark = points(reference);
    let datasets = vec![
        Dataset::default()
            .data(&benchmark)
            .marker(Marker::Dot)
            .graph_type(GraphType::Line)
            .style(theme.style(Role::Muted)),
        Dataset::default()
            .data(&daily)
            .marker(Marker::Braille)
            .graph_type(GraphType::Line)
            .style(theme.style(Role::Accent)),
    ];
    let peak = series.iter().chain(reference).copied().fold(1.0, f64::max);
    let area = Rect::new(0, 0, width as u16, height as u16);
    let mut buffer = Buffer::empty(area);
    Chart::new(datasets)
        .x_axis(Axis::default().bounds([0., series.len().saturating_sub(1).max(1) as f64]))
        .y_axis(Axis::default().bounds([0., peak]))
        .render(area, &mut buffer);
    (0..area.height)
        .map(|y| {
            Line::from(
                (0..area.width)
                    .map(|x| {
                        let cell = &buffer[(x, y)];
                        Span::styled(cell.symbol().to_owned(), cell.style())
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect()
}

struct CalendarCell<'a> {
    date: NaiveDate,
    usage: Option<&'a DayBucket>,
}

impl CalendarCell<'_> {
    fn total(&self) -> i64 {
        self.usage.map_or(0, |d| d.total)
    }
}

fn calendar_days(all: &[DayBucket], selected: NaiveDate, weeks: usize) -> Vec<CalendarCell<'_>> {
    let Some(first) = all.first().and_then(|d| parse_day(&d.day)) else {
        return vec![];
    };
    let Some(last) = all.last().and_then(|d| parse_day(&d.day)) else {
        return vec![];
    };
    let monday = selected - Days::new(selected.weekday().num_days_from_monday().into());
    let end = last.min(monday + Days::new((weeks * 7 - 1) as u64));
    let start = first.max(
        end - Days::new((end.weekday().num_days_from_monday() as usize + (weeks - 1) * 7) as u64),
    );
    let first_key = start.to_string();
    let mut data = all[all.partition_point(|d| d.day < first_key)..]
        .iter()
        .peekable();
    start
        .iter_days()
        .take_while(|date| *date <= end)
        .map(|date| {
            let key = date.to_string();
            CalendarCell {
                date,
                usage: data.next_if(|d| d.day == key),
            }
        })
        .collect()
}

fn parse_day(day: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()
}

fn calendar_lines(days: &[CalendarCell], selected: NaiveDate, theme: &Theme) -> Vec<Line<'static>> {
    let Some(first) = days.first() else {
        return vec![];
    };
    let offset = first.date.weekday().num_days_from_monday() as usize;
    let weeks = (days.len() + offset).div_ceil(7);
    let monday = first.date - Days::new(offset as u64);
    let mut header = String::from("     ");
    for week in 0..weeks {
        header.push_str(&format!(
            "{} ",
            (monday + Days::new((week * 7) as u64)).format("%m/%d")
        ));
    }
    header.push_str(" Mean/day");
    let mut rows = vec![Line::from(header)];
    let peak = days
        .iter()
        .map(CalendarCell::total)
        .max()
        .unwrap_or(0)
        .max(1);
    for (dow, name) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        .iter()
        .enumerate()
    {
        let mut spans = vec![Span::raw(format!("{name}  "))];
        let mut total = 0;
        let mut count = 0;
        for week in 0..weeks {
            let cell = (week * 7 + dow)
                .checked_sub(offset)
                .and_then(|i| days.get(i));
            if let Some(cell) = cell {
                total += cell.total();
                count += 1;
                let level = (cell.total() as f64 / peak as f64 * 4.)
                    .ceil()
                    .clamp(0., 4.) as usize;
                let mark = ["·", "░", "▒", "▓", "█"][level];
                let label = format!("{:02}{mark}", cell.date.day());
                if cell.date == selected {
                    spans.push(Span::styled(
                        format!("[{label}] "),
                        theme.style(Role::Accent),
                    ));
                } else {
                    spans.push(Span::styled(
                        format!(" {label}  "),
                        theme.style(Role::Ramp(level)),
                    ));
                }
            } else {
                spans.push(Span::raw("      "));
            }
        }
        spans.push(Span::raw(if count > 0 {
            fmt_tokens(total as f64 / count as f64)
        } else {
            "–".into()
        }));
        rows.push(Line::from(spans));
    }
    rows
}

fn week_lines(
    days: &[CalendarCell],
    selected: NaiveDate,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let weeks: Vec<_> = days
        .chunk_by(|a, b| {
            b.date.weekday().num_days_from_monday() > a.date.weekday().num_days_from_monday()
        })
        .collect();
    let total = |week: &[CalendarCell]| week.iter().map(CalendarCell::total).sum::<i64>();
    let peak = weeks.iter().map(|w| total(w)).max().unwrap_or(0).max(1);
    let mut sources = BTreeMap::new();
    for day in days.iter().filter_map(|d| d.usage) {
        for (id, n) in &day.by_harness {
            *sources.entry(id).or_insert(0) += n;
        }
    }
    let mut ranked: Vec<_> = sources.into_iter().collect();
    ranked.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let bar_width = width.saturating_sub(41).clamp(4, 40);
    let mut rows = vec![Line::from(format!(
        "  Week of     {:bar_width$}    Total    /day Days",
        "Mix"
    ))];
    for week in weeks {
        let first = week[0].date;
        let monday = first - Days::new(first.weekday().num_days_from_monday().into());
        let value = total(week);
        let mut bar = String::new();
        let mut sum = 0;
        let scale = |n| (n as f64 / peak as f64 * bar_width as f64).round() as usize;
        for ((id, _), mark) in ranked.iter().zip(["█", "▓", "▒"]) {
            let amount: i64 = week
                .iter()
                .filter_map(|d| d.usage.and_then(|d| d.by_harness.get(*id)))
                .sum();
            bar.push_str(&mark.repeat(scale(sum + amount) - scale(sum)));
            sum += amount;
        }
        bar.push_str(&"░".repeat(scale(value).saturating_sub(scale(sum))));
        bar.push_str(&" ".repeat(bar_width.saturating_sub(scale(value))));
        let active = week.iter().any(|d| d.date == selected);
        rows.push(Line::styled(
            format!(
                "{} {monday}  {bar}  {:>7} {:>7} {:>4}",
                if active { "›" } else { " " },
                fmt_tokens(value as f64),
                fmt_tokens(value as f64 / week.len() as f64),
                week.len()
            ),
            theme.style(if active { Role::Accent } else { Role::Fg }),
        ));
    }
    let mut legend = ranked
        .iter()
        .zip(["█", "▓", "▒"])
        .map(|((id, _), g)| format!("{g} {id}"))
        .collect::<Vec<_>>();
    if ranked.len() > 3 {
        legend.push("░ other".into());
    }
    rows.push(Line::from(fit(&legend.join("  "), width)));
    rows
}

fn column_plot(
    days: &[DayBucket],
    mode: Graph,
    height: usize,
    width: usize,
    ids: &[&HarnessId],
    theme: &Theme,
) -> Vec<Line<'static>> {
    let cell = (width / days.len()).clamp(2, 5);
    // Each tower needs a face, a shaded side and a gap. Group from the right
    // so the short group (if any) is at the beginning of the window.
    let per = if mode == Towers {
        4usize.div_ceil(cell)
    } else {
        1
    };
    let groups: Vec<_> = days.rchunks(per).rev().collect();
    let mean = |group: &[DayBucket]| {
        group.iter().map(|d| d.total as f64).sum::<f64>() / group.len() as f64
    };
    let peak = groups.iter().map(|g| mean(g)).fold(1.0, f64::max);
    (0..height)
        .rev()
        .map(|row| {
            let mut spans = Vec::new();
            for group in &groups {
                let w = group.len() * cell;
                let value = mean(group);
                let levels = (value / peak * height as f64).ceil() as usize;
                if row >= levels {
                    spans.push(Span::raw(" ".repeat(w)));
                } else if mode == Towers {
                    let face = if row + 1 == levels { "▔" } else { "█" };
                    spans.push(Span::styled(
                        format!("{}▒ ", face.repeat(w.saturating_sub(2))),
                        theme.style(Role::Accent),
                    ));
                } else if mode == Area {
                    spans.push(Span::styled("█".repeat(w), theme.style(Role::Accent)));
                } else {
                    let threshold = ((row as f64 + 0.5) * peak / height as f64).min(value);
                    let mut sum = 0;
                    let rank = ids
                        .iter()
                        .position(|id| {
                            sum += group[0].by_harness.get(*id).copied().unwrap_or(0);
                            sum > 0 && sum as f64 >= threshold
                        })
                        .unwrap_or(0);
                    let glyph = ["█", "▓", "▒", "░"][rank % 4];
                    spans.push(Span::styled(
                        format!("{} ", glyph.repeat(w - 1)),
                        theme.style(Role::Rank(rank, ids.len())),
                    ));
                }
            }
            Line::from(spans)
        })
        .collect()
}

pub fn graph_lines(
    all: &[DayBucket],
    mode: usize,
    back: usize,
    width: usize,
    rows: u16,
    failed: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let index = mode % MODE_COUNT;
    let (mode, title) = MODES[index];
    let mut out = vec![Line::styled(
        fit(
            &format!("G{} {title}   [ ] switch · ←→ day", index + 1),
            width,
        ),
        theme.style(Role::Accent).add_modifier(Modifier::BOLD),
    )];
    if failed > 0 {
        out.push(failed_line(failed, theme));
    }
    if all.is_empty() {
        out.push(Line::from("No dated usage yet"));
        return out;
    }
    let index = all.len() - 1 - back.min(all.len() - 1);
    let count = all.len().min((width / 2).max(1));
    let start = (all.len() - count).min(index);
    let days = &all[start..start + count];
    let cursor = index - start;
    let d = &days[cursor];
    let totals = days.iter().map(|d| d.total as f64).collect::<Vec<_>>();
    let means = (0..count)
        .map(|i| {
            let slice = &totals[i.saturating_sub(6)..=i];
            slice.iter().sum::<f64>() / slice.len() as f64
        })
        .collect::<Vec<_>>();
    let running = totals
        .iter()
        .scan(0., |sum, v| {
            *sum += v;
            Some(*sum)
        })
        .collect::<Vec<_>>();
    let height = usize::from(rows.saturating_sub(12)).clamp(3, 12);
    let ids = sources(days);
    out.push(Line::styled(
        fit(
            &format!(
                "INSPECTOR  {} · {} tokens · {} sessions",
                d.day,
                fmt_tokens(d.total as f64),
                d.sessions
            ),
            width,
        ),
        theme.style(Role::Fg),
    ));
    out.push(Line::from(fit(
        &format!(
            "7d mean {} · running {} · API estimate {}",
            fmt_tokens(means[cursor]),
            fmt_tokens(running[cursor]),
            fmt_cost(d.cost_usd)
        ),
        width,
    )));
    let split = sources(std::slice::from_ref(d))
        .iter()
        .map(|id| format!("{id} {}", fmt_tokens(d.by_harness[*id] as f64)))
        .collect::<Vec<_>>()
        .join(" · ");
    if !split.is_empty() {
        out.push(Line::from(fit(&split, width)));
    }
    if !d.exact {
        out.push(Line::styled(
            "Day includes usage dated by session",
            theme.style(Role::Muted),
        ));
    }
    match mode {
        Stacked | Towers | Area => {
            let label = match mode {
                Stacked => ids
                    .iter()
                    .enumerate()
                    .map(|(i, id)| format!("{} {id}", ["█", "▓", "▒", "░"][i % 4]))
                    .collect::<Vec<_>>()
                    .join("  "),
                Towers => {
                    let per = 4usize.div_ceil((width / count).clamp(2, 5));
                    let group = days
                        .rchunks(per)
                        .nth((count - 1 - cursor) / per)
                        .expect("cursor is inside a column");
                    let mean =
                        group.iter().map(|d| d.total as f64).sum::<f64>() / group.len() as f64;
                    format!(
                        "Column {} – {} · mean {}/day",
                        group[0].day,
                        group[group.len() - 1].day,
                        fmt_tokens(mean)
                    )
                }
                _ => "Daily tokens".into(),
            };
            out.push(Line::from(fit(&label, width)));
            out.extend(column_plot(days, mode, height, width, &ids, theme));
        }
        Braille | Cumulative => {
            let even = running[count - 1] / count as f64;
            let pace = (1..=count).map(|n| n as f64 * even).collect::<Vec<_>>();
            let (values, reference, caption) = if mode == Braille {
                (&totals, &means, "Daily tokens · dotted 7-day mean")
            } else {
                (&running, &pace, "Running total · dotted even pace")
            };
            out.push(Line::from(caption));
            if mode == Cumulative {
                let delta = running[cursor] - pace[cursor];
                out.push(Line::from(format!(
                    "{} {} even pace",
                    fmt_tokens(delta.abs()),
                    if delta >= 0. { "ahead of" } else { "behind" }
                )));
            }
            out.extend(line_chart(values, reference, width, height, theme));
        }
        Multiples => {
            let max = days
                .iter()
                .flat_map(|d| d.by_harness.values())
                .max()
                .copied()
                .unwrap_or(0)
                .max(1);
            out.push(Line::from(format!(
                "Shared scale · peak {}",
                fmt_tokens(max as f64)
            )));
            for id in ids.iter().take(4) {
                let spark = days
                    .iter()
                    .map(|d| {
                        let v = d.by_harness.get(*id).copied().unwrap_or(0);
                        if v <= 0 {
                            "·"
                        } else {
                            SPARK_LEVELS[(7.0 * v as f64 / max as f64).round() as usize]
                        }
                    })
                    .collect::<String>();
                out.push(Line::from(fit(
                    &format!("{:12}  {spark}", id.as_str()),
                    width,
                )));
            }
        }
        Calendar | Weekly => {
            if let Some(date) = parse_day(&d.day) {
                let weeks = if mode == Calendar {
                    (width.saturating_sub(18) / 6).clamp(1, 12)
                } else {
                    height
                };
                let grid = calendar_days(all, date, weeks);
                if mode == Calendar {
                    out.extend(calendar_lines(&grid, date, theme));
                } else {
                    out.extend(week_lines(&grid, date, width, theme));
                }
            }
        }
    }
    if !matches!(mode, Calendar | Weekly) {
        let track_width = if matches!(mode, Stacked | Towers | Area) {
            (width / count).clamp(2, 5) * count
        } else {
            width
        };
        let column = if matches!(mode, Stacked | Towers | Area) {
            cursor * (track_width / count)
        } else {
            cursor * track_width.saturating_sub(1) / count.saturating_sub(1).max(1)
        };
        if mode != Multiples {
            out.push(Line::styled(
                format!("{}▲", " ".repeat(column)),
                theme.style(Role::Accent),
            ));
        }
        out.push(Line::from(fit(
            &format!(
                "{} – {} · {count} of {} dated days",
                days[0].day,
                days[count - 1].day,
                all.len()
            ),
            width,
        )));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn day(date: &str, total: i64) -> DayBucket {
        DayBucket {
            day: date.into(),
            total,
            tokens: tokenwhor_core::types::empty_tokens(),
            cost_usd: None,
            sessions: 1,
            by_harness: [(HarnessId::from("codex"), total)].into_iter().collect(),
            exact: true,
        }
    }

    #[test]
    fn sparse_days_keep_their_weekdays_and_partial_week_denominators() {
        let all = [day("2026-11-29", 90), day("2026-12-01", 60)];
        let selected = parse_day("2026-12-01").unwrap();
        let cells = calendar_days(&all, selected, 8);
        assert_eq!(
            cells.iter().map(CalendarCell::total).collect::<Vec<_>>(),
            [90, 0, 60]
        );
        let theme = Theme::new("champagne-dark", 0);
        let ledger = week_lines(&cells, selected, 60, &theme);
        assert_eq!(
            ledger[1]
                .to_string()
                .split_whitespace()
                .collect::<Vec<_>>()
                .last_chunk::<3>(),
            Some(&["90", "90", "1"])
        );
        assert_eq!(
            ledger[2]
                .to_string()
                .split_whitespace()
                .collect::<Vec<_>>()
                .last_chunk::<3>(),
            Some(&["60", "30", "2"])
        );
        let calendar = calendar_lines(&cells, selected, &theme);
        assert!(calendar[2].to_string().contains("[01"));
        assert!(calendar[2].to_string().ends_with("60"));
    }

    #[test]
    fn each_mode_renders_the_selected_day_at_all_supported_widths() {
        let all = (0..50)
            .map(|n| {
                day(
                    &(parse_day("2026-10-01").unwrap() + Days::new(n)).to_string(),
                    (n as i64 + 1) * 10,
                )
            })
            .collect::<Vec<_>>();
        let theme = Theme::new("champagne-dark", 0);
        for width in [60, 80, 100, 120, 160] {
            for (mode, (_, title)) in MODES.iter().enumerate() {
                for back in [0, 8, 49] {
                    let lines = graph_lines(&all, mode, back, width, 20, 0, &theme);
                    assert!(lines[0].to_string().contains(title));
                    assert!(lines[1].to_string().contains(&all[49 - back].day));
                    assert!(lines.len() > 5);
                    for line in lines {
                        assert!(line.width() <= width, "{mode}: {line}");
                    }
                }
            }
        }
    }
}
