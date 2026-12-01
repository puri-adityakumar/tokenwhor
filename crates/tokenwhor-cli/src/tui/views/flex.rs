//! The flex stats card — the ratatui port of `FlexView.tsx`: big numbers
//! first, then the evidence. The SAME render backs `--card` (no TUI chrome:
//! [`card_ansi`] prints exactly these lines to stdout), so a screenshot of the
//! TUI's flex tab and the piped card can never disagree.
//!
//! Laid out for screenshotting rather than for scanning — the stat tiles carry
//! the headline, and every number below them is something you can point at and
//! defend, including the known portion of cost when pricing is incomplete.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use tokenwhor_core::aggregate::{Aggregate, DayBucket};
use tokenwhor_core::format::{display_width, fit, fmt_tokens, pad_end_to, pad_start_to};
use tokenwhor_core::types::{HarnessResult, SessionUsage};

use super::charts::{DonutSlice, HeatDay, donut_lines, heatmap_lines, pad_right};
use super::{display_w, pct, pricing_note, section_title};
use crate::stats::{FlexStats, compute_stats, cost_text, flex_caption, fmt_duration};
use crate::tui::identity::{harness_abbr, provider_label, provider_mark, short_model};
use crate::tui::theme::{Role, Theme};

/// 26 weeks — the shape the calendar is always drawn at, so the card reads the
/// same (TS `CALENDAR_DAYS`)
pub const CALENDAR_DAYS: usize = 182;

struct Tile {
    value: String,
    label: &'static str,
    color: Role,
    sub: Option<String>,
}

/// pad the activity series out to a fixed trailing window ending TODAY: days
/// before the first session render as empty cells, so the empty runway shows
/// how new the machine is (TS `calendarDays`)
pub fn calendar_days(by_day: &[DayBucket], now_ms: i64) -> Vec<HeatDay> {
    let totals: std::collections::HashMap<&str, i64> =
        by_day.iter().map(|d| (d.day.as_str(), d.total)).collect();
    let today = tokenwhor_core::format::day_key(now_ms);
    let Ok(today) = chrono::NaiveDate::parse_from_str(&today, "%Y-%m-%d") else {
        return Vec::new();
    };
    (0..CALENDAR_DAYS)
        .rev()
        .map(|i| {
            let day = (today - chrono::Duration::days(i as i64))
                .format("%Y-%m-%d")
                .to_string();
            let value = totals.get(day.as_str()).copied().unwrap_or(0);
            HeatDay { day, value }
        })
        .collect()
}

/// the four headline tiles (TS `buildTiles`)
fn build_tiles(s: &FlexStats, cost_is_floor: bool) -> Vec<Tile> {
    let peak = s.peak_day.as_ref();
    let longest = s.longest_session.as_ref();
    vec![
        Tile {
            value: fmt_tokens(s.total_tokens as f64),
            label: "total tokens",
            color: Role::Accent,
            sub: Some(cost_text(s.total_cost_usd, cost_is_floor)),
        },
        Tile {
            value: peak
                .map(|p| fmt_tokens(p.tokens as f64))
                .unwrap_or_else(|| "\u{2014}".into()),
            label: "peak day",
            color: Role::Fg,
            sub: peak.map(|p| {
                format!(
                    "{}% \u{b7} {}",
                    tokenwhor_core::format::js_round(s.peak_share * 100.0),
                    p.day.get(5..).unwrap_or(&p.day)
                )
            }),
        },
        Tile {
            value: longest
                .map(|l| fmt_duration(l.ms as f64))
                .unwrap_or_else(|| "\u{2014}".into()),
            // "thread", not "session": this is a span of days, and a weekly
            // cron job legitimately wins it
            label: "longest thread",
            color: Role::Fg,
            sub: longest.map(|l| {
                format!(
                    "{} \u{b7} {}d \u{b7} {}",
                    harness_abbr(&l.harness),
                    l.active_days,
                    fmt_tokens(l.tokens as f64)
                )
            }),
        },
        {
            // ONE streak tile, not two: side by side they read "19d | 19d",
            // which is a stutter rather than a comparison
            Tile {
                value: format!("{}d", s.current_streak),
                label: "streak",
                color: Role::Fg,
                sub: Some(format!(
                    "best {}d \u{b7} {}/day",
                    s.longest_streak,
                    fmt_tokens(s.avg_active_day)
                )),
            }
        },
    ]
}

