//! The projects view — the ratatui port of `ProjectsView.tsx`: one share-meter
//! row per working directory, biggest first, with the sessions count and cost
//! as the declared right field.
//!
//! The TS coloured rows with a 6-colour palette indexed by rank; the redesign
//! ramps one hue over the rows actually drawn (`Role::Rank`) — identity stays
//! the label, which is the full path fitted to the label column.

use ratatui::text::{Line, Span};

use tokenwhor_core::aggregate::Aggregate;
use tokenwhor_core::format::{fit, fmt_cost, fmt_tokens};

use super::charts::{fmt_short, share_meter, short_path};
use super::{failed_line, section_title};
use crate::tui::theme::{Role, Theme};

/// rows per page (TS `PAGE`)
pub const PAGE: usize = 18;

/// build the projects view for `width` display columns. `scroll` is the page
/// offset (clamped against the FILTERED rows), `filter` the applied `/`
/// filter (substring on the project path).
pub fn projects_lines(
    theme: &Theme,
    agg: &Aggregate,
    failed: usize,
    width: usize,
    scroll: usize,
    filter: &str,
) -> Vec<Line<'static>> {
    let mut out: Vec<Line> = Vec::new();

    let needle = filter.to_lowercase();
    let mut rows: Vec<&tokenwhor_core::aggregate::ProjectTotal> = agg
        .by_project
        .iter()
        .filter(|p| needle.is_empty() || p.project.to_lowercase().contains(&needle))
        .collect();
    rows.sort_by(|a, b| {
        b.tokens
            .cmp(&a.tokens)
            .then_with(|| a.project.cmp(&b.project))
    });

    let mut right = format!("{} sessions \u{b7} j/k scroll", agg.session_count);
    if !filter.is_empty() {
        right.push_str(&format!(" \u{b7} filter \u{201c}{filter}\u{201d}"));
    }
    out.push(section_title(
        &format!("projects ({})", rows.len()),
        Some(&right),
        width,
        Role::Accent,
        theme,
    ));
    if failed > 0 {
        out.push(failed_line(failed, theme));
    }

    if rows.is_empty() {
        out.push(Line::from(Span::styled(
            fit(
                if agg.by_project.is_empty() {
                    "no project paths recorded in this range"
                } else {
                    "no projects match the filter \u{b7} esc clears"
                },
                width,
            ),
            theme.style(Role::Dim),
        )));
        return out;
    }

    let inner = 40.max(width.saturating_sub(2));
    // reserve room for " 134M · $15.69 · 12s" plus a usable bar
    let label_w = if inner >= 100 {
        28
    } else if inner >= 76 {
        22
    } else {
        16
    };
    let right_w = 24;

    // clamp against the FILTERED rows: `G` sets the scroll past the end and a
    // filter shrinks the list under the cursor — both rendered an empty page
    let top = scroll.min(rows.len().saturating_sub(PAGE));
    let page = &rows[top..(top + PAGE).min(rows.len())];
    let max = rows[0].tokens.max(1);

    for p in page.iter() {
        // STABLE colour, indexed by rank in the FULL list — colour encoded row
        // position once, and scrolling repainted every bar
        let rank = rows
            .iter()
            .position(|r| r.project == p.project)
            .unwrap_or(0);
        let right_text = format!(
            " {} \u{b7} {} \u{b7} {}s",
            fmt_tokens(p.tokens as f64),
            fmt_cost(p.cost_usd),
            p.sessions
        );
        out.push(share_meter(
            &short_path(&p.project),
            p.tokens,
            max,
            inner.saturating_sub(2),
            Role::Rank(rank, rows.len()),
            Some((&right_text, right_w)),
            label_w,
            5,
            theme,
        ));
    }

    if rows.len() > PAGE {
        out.push(Line::from(Span::styled(
            format!(
                "showing {}\u{2013}{} of {}",
                top + 1,
                (top + PAGE).min(rows.len()),
                rows.len()
            ),
            theme.style(Role::Dim),
        )));
    }
    out.push(Line::from(Span::styled(
        fit(
            &format!(
                "top: {} ({}) \u{b7} {} projects{}",
                short_path(&rows[0].project),
                fmt_short(rows[0].tokens),
                rows.len(),
                if filter.is_empty() {
                    String::new()
                } else {
                    format!(" \u{b7} filter \u{201c}{filter}\u{201d}")
                }
            ),
            width,
        ),
        theme.style(Role::Dim),
    )));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::aggregate::aggregate;
    use tokenwhor_core::format::display_width;
    use tokenwhor_core::testing::s;
    use tokenwhor_core::types::SessionUsage;

    fn theme() -> Theme {
        Theme::new("champagne-dark", 3)
    }

    fn agg_fixture() -> Aggregate {
        use tokenwhor_core::types::CostSource;
        let mut a = s(4_000_000);
        a.project = "/home/ada/Projects/alpha".into();
        a.cost_usd = Some(12.5);
        a.cost_source = CostSource::Estimated;
        let mut b = s(2_000_000);
        b.id = "b".into();
        b.project = "/home/ada/Projects/beta".into();
        b.cost_usd = Some(3.0);
        b.cost_source = CostSource::Estimated;
        let mut c = s(1_000);
        c.id = "c".into();
        c.project = "/home/ada/Projects/gamma".into();
        c.cost_usd = Some(0.01);
        c.cost_source = CostSource::Estimated;
        aggregate(&[a, b, c])
    }

    fn text(l: &Line) -> String {
        l.spans.iter().map(|x| x.content.clone()).collect()
    }

    fn width_of(l: &Line) -> usize {
        l.spans
            .iter()
            .map(|s| display_width(s.content.as_ref()))
            .sum()
    }

    #[test]
    fn rows_are_biggest_first_with_a_meter_and_right_field() {
        let theme = theme();
        let agg = agg_fixture();
        // wide enough for the full project label (label_w 28 at inner >= 100)
        let lines = projects_lines(&theme, &agg, 0, 132, 0, "");
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|s| s.content.contains("projects (3)"))
        );
        // meter rows carry a percentage; the "top:" footer does not
        let meters: Vec<String> = lines
            .iter()
            .skip(1)
            .map(text)
            .filter(|t| t.contains('%'))
            .collect();
        assert_eq!(meters.len(), 3, "{meters:?}");
        assert!(meters[0].contains("alpha"), "{meters:?}");
        assert!(meters[0].contains("100%"), "{meters:?}");
        assert!(meters[0].contains("$12.50"), "{meters:?}");
        assert!(meters[0].contains("1s"), "{meters:?}");
        assert!(meters[2].contains("gamma"), "{meters:?}");
        // and a narrow terminal still lays the rows out, label ellipsized
        let narrow = projects_lines(&theme, &agg, 0, 100, 0, "");
        let meters: Vec<String> = narrow
            .iter()
            .skip(1)
            .map(text)
            .filter(|t| t.contains('%'))
            .collect();
        assert_eq!(meters.len(), 3, "{meters:?}");
    }

    #[test]
    fn the_home_prefix_collapses_to_a_tilde() {
        let theme = theme();
        let home = std::env::var("HOME").unwrap_or_default();
        if home.is_empty() {
            return; // no HOME in this environment: nothing to assert
        }
        let mut a = s(4_000_000);
        a.project = format!("{home}/work/alpha");
        let agg = aggregate(&[a]);
        let lines = projects_lines(&theme, &agg, 0, 100, 0, "");
        assert!(lines.iter().any(|l| text(l).contains("~/work/alpha")));
    }

    #[test]
    fn filter_narrows_and_the_bottom_line_reports_it() {
        let theme = theme();
        let agg = agg_fixture();
        let lines = projects_lines(&theme, &agg, 0, 100, 0, "bet");
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|s| s.content.contains("projects (1)"))
        );
        let bottom = text(lines.last().expect("bottom line"));
        assert!(bottom.contains("top:"), "{bottom}");
        assert!(bottom.contains("filter"), "{bottom}");
    }

    #[test]
    fn a_scroll_past_the_end_clamps_against_the_filtered_rows() {
        let theme = theme();
        let agg = agg_fixture();
        for scroll in [0usize, 9, 200, usize::MAX / 2] {
            let lines = projects_lines(&theme, &agg, 0, 100, scroll, "");
            let rows = lines.iter().filter(|l| text(l).contains('%')).count();
            assert_eq!(rows, 3, "scroll {scroll}");
        }
    }

    #[test]
    fn every_line_fits_at_every_audit_width() {
        let theme = theme();
        let agg = agg_fixture();
        for width in [40usize, 60, 76, 88, 100, 132, 160] {
            for line in projects_lines(&theme, &agg, 0, width, 0, "") {
                let w: usize = width_of(&line);
                assert!(w <= width, "width {width}: {w} cols: {line:?}");
            }
        }
    }

    #[test]
    fn the_failed_caveat_rides_on_this_view() {
        let theme = theme();
        let agg = agg_fixture();
        let lines = projects_lines(&theme, &agg, 3, 100, 0, "");
        assert!(lines.iter().any(|l| text(l).contains("totals are LOW")));
    }

    #[test]
    fn an_empty_aggregate_says_so() {
        let theme = theme();
        let empty: Vec<SessionUsage> = vec![];
        let agg = aggregate(&empty);
        let lines = projects_lines(&theme, &agg, 0, 100, 0, "");
        assert!(lines.iter().any(|l| text(l).contains("no project paths")));
    }
}
