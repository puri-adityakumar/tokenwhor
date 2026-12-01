//! Recent sessions with explicit cost and attribution labels.

use ratatui::text::{Line, Span};

use tokenwhor_core::format::{fit, fmt_date, fmt_tokens, pad_end_to, project_name};
use tokenwhor_core::types::{AccountSource, CostSource, SessionUsage, total_tokens};

use super::charts::fmt_short;
use super::{FLOOR_NOTE, Sort, display_w, failed_line, pricing_note, section_title};
use crate::stats::{cost_basis, cost_text};
use crate::tui::identity::{harness_glyph, provider_label, short_model};
use crate::tui::theme::{Role, Theme};

const PAGE: usize = 16;

fn active_at(s: &SessionUsage) -> i64 {
    if s.last_active_at != 0 {
        s.last_active_at
    } else {
        s.started_at
    }
}

fn attribution_label<T: Copy + PartialEq>(
    values: impl Iterator<Item = Option<T>>,
    label: impl Fn(T) -> String,
) -> String {
    let mut known = None;
    let mut multiple = false;
    let mut missing = false;
    for value in values {
        match value {
            Some(value) => multiple |= *known.get_or_insert(value) != value,
            None => missing = true,
        }
    }
    match (known, multiple, missing) {
        (None, _, _) => "Missing".into(),
        (Some(_), true, true) => "Multiple + missing".into(),
        (Some(_), true, false) => "Multiple".into(),
        (Some(_), false, true) => "Partial".into(),
        (Some(value), false, false) => label(value),
    }
}

fn attribution_line(s: &SessionUsage, width: usize, theme: &Theme) -> Line<'static> {
    let mut parts = s
        .models
        .iter()
        .filter(|m| total_tokens(&m.tokens) > 0)
        .peekable();
    let provider = attribution_label(
        parts
            .clone()
            .map(|m| m.provider.as_deref().filter(|p| !p.is_empty())),
        provider_label,
    );
    let session_account = s.account.as_ref().filter(|a| !a.id.is_empty());
    let fallback = parts.peek().is_none().then_some(session_account);
    let accounts = parts
        .map(|m| {
            m.account
                .as_ref()
                .filter(|a| !a.id.is_empty())
                .or(session_account)
        })
        .chain(fallback);
    let all_mapped = accounts
        .clone()
        .all(|a| a.is_some_and(|a| a.source == AccountSource::Mapped));
    let account = attribution_label(accounts.map(|a| a.map(|a| a.id.as_str())), |id| {
        if all_mapped {
            format!("{id} (mapped)")
        } else {
            id.into()
        }
    });
    let provider = fit(&provider, (width.saturating_sub(22) / 2).max(1));
    let account = fit(&account, width.saturating_sub(22 + display_w(&provider)));
    Line::styled(
        format!("  Provider {provider} · Account {account}"),
        theme.style(Role::Muted),
    )
}