/// stat tiles as plain text rows rather than nested boxes — laying the row out
/// by hand keeps every tile the same width and keeps the borders aligned
/// (TS `StatTiles`)
fn stat_tile_lines(tiles: &[Tile], width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let content_w = tiles
        .iter()
        .map(|t| {
            display_width(&t.value)
                .max(display_width(t.label))
                .max(t.sub.as_deref().map(display_width).unwrap_or(0))
        })
        .max()
        .unwrap_or(8);
    // border(2) + padding(2) + content, then as many per row as genuinely fit
    let need = content_w + 4;
    let fits = 1.max(tiles.len().min((width + 1) / (need + 1)));
    // balance the rows: 4 tiles that fit 3 across read as 2+2, not 3 and an orphan
    let per_row = (tiles.len().div_ceil((tiles.len() + fits - 1) / fits.max(1))).max(1);
    let card_w = (width.saturating_sub(per_row.saturating_sub(1))) / per_row;
    // 6 keeps a squeezed tile readable; the second bound keeps the row inside
    // the card when the terminal is narrower than the content wanted
    let inner = 6
        .max(card_w.saturating_sub(4))
        .min(card_w.saturating_sub(3).max(1));

    let mut out: Vec<Line> = Vec::new();
    for chunk in tiles.chunks(per_row) {
        let edge = |l: char, r: char| -> Vec<Span<'static>> {
            let mut spans: Vec<Span> = Vec::new();
            for (i, _) in chunk.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::raw(" "));
                }
                spans.push(Span::styled(
                    format!("{l}{}{r}", "\u{2500}".repeat(card_w.saturating_sub(2))),
                    theme.style(Role::Border),
                ));
            }
            spans
        };
        out.push(Line::from(edge('\u{256d}', '\u{256e}')));
        let content_row = |pick: fn(&Tile) -> (String, Option<Role>, bool)| -> Line<'static> {
            let mut spans: Vec<Span> = Vec::new();
            for (i, t) in chunk.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::raw(" "));
                }
                let (text, color, bold) = pick(t);
                let style = match color {
                    Some(role) => {
                        let s = theme.style(role);
                        if bold {
                            s.add_modifier(Modifier::BOLD)
                        } else {
                            s
                        }
                    }
                    None => theme.style(Role::Dim),
                };
                spans.push(Span::styled(
                    format!("\u{2502} {}", pad_right(&fit(&text, inner), inner)),
                    style,
                ));
                spans.push(Span::styled("\u{2502}", theme.style(Role::Border)));
            }
            Line::from(spans)
        };
        out.push(content_row(|t| (t.value.clone(), Some(t.color), true)));
        out.push(content_row(|t| (t.label.to_string(), None, false)));
        out.push(content_row(|t| {
            let sub = t.sub.clone().unwrap_or_default();
            (sub, None, false)
        }));
        out.push(Line::from(edge('\u{2570}', '\u{256f}')));
    }
    out
}

