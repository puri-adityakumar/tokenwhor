//! Chart primitives the list views and the flex card share: the short number
//! format, the share meter, the calendar heatmap and the donut — the ratatui
//! ports of `charts/Frame.tsx` (`fmtShort`), `charts/Meter.tsx`
//! (`ShareMeter`), `charts/Heatmap.tsx` and `charts/Donut.tsx`.
//!
//! Everything here is a pure `… -> Span/Line` function so the no-overflow
//! guarantee stays testable without a terminal.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use tokenwhor_core::format::{display_width, fit, slice_to_width};

use crate::tui::identity::{BAR_LEVELS, FULL_BLOCK};
use crate::tui::theme::{Role, Theme};

/// `128_400` -> "128K"; `2_500_000` -> "2.5M" (TS `fmtShort`, Frame.tsx:72).
/// The K step has NO decimal on purpose: token counts read as magnitudes there.
pub fn fmt_short(n: i64) -> String {
    let a = n.abs() as f64;
    if a >= 1e9 {
        format!("{:.1}B", n as f64 / 1e9)
    } else if a >= 1e6 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if a >= 1e3 {
        format!("{:.0}K", n as f64 / 1e3)
    } else {
        format!("{n}")
    }
}

/// pad to an exact width, ellipsis included — the one truncation policy
/// (Meter.tsx `padRight`)
pub fn pad_right(s: &str, w: usize) -> String {
    let t = fit(s, w);
    let mut out = t;
    let used = display_width(&out);
    if used < w {
        out.push_str(&" ".repeat(w - used));
    }
    out
}

/// Abbreviate a path inside the user's home directory for display.
pub fn short_path(p: &str) -> String {
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(std::env::home_dir);
    let Some(home) = home.filter(|path| !path.as_os_str().is_empty()) else {
        return p.to_owned();
    };
    match std::path::Path::new(p).strip_prefix(home) {
        Ok(relative) if relative.as_os_str().is_empty() => "~".into(),
        Ok(relative) => std::path::Path::new("~")
            .join(relative)
            .display()
            .to_string(),
        Err(_) => p.to_owned(),
    }
}

/// One horizontal meter row: label + proportional share + optional right field
/// (Meter.tsx `ShareMeter`).
///
/// `right_width` is REQUIRED to be honest about the right field: the bar
/// reserves exactly what is declared, so a long right text is fitted, never
/// allowed to push the row past `width`.
#[allow(clippy::too_many_arguments)]
pub fn share_meter(
    label: &str,
    value: i64,
    total: i64,
    width: usize,
    color: Role,
    right: Option<(&str, usize)>,
    label_width: usize,
    pct_width: usize,
    theme: &Theme,
) -> Line<'static> {
    let frac = if total > 0 {
        (value.max(0) as f64 / total as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    // 1 space after the label + pct_width for the percentage + 1 before `right`
    let right_w = right.map(|(_, w)| w).unwrap_or(0);
    let fixed = label_width + pct_width + if right.is_some() { right_w + 1 } else { 1 };
    let track = 4.max(width.saturating_sub(fixed));
    // the bar and the percentage own their columns; the label and the right
    // field SHARE whatever is left. The right field wins its declared width
    // first (the figures are the point of the row), then the label takes the
    // rest — a squeezed label ellipsizes, a squeezed bar lies.
    let free = width.saturating_sub(track + 1 + pct_width);
    let right_room = right.map(|_| right_w.min(free)).unwrap_or(0);
    let label_used = label_width.min(free.saturating_sub(right_room));

    let exact = frac * track as f64;
    let full = track.min(exact.floor() as usize);
    let rest = exact - full as f64;

    let mut spans: Vec<Span> = Vec::new();
    spans.push(Span::styled(
        pad_right(&fit(label, label_used.max(1)), label_used),
        theme.style(Role::Dim),
    ));
    let bar_style = theme.style(color);
    spans.push(Span::styled(FULL_BLOCK.repeat(full), bar_style));
    let mut edge = false;
    if full < track && rest > 0.06 {
        let idx = (tokenwhor_core::format::js_round(rest * BAR_LEVELS.len() as f64) as i64 - 1)
            .clamp(0, BAR_LEVELS.len() as i64 - 1) as usize;
        spans.push(Span::styled(BAR_LEVELS[idx].to_string(), bar_style));
        edge = true;
    }
    let shade = track - full - usize::from(edge);
    if shade > 0 {
        spans.push(Span::styled(
            "\u{2591}".repeat(shade),
            theme.style_of(theme.track_color()),
        ));
    }
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        pad_right(&format!("{:.0}%", frac * 100.0), pct_width),
        theme.style(color),
    ));
    if let Some((text, _)) = right
        && right_room > 0
    {
        spans.push(Span::styled(fit(text, right_room), theme.style(Role::Dim)));
    }
    Line::from(spans)
}