/// Sort and filter sessions before fitting a page into the terminal body.
pub fn sessions_lines(
    theme: &Theme,
    sessions: &[SessionUsage],
    failed: usize,
    viewport: (usize, usize),
    scroll: usize,
    filter: &str,
    sort: Sort,
) -> Vec<Line<'static>> {
    let (width, height) = viewport;
    let mut out = Vec::new();

    let show_model = width >= 72;
    let date_w = 11;
    let harness_w = if width >= 48 { 11 } else { 6 };
    let tokens_w = 7;
    let cost_w = 10;
    let basis_w = 10;
    let avail = width.saturating_sub(date_w + harness_w + tokens_w + cost_w + basis_w);
    let model_w = if show_model {
        (avail / 2).clamp(11, 22)
    } else {
        0
    };
    let session_w = avail.saturating_sub(model_w);
    let cell = |text: &str, w: usize, role| {
        Span::styled(
            pad_end_to(&fit(text, w.saturating_sub(1)), w),
            theme.style(role),
        )
    };

    let needle = filter.to_lowercase();
    let mut rows: Vec<_> = sessions
        .iter()
        .filter(|s| {
            needle.is_empty()
                || s.name.to_lowercase().contains(&needle)
                || s.model.to_lowercase().contains(&needle)
                || s.project.to_lowercase().contains(&needle)
                || s.harness.as_str().contains(&needle)
        })
        .collect();
    rows.sort_by(|a, b| match sort {
        Sort::Tokens => total_tokens(&b.tokens).cmp(&total_tokens(&a.tokens)),
        Sort::Cost => {
            let bc = b.cost_usd.filter(|c| c.is_finite());
            let ac = a.cost_usd.filter(|c| c.is_finite());
            bc.partial_cmp(&ac).unwrap_or(std::cmp::Ordering::Equal)
        }
        Sort::Recent | Sort::Name => active_at(b).cmp(&active_at(a)),
    });

    let sort_label = match sort {
        Sort::Recent | Sort::Name => "recent",
        Sort::Tokens => "tokens",
        Sort::Cost => "cost",
    };
    let mut right = format!("sorted by {sort_label} · j/k scroll");
    if !filter.is_empty() {
        right.push_str(&format!(" · filter “{filter}”"));
    }
    out.push(section_title(
        &format!("sessions ({})", rows.len()),
        Some(&right),
        width,
        Role::Accent,
        theme,
    ));
    if failed > 0 {
        out.push(failed_line(failed, theme));
    }

    if rows.is_empty() {
        out.push(Line::styled(
            fit(
                if sessions.is_empty() {
                    "no sessions in this range"
                } else {
                    "no sessions match the filter · esc clears"
                },
                width,
            ),
            theme.style(Role::Dim),
        ));
        return out;
    }

    out.push(pricing_note(theme, width));
    out.push(Line::styled(fit(FLOOR_NOTE, width), theme.style(Role::Dim)));
    out.push(Line::from(
        [
            ("date", date_w),
            ("harness", harness_w),
            ("session", session_w),
            ("model", model_w),
            ("tokens", tokens_w),
            ("cost", cost_w),
            ("basis", basis_w),
        ]
        .into_iter()
        .filter(|(_, w)| *w > 0)
        .map(|(h, w)| cell(h, w, Role::Muted))
        .collect::<Vec<_>>(),
    ));

    let page_size = (height.saturating_sub(out.len() + 1) / 2).clamp(1, PAGE);
    let top = scroll.min(rows.len().saturating_sub(page_size));
    let end = (top + page_size).min(rows.len());
    for &s in &rows[top..end] {
        let harness = if harness_w > 6 {
            s.harness.as_str().to_owned()
        } else {
            harness_glyph(&s.harness)
        };
        let title = if s.name.is_empty() {
            project_name(&s.project)
        } else {
            s.name.clone()
        };
        let mut spans = vec![
            cell(&fmt_date(active_at(s)), date_w, Role::Dim),
            cell(&harness, harness_w, Role::Fg),
            cell(&title, session_w, Role::Fg),
        ];
        if show_model {
            spans.push(cell(&short_model(&s.model), model_w, Role::Muted));
        }
        let floor = s.cost_source != CostSource::Reported
            && s.models
                .iter()
                .any(|m| total_tokens(&m.tokens) > 0 && m.cost_usd.is_none());
        spans.extend([
            cell(&fmt_short(total_tokens(&s.tokens)), tokens_w, Role::Fg),
            cell(&cost_text(s.cost_usd, floor), cost_w, Role::Fg),
            cell(cost_basis(s.cost_source, s.cost_usd), basis_w, Role::Fg),
        ]);
        out.push(Line::from(spans));
        out.push(attribution_line(s, width, theme));
    }

    if rows.len() > page_size {
        let filtered: i64 = rows.iter().map(|s| total_tokens(&s.tokens)).sum();
        out.push(Line::styled(
            fit(
                &format!(
                    "showing {}–{} of {} · {} filtered",
                    top + 1,
                    end,
                    rows.len(),
                    fmt_tokens(filtered as f64)
                ),
                width,
            ),
            theme.style(Role::Dim),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::testing::{r, s};
    use tokenwhor_core::types::HarnessId;

    fn theme() -> Theme {
        Theme::new("champagne-dark", 3)
    }

    fn sessions_fixture() -> Vec<SessionUsage> {
        // three sessions with distinct recency, size and cost
        let base = 1_760_000_000_000i64;
        let mut a = s(1_000_000);
        a.id = "a".into();
        a.name = "alpha thread".into();
        a.started_at = base;
        a.last_active_at = base + 3_600_000;
        let mut b = s(5_000_000);
        b.id = "b".into();
        b.name = "big thread".into();
        b.harness = HarnessId::new("claude");
        b.started_at = base - 86_400_000;
        b.last_active_at = base + 86_400_000; // the NEWEST
        b.cost_usd = Some(9.0);
        b.cost_source = tokenwhor_core::types::CostSource::Estimated;
        let mut c = s(10_000);
        c.id = "c".into();
        c.name = "tiny".into();
        c.harness = HarnessId::new("goose");
        c.started_at = base - 3_600_000;
        c.last_active_at = base + 60_000; // middle
        c.cost_usd = Some(0.01);
        vec![a, b, c]
    }

    fn text(l: &Line) -> String {
        l.spans.iter().map(|x| x.content.clone()).collect()
    }

    #[test]
    fn rows_are_newest_first_by_default() {
        let theme = theme();
        let lines = sessions_lines(
            &theme,
            &sessions_fixture(),
            0,
            (100, 40),
            0,
            "",
            Sort::Recent,
        );
        let rows: Vec<String> = lines
            .iter()
            .filter(|l| text(l).contains("thread") || text(l).contains("tiny"))
            .map(text)
            .collect();
        assert_eq!(rows.len(), 3, "{rows:?}");
        // recency: b (+1d) is newest, then a (+1h), then c (+1m)
        assert!(rows[0].contains("big thread"), "{rows:?}");
        assert!(rows[1].contains("alpha thread"), "{rows:?}");
        assert!(rows[2].contains("tiny"), "{rows:?}");
    }

    #[test]
    fn tokens_sort_puts_the_big_session_first() {
        let theme = theme();
        let lines = sessions_lines(
            &theme,
            &sessions_fixture(),
            0,
            (100, 40),
            0,
            "",
            Sort::Tokens,
        );
        let first_row = lines
            .iter()
            .map(text)
            .find(|t| t.contains("thread"))
            .unwrap();
        assert!(first_row.contains("big thread"), "{first_row}");
    }

    #[test]
    fn cost_sort_puts_the_expensive_session_first() {
        let theme = theme();
        let lines = sessions_lines(&theme, &sessions_fixture(), 0, (100, 40), 0, "", Sort::Cost);
        let first_row = lines
            .iter()
            .map(text)
            .find(|t| t.contains("thread"))
            .unwrap();
        assert!(first_row.contains("big thread"), "{first_row}");
    }

    #[test]
    fn filter_narrows_across_name_model_project_and_harness() {
        let theme = theme();
        let lines = sessions_lines(
            &theme,
            &sessions_fixture(),
            0,
            (100, 40),
            0,
            "tiny",
            Sort::Recent,
        );
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|s| s.content.contains("sessions (1)"))
        );
        // harness id matches too
        let lines = sessions_lines(
            &theme,
            &sessions_fixture(),
            0,
            (100, 40),
            0,
            "goose",
            Sort::Recent,
        );
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|s| s.content.contains("sessions (1)"))
        );
    }

    #[test]
    fn a_scroll_past_the_end_clamps_against_the_filtered_rows() {
        let theme = theme();
        let sessions = sessions_fixture();
        for scroll in [0usize, 4, 100, usize::MAX / 2] {
            let lines = sessions_lines(&theme, &sessions, 0, (100, 40), scroll, "", Sort::Recent);
            let rows = lines
                .iter()
                .filter(|l| text(l).contains("thread") || text(l).contains("tiny"))
                .count();
            assert_eq!(rows, 3, "scroll {scroll}");
        }
    }

    #[test]
    fn the_showing_line_appears_only_when_the_list_overflows_the_page() {
        let theme = theme();
        // 20 sessions > 16 per page
        let many: Vec<SessionUsage> = (0..20)
            .map(|i| {
                let mut one = s(1_000 + i);
                one.id = format!("s{i}");
                one.name = format!("thread {i}");
                one.started_at = 1_760_000_000_000 + i;
                one.last_active_at = one.started_at + 60_000;
                one
            })
            .collect();
        let lines = sessions_lines(&theme, &many, 0, (100, 40), 0, "", Sort::Recent);
        let all = lines.iter().map(text).collect::<Vec<_>>().join("\n");
        assert!(all.contains("showing 1\u{2013}16 of 20"), "{all}");
        assert!(all.contains("filtered"), "{all}");
        // three sessions: no showing line
        let few = sessions_lines(
            &theme,
            &sessions_fixture(),
            0,
            (100, 40),
            0,
            "",
            Sort::Recent,
        );
        assert!(!few.iter().any(|l| text(l).contains("showing")));
    }

    #[test]
    fn the_model_column_degrades_below_72_and_harness_below_48() {
        let theme = theme();
        let sessions = sessions_fixture();
        let wide = sessions_lines(&theme, &sessions, 0, (100, 40), 0, "", Sort::Recent);
        assert!(text(&wide[3]).contains("model"));
        let mid = sessions_lines(&theme, &sessions, 0, (71, 40), 0, "", Sort::Recent);
        assert!(!text(&mid[3]).contains("model"));
        let narrow = sessions_lines(&theme, &sessions, 0, (47, 40), 0, "", Sort::Recent);
        assert!(text(&narrow[3]).contains("date"));
        // every line still fits its width (60 is the app's own floor; below it
        // the TS column floors overflow by design and the app refuses to render)
        for width in [47usize, 60, 71, 72, 100, 132] {
            for line in sessions_lines(&theme, &sessions, 0, (width, 40), 0, "", Sort::Recent) {
                let w: usize = line
                    .spans
                    .iter()
                    .map(|s| display_w(s.content.as_ref()))
                    .sum();
                assert!(w <= width, "width {width}: {w} cols: {line:?}");
            }
        }
    }

    #[test]
    fn the_failed_caveat_rides_on_this_view() {
        let theme = theme();
        let lines = sessions_lines(
            &theme,
            &sessions_fixture(),
            1,
            (100, 40),
            0,
            "",
            Sort::Recent,
        );
        assert!(lines.iter().any(|l| text(l).contains("totals are LOW")));
    }

    #[test]
    fn an_empty_range_says_so_instead_of_rendering_a_bare_header() {
        let theme = theme();
        let lines = sessions_lines(&theme, &[], 0, (100, 40), 0, "", Sort::Recent);
        assert!(
            lines
                .iter()
                .any(|l| text(l).contains("no sessions in this range"))
        );
        let filtered = sessions_lines(
            &theme,
            &sessions_fixture(),
            0,
            (100, 40),
            0,
            "zzz",
            Sort::Recent,
        );
        assert!(
            filtered
                .iter()
                .any(|l| text(l).contains("no sessions match"))
        );
    }

    #[test]
    fn the_full_aggregate_fixture_renders_with_harness_results() {
        // the shape the app actually passes: normalized results
        let theme = theme();
        let sessions = [r(sessions_fixture(), "codex")];
        let all: Vec<SessionUsage> = sessions[0].sessions.clone();
        for width in [60usize, 100, 132] {
            let lines = sessions_lines(&theme, &all, 0, (width, 40), 0, "", Sort::Recent);
            assert!(!lines.is_empty());
        }
    }
}