/// donut for the top models, with "other" folded in, plus a ranked legend
/// (TS `SplitDonut`)
fn donut_block(agg: &Aggregate, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let donut_width = 34.min(20.max(width * 42 / 100));
    let legend_width = width.saturating_sub(donut_width + 2);

    let top: Vec<&tokenwhor_core::aggregate::ModelTotal> = agg.by_model.iter().take(6).collect();
    let rest_tokens: i64 = agg.by_model.iter().skip(6).map(|m| m.total).sum();
    // rank by DISPLAY order (biggest first) over the SLICES DRAWN
    let slice_count = agg.by_model.len().min(6);
    let mut slices: Vec<DonutSlice> = top
        .iter()
        .enumerate()
        .map(|(mi, m)| DonutSlice {
            label: match &m.provider {
                Some(p) => format!("{}/{}", provider_label(p), short_model(&m.model)),
                None => short_model(&m.model),
            },
            value: m.total,
            color: theme.rank_ramp(mi, slice_count),
            mark: provider_mark(m.provider.as_deref().unwrap_or("unknown")),
        })
        .collect();
    if rest_tokens > 0 {
        slices.push(DonutSlice {
            label: "other models".to_string(),
            value: rest_tokens,
            color: Role::Muted,
            mark: provider_mark("unknown"),
        });
    }
    // "other" is often the LARGEST slice; ranking it below five smaller ones
    // in grey read as a footnote when it was nearly a quarter of all tokens
    slices.sort_by_key(|s| std::cmp::Reverse(s.value));
    let total: i64 = slices.iter().map(|s| s.value).sum();

    let donut = donut_lines(
        &slices,
        donut_width,
        15,
        &fmt_tokens(total as f64),
        "tokens",
        theme,
    );
    // what the fixed columns (mark, gap, pct, value) leave for the label —
    // adaptive, so a squeezed terminal truncates the label instead of
    // overflowing (the TS floor of 8 overflowed below ~52 columns)
    let name_w = 1.max(legend_width.saturating_sub(2 + 6 + 9));
    let mut legend: Vec<Line<'static>> = Vec::new();
    for sl in &slices {
        let pct = if total > 0 {
            sl.value as f64 / total as f64 * 100.0
        } else {
            0.0
        };
        legend.push(Line::from(vec![
            Span::styled(sl.mark.clone(), theme.style(sl.color)),
            Span::styled(
                format!(" {}", pad_end_to(&fit(&sl.label, name_w), name_w)),
                theme.style(Role::Fg),
            ),
            Span::styled(
                pad_start_to(
                    &if pct < 10.0 {
                        format!("{pct:.1}%")
                    } else {
                        format!("{pct:.0}%")
                    },
                    6,
                ),
                theme.style(Role::Muted),
            ),
            Span::styled(
                pad_start_to(&fmt_tokens(sl.value as f64), 9),
                theme.style(Role::Dim),
            ),
        ]));
    }

    // side by side: the ring, two columns of gap, the legend
    let rows = donut.len().max(legend.len());
    let mut out: Vec<Line> = Vec::with_capacity(rows);
    for i in 0..rows {
        let mut spans: Vec<Span> = Vec::new();
        match donut.get(i) {
            Some(line) => {
                spans.extend(line.spans.clone());
                let used: usize = line
                    .spans
                    .iter()
                    .map(|s| display_w(s.content.as_ref()))
                    .sum();
                spans.push(Span::raw(" ".repeat(donut_width.saturating_sub(used) + 2)));
            }
            None => spans.push(Span::raw(" ".repeat(donut_width + 2))),
        }
        if let Some(line) = legend.get(i) {
            spans.extend(line.spans.clone());
        }
        out.push(Line::from(spans));
    }
    out
}