// ---- calendar heatmap (Heatmap.tsx) ----------------------------------------

pub struct HeatDay {
    pub day: String,
    pub value: i64,
}

/// foreground shade ramp for terminals without usable backgrounds
/// (Heatmap.tsx `SHADES`)
const SHADES: [&str; 3] = ["\u{2591}", "\u{2592}", "\u{2593}"];

/// `2026-10-26` -> 0=Mon..6=Sun (Heatmap.tsx `weekdayIndex`)
fn weekday_index(day: &str) -> usize {
    use chrono::Datelike as _;
    match chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d") {
        Ok(d) => d.weekday().num_days_from_monday() as usize,
        Err(_) => 0,
    }
}

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

fn month_name(ym: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let m: usize = ym.get(5..7).and_then(|s| s.parse().ok()).unwrap_or(0);
    MONTHS
        .get(m.wrapping_sub(1))
        .copied()
        .unwrap_or(ym)
        .to_string()
}

/// how one calendar cell is drawn, a pure function of the value and whether
/// the terminal can show backgrounds (Heatmap.tsx `calCell`)
pub fn cal_cell(
    d: Option<&HeatDay>,
    max: i64,
    cell_width: usize,
    use_bg: bool,
    theme: &Theme,
) -> Span<'static> {
    let cw = cell_width.max(1);
    let Some(d) = d else {
        return Span::raw(" ".repeat(cw));
    };
    let t = if max > 0 && d.value.is_positive() {
        (d.value as f64 / max as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let intensity = theme.color_of_rgb(
        theme.palette.ramp[(tokenwhor_core::format::js_round(t * 5.0) as usize).min(5)],
    );
    if use_bg {
        let bg = if t == 0.0 {
            theme.track_color()
        } else {
            intensity
        };
        return Span::styled(" ".repeat(cw), Style::new().bg(bg));
    }
    if t == 0.0 {
        return Span::styled("\u{b7}".repeat(cw), theme.style(Role::Dim));
    }
    let idx = ((t * 3.0).ceil() as i64 - 1).clamp(0, SHADES.len() as i64 - 1) as usize;
    Span::styled(SHADES[idx].repeat(cw), theme.style_of(intensity))
}

/// the five legend ticks, derived from `cal_cell` so they cannot drift from
/// the grid (Heatmap.tsx `legendSwatches`)
pub fn legend_swatches(max: i64, use_bg: bool, theme: &Theme) -> Vec<Span<'static>> {
    [0.0f64, 0.25, 0.5, 0.75, 1.0]
        .iter()
        .map(|t| {
            cal_cell(
                Some(&HeatDay {
                    day: String::new(),
                    value: (*t * max as f64) as i64,
                }),
                max,
                2,
                use_bg,
                theme,
            )
        })
        .collect()
}

/// month labels above the calendar grid: each clipped to the space before the
/// NEXT label starts, shortened to nothing when it cannot read (Heatmap.tsx
/// `buildMonthLine`)
fn build_month_line(bands: &[Option<String>], cols: usize, cell_width: usize) -> String {
    let mut out: Vec<char> = vec![' '; cols * cell_width.max(1)];
    for (c, band) in bands.iter().enumerate() {
        let Some(label) = band else { continue };
        let label: Vec<char> = label.chars().collect();
        let next = (c + 1..cols).find(|k| bands[*k].is_some()).unwrap_or(cols);
        // if the full name does not fit, show NOTHING — a clipped month reads
        // as a different month
        let room = (next - c) * cell_width.max(1);
        if room < label.len() {
            continue;
        }
        let at = c * cell_width.max(1);
        for (i, ch) in label.iter().enumerate() {
            if at + i < out.len() {
                out[at + i] = *ch;
            }
        }
    }
    out.into_iter().collect()
}

/// the calendar heatmap as lines: header (peak), month band, the 7 weekday
/// rows, the legend (Heatmap.tsx `HeatmapCalendar`). `right` replaces the
/// default `peak N/day` label.
pub fn heatmap_lines(
    days: &[HeatDay],
    width: usize,
    cell_width: usize,
    right: Option<&str>,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let mut out: Vec<Line> = Vec::new();
    if days.is_empty() {
        return out;
    }
    let max = days.iter().map(|d| d.value).max().unwrap_or(0).max(1);
    let cols = (width.saturating_sub(5)) / cell_width.max(1);
    if cols == 0 {
        return out;
    }
    let visible = days.len().saturating_sub(cols * 7);
    let visible = &days[visible..];

    // week columns, aligned so the first day sits in its weekday row
    let mut grid: Vec<Vec<Option<HeatDay>>> = (0..7).map(|_| Vec::new()).collect();
    let mut bands: Vec<Option<String>> = Vec::new();
    let mut col = 0usize;
    let mut row = weekday_index(&visible[0].day);
    let mut last_month = String::new();
    for d in visible {
        let band = d.day.get(5..7).unwrap_or("").to_string();
        if band != last_month {
            while bands.len() < col {
                bands.push(None);
            }
            bands.push(Some(month_name(&d.day)));
            last_month = band;
        }
        while grid[row].len() < col {
            grid[row].push(None);
        }
        grid[row].push(Some(HeatDay {
            day: d.day.clone(),
            value: d.value,
        }));
        row += 1;
        if row > 6 {
            row = 0;
            col += 1;
        }
    }
    for row in grid.iter_mut().take(7) {
        while row.len() <= col {
            row.push(None);
        }
    }
    while bands.len() <= col {
        bands.push(None);
    }

    // header: the title rail (empty title -> just the rail) + the right label,
    // fitted to what the row leaves
    let right = right
        .map(str::to_string)
        .unwrap_or_else(|| format!("peak {}/day", fmt_short(max)));
    let right = fit(&right, width.saturating_sub(2).max(1));
    out.push(Line::from(vec![
        Span::styled(
            "\u{258d}",
            theme.style(Role::Accent).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" ".repeat(1.max(width.saturating_sub(display_w(&right) + 2)))),
        Span::styled(right, theme.style(Role::Dim)),
    ]));
    out.push(Line::from(vec![
        Span::raw(" ".repeat(4)),
        Span::styled(
            build_month_line(&bands, col + 1, cell_width),
            theme.style(Role::Dim),
        ),
    ]));
    let use_bg = theme.has_backgrounds();
    for (r, name) in WEEKDAYS.iter().enumerate() {
        let mut spans = vec![Span::styled(
            pad_right(if r % 2 == 0 { name } else { "   " }, 4),
            theme.style(Role::Dim),
        )];
        for cell in &grid[r] {
            spans.push(cal_cell(cell.as_ref(), max, cell_width, use_bg, theme));
        }
        out.push(Line::from(spans));
    }
    // the swatches come from cal_cell itself, so a legend swatch can never
    // disagree with the cell it labels; below ~22 columns the legend cannot
    // read, and a decorative row that overflows is worse than none
    if width >= 22 {
        let mut legend = vec![Span::styled("less ", theme.style(Role::Dim))];
        legend.extend(legend_swatches(max, use_bg, theme));
        legend.push(Span::styled(" more", theme.style(Role::Dim)));
        out.push(Line::from(legend));
    }
    out
}