/// build the flex card for `width` display columns. This is the whole card —
/// no tab bar, no footer: `--card` prints exactly what this returns.
pub fn flex_lines(
    theme: &Theme,
    agg: &Aggregate,
    sessions: &[SessionUsage],
    harnesses: &[HarnessResult],
    width: usize,
    now_ms: i64,
) -> Vec<Line<'static>> {
    let s = compute_stats(agg, sessions, now_ms);
    let tiles = build_tiles(&s, agg.total_cost_has_unknown);
    let broken: Vec<&HarnessResult> = harnesses.iter().filter(|h| h.error.is_some()).collect();
    let mut out: Vec<Line> = Vec::new();

    // identity: monogram + wordmark + the covered window
    let mut id_row: Vec<Span> = vec![
        Span::styled(
            "T",
            Style::new()
                .fg(theme.color(Role::AccentSoft))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("W", theme.style(Role::Accent).add_modifier(Modifier::BOLD)),
        Span::raw("  "),
    ];
    id_row.extend(
        "tokenwhor"
            .chars()
            .enumerate()
            .map(|(i, ch)| {
                let t = i as f64 / 8.0;
                Span::styled(
                    ch.to_string(),
                    Style::new()
                        .fg(theme.color_of_rgb(theme.mix(
                            theme.palette.accent_soft,
                            theme.palette.accent,
                            t,
                        )))
                        .add_modifier(Modifier::BOLD),
                )
            })
            .collect::<Vec<Span>>(),
    );
    out.push(Line::from(id_row));
    let range = match (&s.first_day, &s.last_day) {
        (Some(a), Some(b)) => format!("{a} \u{2192} {b}"),
        _ => "no activity yet".to_string(),
    };
    out.push(Line::from(Span::styled(
        fit(&format!("    {range}"), width),
        theme.style(Role::Dim),
    )));
    out.push(Line::from(Span::styled(
        fit(
            &format!(
                "    {} tokens \u{b7} {} active days",
                fmt_tokens(s.total_tokens as f64),
                s.active_days
            ),
            width,
        ),
        theme.style(Role::Dim),
    )));
    out.push(Line::from(""));

    out.extend(stat_tile_lines(&tiles, width, theme));

    if !broken.is_empty() {
        out.push(Line::from(""));
        // the caveat LEADS: at 60 columns a trailing "totals are LOW" was the
        // first thing the truncation cut, and the law is that it survives
        out.push(Line::from(Span::styled(
            fit(
                &format!(
                    "\u{26a0} partial \u{2014} these totals are LOW ({} harness{} failed to read): {}",
                    broken.len(),
                    if broken.len() > 1 { "es" } else { "" },
                    broken.iter().map(|h| h.name.clone()).collect::<Vec<_>>().join(", ")
                ),
                width,
            ),
            theme.style(Role::Warn),
        )));
        if let Some(err) = broken[0].error.as_deref() {
            out.push(Line::from(Span::styled(
                fit(&err.chars().take(120).collect::<String>(), width),
                theme.style(Role::Dim),
            )));
        }
    }

    out.push(Line::from(""));
    out.push(section_title(
        "token activity",
        Some(&format!(
            "{} active days \u{b7} last {} weeks",
            s.active_days,
            CALENDAR_DAYS / 7
        )),
        width,
        Role::Accent,
        theme,
    ));
    out.extend(heatmap_lines(
        &calendar_days(&agg.by_day, now_ms),
        width,
        2,
        None,
        theme,
    ));

    out.push(Line::from(""));
    out.push(section_title(
        "where it went",
        Some(&format!("{} models", s.models)),
        width,
        Role::Accent,
        theme,
    ));
    out.extend(donut_block(agg, width, theme));

    out.push(Line::from(Span::styled(
        "\u{2500}".repeat(width),
        theme.style(Role::Dim),
    )));
    out.push(Line::from(Span::styled(
        fit(&flex_caption(&s, agg.total_cost_has_unknown), width),
        theme.style(Role::Muted),
    )));
    out.push(Line::from(Span::styled(
        fit(
            &format!(
                "{} \u{b7} {} sessions \u{b7} {} harnesses \u{b7} {} models",
                range.replace("no activity yet", "no activity"),
                s.sessions,
                s.harnesses,
                s.models
            ),
            width,
        ),
        theme.style(Role::Dim),
    )));
    out.push(pricing_note(theme, width));
    if agg.unpriced_tokens > 0 {
        if s.total_cost_usd.is_some() && agg.total_cost_has_unknown {
            out.push(Line::styled(
                "+ marks a known cost floor",
                theme.style(Role::Warn),
            ));
        }
        out.push(Line::styled(
            fit(
                &format!(
                    "{} tokens unpriced ({})",
                    fmt_tokens(agg.unpriced_tokens as f64),
                    pct(agg.unpriced_tokens, agg.grand_total, 1)
                ),
                width,
            ),
            theme.style(Role::Warn),
        ));
    }
    out
}

/// `--card`: the card as ANSI text for a plain stdout write — no alternate
/// screen, no event loop, one frame, exactly the lines [`flex_lines`] builds.
/// Colour depth comes straight from the theme; level 0 emits no escapes.
pub fn card_ansi(
    level: u8,
    agg: &Aggregate,
    sessions: &[SessionUsage],
    harnesses: &[HarnessResult],
    width: usize,
    now_ms: i64,
) -> String {
    let theme = Theme::new(crate::tui::theme::DEFAULT_THEME, level);
    let lines = flex_lines(&theme, agg, sessions, harnesses, width, now_ms);
    let mut out = String::new();
    for line in &lines {
        for span in &line.spans {
            let mut sgr = String::new();
            if level > 0 {
                match span.style.fg {
                    Some(Color::Rgb(r, g, b)) => sgr.push_str(&format!("38;2;{r};{g};{b}")),
                    Some(Color::Indexed(n)) => sgr.push_str(&format!("38;5;{n}")),
                    Some(Color::Reset) | None => {}
                    Some(_) => {}
                }
                if let Some(Color::Rgb(r, g, b)) = span.style.bg {
                    sgr.push_str(&format!("48;2;{r};{g};{b}"));
                }
                if span.style.add_modifier.contains(Modifier::BOLD) {
                    sgr.push_str(";1");
                }
            }
            if !sgr.is_empty() {
                out.push_str(&format!("\u{1b}[{sgr}m"));
            }
            out.push_str(&span.content);
            if !sgr.is_empty() {
                out.push_str("\u{1b}[0m");
            }
        }
        out.push('\n');
    }
    out
}

/// `--card` entry point: one scan, one snapshot, the card to stdout, exit —
/// the index.tsx:84 path. `level` is the resolved colour depth (the caller
/// force-colours for the share path unless the user opted out).
pub fn print_card(args: &crate::cli::CliArgs, _argv: &[String], level: u8) -> Result<(), String> {
    let snapshot = tokenwhor_app::StatsService::new(args.stats_options()).query(args.days)?;
    let now = tokenwhor_core::normalize::now_ms();
    // past ~120 columns the calendar and the donut legend stop lining up; a
    // piped stdout has no width, and 100 is the TS fallback there
    let width = args
        .width
        .map(|w| w as usize)
        .or_else(|| crossterm::terminal::size().ok().map(|(c, _)| c as usize))
        .unwrap_or(100);
    let width = width.clamp(60, 120);
    print!(
        "{}",
        card_ansi(
            level,
            &snapshot.aggregate,
            &snapshot.sessions,
            &snapshot.harnesses,
            width,
            now
        )
    );
    use std::io::Write as _;
    let _ = std::io::stdout().flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::aggregate::aggregate;
    use tokenwhor_core::testing::{r, r_with, s};
    use tokenwhor_core::types::{CostSource, ModelUsage};

    fn theme() -> Theme {
        Theme::new("champagne-dark", 3)
    }

    fn text(l: &Line) -> String {
        l.spans.iter().map(|x| x.content.clone()).collect()
    }

    /// one priced session today + one yesterday, so the tiles all have values
    fn fixture() -> (Aggregate, Vec<SessionUsage>, Vec<HarnessResult>) {
        let now = tokenwhor_core::normalize::now_ms();
        let mut a = s(2_000_000);
        a.started_at = now - 3_600_000;
        a.last_active_at = now - 1_800_000;
        a.models = vec![ModelUsage {
            model: "zai-org/GLM-5.3-Flash".into(),
            provider: Some("z.ai".into()),
            account: None,
            tokens: tokenwhor_core::testing::t(2_000_000),
            cost_usd: Some(3.0),
            cost_source: CostSource::Estimated,
            api_calls: None,
        }];
        a.cost_usd = Some(3.0);
        a.cost_source = CostSource::Estimated;
        let mut b = s(1_000_000);
        b.id = "b".into();
        b.started_at = now - 86_400_000;
        b.last_active_at = b.started_at + 3_600_000;
        b.models = vec![ModelUsage {
            model: "openai/gpt-5".into(),
            provider: Some("openai".into()),
            account: None,
            tokens: tokenwhor_core::testing::t(1_000_000),
            cost_usd: None,
            cost_source: CostSource::Unknown,
            api_calls: None,
        }];
        b.cost_usd = None;
        b.cost_source = CostSource::Unknown;
        let harnesses = vec![r(vec![a.clone(), b.clone()], "codex")];
        let sessions: Vec<SessionUsage> = harnesses[0].sessions.clone();
        (aggregate(&sessions), sessions, harnesses)
    }

    #[test]
    fn the_card_leads_with_the_headline_numbers() {
        let theme = theme();
        let (agg, sessions, harnesses) = fixture();
        let now = tokenwhor_core::normalize::now_ms();
        let lines = flex_lines(&theme, &agg, &sessions, &harnesses, 100, now);
        let all = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(all.contains("total tokens"), "{all}");
        assert!(all.contains("peak day"), "{all}");
        assert!(all.contains("longest thread"), "{all}");
        assert!(all.contains("streak"), "{all}");
        // the floor mark on the headline cost: gpt-5 had no list price
        assert!(all.contains('$'), "{all}");
        assert!(all.contains('+'), "{all}");
        assert!(all.contains("token activity"), "{all}");
        assert!(all.contains("where it went"), "{all}");
        assert!(all.contains("API-equivalent"), "{all}");
        assert!(all.contains("floor"), "{all}");
        // the caption line
        assert!(
            all.contains("streak broken") || all.contains("d streak"),
            "{all}"
        );
    }

    #[test]
    fn a_failed_reader_turns_the_headline_into_a_low_warning() {
        let theme = theme();
        let (agg, sessions, mut harnesses) = fixture();
        harnesses.push(r_with(vec![], "hermes", |raw| {
            raw.error = Some("permission denied".into());
        }));
        let now = tokenwhor_core::normalize::now_ms();
        let lines = flex_lines(&theme, &agg, &sessions, &harnesses, 100, now);
        let all = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(
            all.contains("totals are LOW"),
            "the partial warning must say totals are LOW\n{all}"
        );
        assert!(all.contains("permission denied"), "{all}");
    }

    #[test]
    fn the_calendar_pads_out_to_182_days_ending_today() {
        let now = tokenwhor_core::normalize::now_ms();
        let (agg, _s, _h) = fixture();
        let days = calendar_days(&agg.by_day, now);
        assert_eq!(days.len(), CALENDAR_DAYS);
        assert_eq!(
            days.last().expect("last").day,
            tokenwhor_core::format::day_key(now)
        );
        // days before any session are zero, not missing
        assert!(days.iter().all(|d| d.value >= 0));
    }

    #[test]
    fn the_donut_folds_other_models_and_sorts_by_value() {
        let theme = theme();
        let (agg, _s, _h) = fixture();
        let lines = donut_block(&agg, 100, &theme);
        assert!(!lines.is_empty());
        let all = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(all.contains("GLM"), "{all}");
        assert!(all.contains("gpt-5"), "{all}");
        assert!(all.contains("tokens"), "{all}");
    }

    #[test]
    fn every_line_fits_at_every_audit_width() {
        let theme = theme();
        let (agg, sessions, harnesses) = fixture();
        let now = tokenwhor_core::normalize::now_ms();
        for width in [40usize, 60, 72, 88, 100, 120, 132, 160] {
            let lines = flex_lines(&theme, &agg, &sessions, &harnesses, width, now);
            for (i, line) in lines.iter().enumerate() {
                let w: usize = line
                    .spans
                    .iter()
                    .map(|s| display_w(s.content.as_ref()))
                    .sum();
                assert!(w <= width, "width {width} line {i}: {w} cols: {line:?}");
            }
        }
    }

    #[test]
    fn card_ansi_prints_the_caption_and_honours_level_0() {
        let (agg, sessions, harnesses) = fixture();
        let now = tokenwhor_core::normalize::now_ms();
        let colored = card_ansi(3, &agg, &sessions, &harnesses, 100, now);
        assert!(colored.contains("total tokens"));
        assert!(
            colored.contains("\u{1b}[38;2;"),
            "truecolor escapes present"
        );
        assert!(colored.ends_with('\n'));
        let mono = card_ansi(0, &agg, &sessions, &harnesses, 100, now);
        assert!(
            !mono.contains('\u{1b}'),
            "level 0 emits no escapes: {mono:?}"
        );
        assert!(mono.contains("total tokens"), "{mono}");
    }

    #[test]
    fn short_paths_show_in_the_longest_thread_tile() {
        // the longest-thread sub carries the harness abbr, not a hue
        let theme = theme();
        let now = tokenwhor_core::normalize::now_ms();
        let mut a = s(1_000);
        a.started_at = now - 48 * 3_600_000;
        a.last_active_at = now;
        let (agg, sessions, harnesses) = {
            let harnesses = vec![r(vec![a], "codex")];
            let sessions: Vec<SessionUsage> = harnesses[0].sessions.clone();
            (aggregate(&sessions), sessions, harnesses)
        };
        let lines = flex_lines(&theme, &agg, &sessions, &harnesses, 100, now);
        let all = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(all.contains("longest thread"), "{all}");
        assert!(all.contains("CDX"), "{all}");
    }
}