fn display_w(s: &str) -> usize {
    display_width(s)
}

// ---- donut (Donut.tsx) ------------------------------------------------------

pub struct DonutSlice {
    pub label: String,
    pub value: i64,
    /// identity is the LABEL; the colour only encodes rank over what is drawn
    pub color: Role,
    /// the upstream id, for the mark in the legend
    pub mark: String,
}

/// Terminal donut, rasterised rather than arc-drawn: for each cell, work out
/// its angle from the ring centre and ask which slice owns that angle. A
/// terminal cell is about twice as tall as it is wide, so horizontal offsets
/// are halved before the distance is taken (Donut.tsx).
pub fn donut_lines(
    slices: &[DonutSlice],
    width: usize,
    height: usize,
    center: &str,
    center_sub: &str,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let total: i64 = slices.iter().map(|s| s.value.max(0)).sum();
    if total <= 0 || width < 10 {
        return Vec::new();
    }
    let rows = height.max(7);
    let cols = width.clamp(8, 46);
    let cx = (cols as f64 - 1.0) / 2.0;
    let cy = (rows as f64 - 1.0) / 2.0;
    // radius in visual units, where one unit == one row height == two columns
    let outer = 1.0f64.max(cy.min(cx / 2.0));
    let inner = outer * 0.66;
    if outer - inner < 0.6 {
        return Vec::new();
    }

    let mut spans: Vec<(usize, f64, f64)> = Vec::new(); // (slice idx, from, to)
    let mut acc = 0f64;
    for (i, s) in slices.iter().enumerate() {
        let v = s.value.max(0) as f64;
        if v <= 0.0 {
            continue;
        }
        let from = acc / total as f64;
        acc += v;
        spans.push((i, from, acc / total as f64));
    }
    if spans.is_empty() {
        return Vec::new();
    }

    let block = FULL_BLOCK;
    let mut grid: Vec<Vec<(String, Option<Role>, bool)>> = Vec::with_capacity(rows);
    for r in 0..rows {
        let mut row: Vec<(String, Option<Role>, bool)> = Vec::with_capacity(cols);
        for c in 0..cols {
            let d = (((c as f64 - cx) / 2.0).powi(2) + (r as f64 - cy).powi(2)).sqrt();
            if d > outer + 0.5 || d < inner - 0.5 {
                row.push((" ".to_string(), None, false));
                continue;
            }
            // angle clockwise from 12 o'clock, as a fraction of a turn
            let turn =
                (((c as f64 - cx) / 2.0).atan2(cy - r as f64) / (std::f64::consts::PI * 2.0) % 1.0
                    + 1.0)
                    % 1.0;
            let hit = spans
                .iter()
                .find(|(_, from, to)| turn >= *from && turn < *to)
                .or_else(|| spans.last())
                .expect("spans checked non-empty");
            row.push((block.to_string(), Some(slices[hit.0].color), false));
        }
        grid.push(row);
    }

    let hole_width = |r: usize| -> f64 {
        let oy = (r as f64 - cy).abs();
        if oy >= inner {
            return 0.0;
        }
        (2.0 * (inner * inner - oy * oy).max(0.0).sqrt()).floor()
    };
    let stamp = |grid: &mut Vec<Vec<(String, Option<Role>, bool)>>,
                 row: usize,
                 text: &str,
                 color: Option<Role>,
                 bold: bool|
     -> bool {
        let chars: Vec<char> = text.chars().collect();
        if hole_width(row) < chars.len() as f64 {
            return false;
        }
        let start = tokenwhor_core::format::js_round(cx - chars.len() as f64 / 2.0) as i64 + 1;
        for (i, ch) in chars.iter().enumerate() {
            let c = start + i as i64;
            if c < 0 || c >= cols as i64 {
                return false;
            }
            grid[row][c as usize] = (ch.to_string(), color, bold);
        }
        true
    };

    let mid = tokenwhor_core::format::js_round(cy).clamp(0, rows as i64 - 1) as usize;
    if !center.is_empty() {
        stamp(&mut grid, mid, center, Some(Role::Fg), true);
    }
    if !center_sub.is_empty() {
        // its own row — stamping both on the centre row would overwrite the value
        let target = if hole_width((mid + 1).min(rows - 1)) >= center_sub.len() as f64 {
            (mid + 1).min(rows - 1)
        } else {
            mid.saturating_sub(1)
        };
        let room = hole_width(target) as usize;
        stamp(
            &mut grid,
            target,
            &slice_to_width(center_sub, room),
            Some(Role::Muted),
            false,
        );
    }

    // merge same-style neighbours so a 46x15 ring is tens of spans, not hundreds
    let mut out: Vec<Line> = Vec::with_capacity(rows);
    for row in grid {
        let mut merged: Vec<(String, Option<Role>, bool)> = Vec::new();
        for (ch, color, bold) in row {
            match merged.last_mut() {
                Some((mch, mcolor, mbold)) if *mcolor == color && *mbold == bold => {
                    mch.push_str(&ch)
                }
                _ => merged.push((ch, color, bold)),
            }
        }
        out.push(Line::from(
            merged
                .into_iter()
                .map(|(ch, color, bold)| {
                    let style = match color {
                        Some(role) => {
                            let s = theme.style(role);
                            if bold {
                                s.add_modifier(Modifier::BOLD)
                            } else {
                                s
                            }
                        }
                        None => Style::new(),
                    };
                    Span::styled(ch, style)
                })
                .collect::<Vec<Span>>(),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> Theme {
        Theme::new("champagne-dark", 3)
    }

    #[test]
    fn fmt_short_matches_the_ts_shapes() {
        assert_eq!(fmt_short(999), "999");
        assert_eq!(fmt_short(1_000), "1K");
        assert_eq!(fmt_short(128_400), "128K");
        assert_eq!(fmt_short(1_615_000), "1.6M");
        assert_eq!(fmt_short(2_500_000), "2.5M");
        assert_eq!(fmt_short(8_340_000_000), "8.3B");
        assert_eq!(fmt_short(-2_500_000), "-2.5M");
    }

    #[test]
    fn short_path_tildes_the_home_directory() {
        use std::path::{Path, PathBuf};
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(std::env::home_dir)
            .expect("platform home directory");
        let relative = Path::new("projects").join("w");
        assert_eq!(short_path(&home.to_string_lossy()), "~");
        assert_eq!(
            short_path(&home.join(&relative).to_string_lossy()),
            Path::new("~").join(relative).to_string_lossy()
        );
        if let Some(name) = home.file_name() {
            let sibling = home.with_file_name(format!("{}-other", name.to_string_lossy()));
            assert_eq!(
                short_path(&sibling.to_string_lossy()),
                sibling.to_string_lossy()
            );
        }
        assert_eq!(short_path(""), "");
    }

    #[test]
    fn share_meter_fits_its_width_and_shows_small_shares() {
        let theme = t();
        for width in [24usize, 40, 60, 100, 132] {
            for value in [0i64, 1, 50, 999] {
                let line = share_meter(
                    "project-name",
                    value,
                    1000,
                    width,
                    Role::Accent,
                    Some((" 12M \u{b7} $15 \u{b7} 12s", 24)),
                    16,
                    5,
                    &theme,
                );
                let w: usize = line
                    .spans
                    .iter()
                    .map(|s| display_width(s.content.as_ref()))
                    .sum();
                assert!(w <= width, "value {value} width {width}: {w} cols");
            }
        }
        // a 10% share draws full blocks, never an empty track
        let line = share_meter("", 100, 1000, 40, Role::Accent, None, 0, 5, &theme);
        assert!(line.spans.iter().any(|s| s.content.contains(FULL_BLOCK)));
        // a 0.1% share still renders a row (floor rounds to 0; the track shows)
        let tiny = share_meter("", 1, 1000, 40, Role::Accent, None, 0, 5, &theme);
        let w: usize = tiny
            .spans
            .iter()
            .map(|s| display_width(s.content.as_ref()))
            .sum();
        assert_eq!(w, 40, "the track fills the row even at a vanishing share");
    }

    #[test]
    fn heatmap_rows_are_exact_and_the_month_line_never_overlaps() {
        let theme = t();
        let days: Vec<HeatDay> = (0..182)
            .map(|i| HeatDay {
                day: format!("2026-{:02}-{:02}", 1 + i / 28, 1 + i % 28),
                value: i,
            })
            .collect();
        let lines = heatmap_lines(&days, 80, 2, None, &theme);
        // header + month + 7 weekday rows + legend
        assert_eq!(lines.len(), 10);
        for line in &lines {
            let w: usize = line
                .spans
                .iter()
                .map(|s| display_width(s.content.as_ref()))
                .sum();
            assert!(w <= 80, "{} cols at 80", w);
        }
        // even rows carry the weekday label, odd rows are blank
        let row_text = |i: usize| -> String {
            lines[i + 2]
                .spans
                .iter()
                .map(|s| s.content.clone())
                .collect()
        };
        assert!(row_text(0).starts_with("Mon"));
        assert!(row_text(1).starts_with("   "));
        assert!(row_text(2).starts_with("Wed"));
        // legend reads less -> more
        let legend: String = lines[9].spans.iter().map(|s| s.content.clone()).collect();
        assert!(legend.starts_with("less "));
        assert!(legend.ends_with(" more"));
    }

    #[test]
    fn heatmap_survives_an_empty_series_and_zero_width() {
        let theme = t();
        assert!(heatmap_lines(&[], 80, 2, None, &theme).is_empty());
        let days = vec![HeatDay {
            day: "2026-10-26".into(),
            value: 5,
        }];
        assert!(
            heatmap_lines(&days, 5, 2, None, &theme).is_empty(),
            "no columns, no calendar"
        );
        // and the right label never pushes the header row past its width
        for width in [6usize, 10, 20, 80] {
            for line in heatmap_lines(
                &days,
                width,
                2,
                Some("a very long right label indeed"),
                &theme,
            ) {
                let w: usize = line
                    .spans
                    .iter()
                    .map(|s| display_width(s.content.as_ref()))
                    .sum();
                assert!(w <= width, "width {width}: {w} cols");
            }
        }
    }

    #[test]
    fn donut_rasterises_a_ring_with_a_stamped_centre() {
        let theme = t();
        let slices = vec![
            DonutSlice {
                label: "big".into(),
                value: 70,
                color: Role::Rank(0, 2),
                mark: "\u{25c8}".into(),
            },
            DonutSlice {
                label: "small".into(),
                value: 30,
                color: Role::Rank(1, 2),
                mark: "\u{25b2}".into(),
            },
        ];
        let lines = donut_lines(&slices, 34, 15, "1.2M", "tokens", &theme);
        assert_eq!(lines.len(), 15);
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.clone()).collect())
            .collect();
        // the centre value is stamped into the hole
        assert!(text.iter().any(|r| r.contains("1.2M")), "{text:?}");
        assert!(text.iter().any(|r| r.contains("tokens")), "{text:?}");
        // both slice colours appear on the ring
        let colors: std::collections::HashSet<_> = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .map(|s| s.style.fg)
            .collect();
        assert!(colors.len() >= 3, "ring + hole colours: {colors:?}");
    }

    #[test]
    fn donut_refuses_impossible_geometry() {
        let theme = t();
        let zero = vec![DonutSlice {
            label: "x".into(),
            value: 0,
            color: Role::Accent,
            mark: "x".into(),
        }];
        assert!(
            donut_lines(&zero, 34, 15, "1", "", &theme).is_empty(),
            "total 0 renders nothing"
        );
        let slices = vec![DonutSlice {
            label: "x".into(),
            value: 1,
            color: Role::Accent,
            mark: "x".into(),
        }];
        assert!(
            donut_lines(&slices, 8, 15, "1", "", &theme).is_empty(),
            "width < 10"
        );
    }
}
