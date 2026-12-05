//! The chrome around the views: sidebar, status bar, footer, compact header,
//! the help overlay, the widen-me screen, the scanning screen and the honest
//! placeholders for views that land in later P6 slices.
//!
//! Ports of `Sidebar.tsx`, `StatusBar.tsx`, `Footer.tsx`, `Logo.tsx`,
//! `HelpOverlay.tsx` and the layout halves of `App.tsx`.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use tokenwhor_core::aggregate::Aggregate;
use tokenwhor_core::format::{fit, pad_end_to};
use tokenwhor_core::types::HarnessResult;

use super::display_w;
use crate::tui::footer::{self, Hint};
use crate::tui::shell::{SIDEBAR_INNER, StatusInput, StatusLayout, Tone};
use crate::tui::tabs::{TABS, tab_blurb, tab_glyph, tab_label};
use crate::tui::theme::{Role, Theme};

/// the app version, as the status bar and sidebar print it
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// bold text in a role's colour
fn bold(text: impl Into<String>, theme: &Theme, role: Role) -> Span<'static> {
    Span::styled(text.into(), theme.style(role).add_modifier(Modifier::BOLD))
}

/// The stepped mark and wordmark fit on a single terminal row.
fn wordmark(theme: &Theme) -> Vec<Span<'static>> {
    vec![
        Span::styled("⡩⠋ ", super::dashboard::ink_style(theme, 0)),
        bold("tokenwhor", theme, Role::Fg),
    ]
}

/// the monogram fallback (pixel font lands later — `BigNumber.tsx:47`)
fn monogram(theme: &Theme) -> Vec<Span<'static>> {
    vec![
        Span::styled(
            "T",
            Style::new()
                .fg(theme.color(Role::AccentSoft))
                .add_modifier(Modifier::BOLD),
        ),
        bold("W", theme, Role::Accent),
    ]
}

/// Navigation and reader failures in the wide layout.
pub fn sidebar_lines(
    theme: &Theme,
    tab: &str,
    failed: usize,
    live_only: bool,
    profile: Option<&str>,
) -> Vec<Line<'static>> {
    let w = SIDEBAR_INNER;
    let mut out = vec![Line::from(wordmark(theme)), Line::default()];
    for (i, t) in TABS.iter().enumerate() {
        let text = format!(" {} {}", i + 1, tab_label(t));
        if *t == tab {
            let style = theme.style(Role::Accent).add_modifier(Modifier::BOLD);
            out.push(Line::from(vec![
                Span::styled(pad_end_to(&text, w - 2), style),
                Span::styled("░▒", style),
            ]));
        } else {
            let role = if *t == "health" && failed > 0 {
                Role::Warn
            } else {
                Role::Muted
            };
            out.push(Line::styled(pad_end_to(&text, w), theme.style(role)));
        }
    }
    out.push(Line::default());
    out.push(Line::styled(
        if live_only {
            " Live scan"
        } else {
            " Local SQLite"
        },
        theme.style(Role::Muted),
    ));
    if let Some(label) = profile {
        out.push(Line::styled(fit(label, w), theme.style(Role::Muted)));
        out.push(Line::styled(" F2 Settings", theme.style(Role::Dim)));
    }
    if failed > 0 {
        out.push(Line::default());
        out.push(Line::styled(
            format!(
                "{failed} reader{}",
                if failed == 1 { " failed" } else { "s failed" }
            ),
            theme.style(Role::Warn),
        ));
    }
    out
}

/// The bottom bar of the wide layout as one Line: which view you are on, the
/// keys that work there, and the caveats that must be on screen whatever the
/// view (StatusBar.tsx).
pub fn status_bar_line(layout: &StatusLayout, width: usize, theme: &Theme) -> Line<'static> {
    let solid = theme.has_backgrounds();
    let mut spans: Vec<Span> = Vec::new();
    let badge_style = if solid {
        theme
            .on(Role::OnAccent, Role::Accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::new().add_modifier(Modifier::REVERSED)
    };
    spans.push(Span::styled(format!(" {} ", layout.mode), badge_style));
    for (i, (key, label)) in layout.hints.iter().enumerate() {
        spans.push(Span::raw(if i == 0 { " " } else { "  " }));
        spans.push(bold(key.clone(), theme, Role::Fg));
        spans.push(Span::styled(format!(" {label}"), theme.style(Role::Muted)));
    }
    let tone_color = |tone: Tone| match tone {
        Tone::Warn => theme.style(Role::Warn),
        Tone::Live => theme.style(Role::Accent),
        Tone::Dim => theme.style(Role::Muted),
    };
    let right_w: usize = layout
        .right
        .iter()
        .map(|s| display_w(&s.text))
        .sum::<usize>()
        + display_w(" \u{2502} ") * layout.right.len().saturating_sub(1);
    let left_w: usize = spans.iter().map(|s| display_w(s.content.as_ref())).sum();
    if !layout.right.is_empty() && left_w + right_w <= width {
        let pad = width.saturating_sub(left_w + right_w);
        spans.push(Span::raw(" ".repeat(pad)));
        for (i, s) in layout.right.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(" \u{2502} ", theme.style(Role::Border)));
            }
            spans.push(Span::styled(s.text.clone(), tone_color(s.tone)));
        }
    }
    Line::from(spans)
}

/// the compact-layout footer as one Line: hints left, decorative status right
/// (Footer.tsx). The layout itself is [`footer::footer_at`].
pub fn footer_line(layout: &footer::FooterLayout, width: usize, theme: &Theme) -> Line<'static> {
    let mut spans = vec![Span::styled(layout.hints.clone(), theme.style(Role::Dim))];
    if !layout.status.is_empty() {
        let status_w = display_w(&layout.status) + 1;
        if status_w + display_w(&layout.hints) <= width {
            spans.push(Span::raw(
                " ".repeat(width.saturating_sub(status_w + display_w(&layout.hints))),
            ));
            spans.push(Span::styled(
                format!(" {}", layout.status),
                theme.style(Role::Dim),
            ));
        }
    }
    Line::from(spans)
}

/// Identity, range, and watch state in the compact layout.
pub fn compact_header(
    theme: &Theme,
    range_label: &str,
    watching: bool,
    failed: usize,
) -> Line<'static> {
    let mut spans = wordmark(theme);
    spans.push(Span::styled(
        format!("  {range_label}"),
        theme.style(Role::Muted),
    ));
    if watching {
        spans.push(Span::styled(" · live", theme.style(Role::Accent)));
    }
    if failed > 0 {
        spans.push(Span::styled(
            format!(" · {failed} reader failures"),
            theme.style(Role::Warn),
        ));
    }
    Line::from(spans)
}

/// `?` — the full key reference (HelpOverlay.tsx), drawn as a bordered panel
pub fn help_lines(width: usize, theme: &Theme) -> Vec<Line<'static>> {
    const KEYS: [(&str, &str); 22] = [
        (
            "1-9 / tab / [ ]",
            "switch view ([ ] picks the graph inside graphs)",
        ),
        ("[ ]", "graphs: previous / next plot"),
        ("m / x", "graphs: cycle metric / token source"),
        ("v", "graphs: toggle extended charts"),
        ("p", "cycle blend / Bayer / radial"),
        ("c", "Flex: copy the weekly summary"),
        ("⏎ (harnesses)", "open the selected harness's graph"),
        ("\u{2190} \u{2192}", "graphs: move the day cursor"),
        ("\u{23ce}", "overview: open the harness list"),
        (
            "j / k / \u{2191}\u{2193}",
            "select a harness or scroll the current list",
        ),
        ("g / G", "jump to top / bottom"),
        ("f", "cycle range: 7d / 30d / all"),
        ("s", "cycle sort: recent / tokens / cost"),
        ("/", "filter (esc clears)"),
        ("r", "re-scan harnesses"),
        ("w", "toggle watch (30s auto-refresh)"),
        ("a", "toggle all / active-only harnesses"),
        ("t", "cycle theme: champagne / braun, dark / light"),
        ("F2", "device settings and setup"),
        ("d", "this / all devices when connected"),
        ("?", "close this help"),
        ("q / ctrl+c", "quit"),
    ];
    let desc_w = KEYS
        .iter()
        .map(|(_, d)| display_w(d))
        .chain(TABS.iter().map(|t| display_w(tab_blurb(t))))
        .max()
        .unwrap_or(20);
    let w = 28.max((width.saturating_sub(2)).min(12 + desc_w + 4));
    let key_w = 20.min(10.max(w.saturating_sub(desc_w + 4)));
    let inner = w.saturating_sub(2);

    let row = |spans: Vec<Span<'static>>| -> Line<'static> {
        let mut all = vec![Span::styled("\u{2502} ", theme.style(Role::Border))];
        all.extend(spans);
        let used: usize = all.iter().map(|s| display_w(s.content.as_ref())).sum();
        all.push(Span::styled(
            format!(
                "{}{}",
                " ".repeat(inner.saturating_sub(used + 1)),
                "\u{2502}"
            ),
            theme.style(Role::Border),
        ));
        Line::from(all)
    };

    let mut out: Vec<Line> = Vec::new();
    out.push(Line::from(Span::styled(
        format!("\u{256d}{}\u{256e}", "\u{2500}".repeat(w - 2)),
        theme.style(Role::Accent),
    )));
    out.push(row(vec![bold("keys", theme, Role::Accent)]));
    for (k, desc) in KEYS {
        out.push(row(vec![
            Span::styled(pad_end_to(k, key_w), theme.style(Role::Accent)),
            Span::styled(
                fit(desc, inner.saturating_sub(key_w)),
                theme.style(Role::Dim),
            ),
        ]));
    }
    out.push(row(vec![Span::raw("")]));
    for (i, t) in TABS.iter().enumerate() {
        out.push(row(vec![
            Span::styled(
                pad_end_to(&format!("{} {}", i + 1, tab_label(t)), key_w),
                theme.style(Role::Muted),
            ),
            Span::styled(
                fit(tab_blurb(t), inner.saturating_sub(key_w)),
                theme.style(Role::Dim),
            ),
        ]));
    }
    out.push(row(vec![Span::raw("")]));
    out.push(row(vec![Span::styled(
        fit(super::PRICING_NOTE, inner),
        theme.style(Role::Dim),
    )]));
    out.push(Line::from(Span::styled(
        format!("\u{2570}{}\u{256f}", "\u{2500}".repeat(w - 2)),
        theme.style(Role::Accent),
    )));
    out
}

/// below 60 columns the multi-column layouts cannot be made to fit without
/// becoming unreadable: refusing with an explanation beats rendering garbage
/// (App.tsx:141-147)
pub fn widen_lines(width: usize, theme: &Theme) -> Vec<Line<'static>> {
    // every line fits the terminal it is printed on — even 20 columns
    vec![
        Line::from(""),
        Line::from(wordmark(theme)),
        Line::from(Span::styled(
            fit(&format!("terminal is {width} columns wide"), width),
            theme.style(Role::Warn),
        )),
        Line::from(Span::styled(
            fit(
                "tokenwhor-rs needs at least 60. Resize, or use --json.",
                width,
            ),
            theme.style(Role::Dim),
        )),
        Line::from(""),
    ]
}

/// the boot screen while the first scan runs (App.tsx:316-330)
pub fn scanning_lines(theme: &Theme, tick: usize) -> Vec<Line<'static>> {
    const SPIN: [&str; 8] = [
        "\u{28cb}", "\u{28d9}", "\u{28f9}", "\u{28ba}", "\u{28b8}", "\u{28a4}", "\u{2884}",
        "\u{2886}",
    ];
    let mut id_row = monogram(theme);
    id_row.push(Span::raw("  "));
    id_row.extend(wordmark(theme));
    vec![
        Line::from(id_row),
        Line::from(Span::styled(
            format!(
                "{} scanning local harnesses\u{2026}",
                SPIN[tick % SPIN.len()]
            ),
            theme.style(Role::Accent),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "read-only: local files only, nothing leaves this machine",
            theme.style(Role::Dim),
        )),
    ]
}

/// the scan failed before anything could render (App.tsx:304-314)
pub fn scan_error_lines(error: &str, theme: &Theme) -> Vec<Line<'static>> {
    vec![
        Line::from(wordmark(theme)),
        Line::from(Span::styled(
            fit(&format!("scan failed: {error}"), 120),
            theme.style(Role::Danger),
        )),
        Line::from(Span::styled(
            "press r to retry, q to quit",
            theme.style(Role::Dim),
        )),
    ]
}

/// views that land in later P6 slices. The tab, its blurb and its digit all
/// work — the screen is honest about what is not built yet instead of blank.
/// The caveat rides on every view, this one included: a failed reader makes
/// every total LOW, even a placeholder's.
pub fn placeholder_lines(
    tab: &str,
    width: usize,
    failed: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(Span::styled(
            format!("\u{258d} {}", tab_label(tab)),
            theme.style(Role::Accent).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            fit(&format!("  {}", tab_glyph(tab)), width.saturating_sub(2)),
            theme.style(Role::Dim),
        )),
        Line::from(Span::styled(
            fit(&format!("  {}", tab_blurb(tab)), width),
            theme.style(Role::Muted),
        )),
        Line::from(Span::styled(
            fit(
                "  this view is queued for a later slice of the ratatui port; the numbers are already live in `tokenwhor-rs --json`",
                width,
            ),
            theme.style(Role::Dim),
        )),
    ];
    if failed > 0 {
        lines.push(super::failed_line(failed, theme));
    }
    lines
}

/// the tab bar row as one Line (TabBar.tsx): active tab bold accent, the rest
/// dim; a ` ?` marker while help is open, out of the bar's own budget
pub fn tab_bar(
    layout: &crate::tui::tabbar::TabBarLayout,
    active_tab: &str,
    help: bool,
    theme: &Theme,
) -> Line<'static> {
    let mut spans: Vec<Span> = Vec::new();
    if !layout.left.is_empty() {
        spans.push(Span::styled(
            format!("{} ", layout.left),
            theme.style(Role::Dim),
        ));
    }
    let n = layout.shown.len();
    for (i, piece) in layout.shown.iter().enumerate() {
        let active = piece.get(2..) == Some(tab_label(active_tab));
        let style = if active {
            theme.style(Role::Accent).add_modifier(Modifier::BOLD)
        } else {
            theme.style(Role::Dim)
        };
        spans.push(Span::styled(
            format!(
                "{piece}{}",
                if i < n - 1 || !layout.right.is_empty() || help {
                    " "
                } else {
                    ""
                }
            ),
            style,
        ));
    }
    if !layout.right.is_empty() {
        spans.push(Span::styled(layout.right.clone(), theme.style(Role::Dim)));
    }
    if help {
        spans.push(Span::styled(" ?", theme.style(Role::Warn)));
    }
    Line::from(spans)
}

/// the filter row under the tab bar while typing (App.tsx:351-360)
pub fn filter_row(
    typing: bool,
    filter: &str,
    width: usize,
    theme: &Theme,
) -> Option<Line<'static>> {
    if typing {
        return Some(Line::from(vec![
            Span::styled("filter: ", theme.style(Role::Accent)),
            Span::styled(filter.to_string(), theme.style(Role::Fg)),
            Span::styled("\u{258c}", theme.style(Role::Accent)),
            Span::styled(" enter applies \u{b7} esc cancels", theme.style(Role::Dim)),
        ]));
    }
    if filter.is_empty() {
        return None;
    }
    Some(Line::from(Span::styled(
        fit(
            &format!("filter \u{201c}{filter}\u{201d} \u{b7} esc clears"),
            width,
        ),
        theme.style(Role::Dim),
    )))
}

/// status segments for the wide status bar, from the app state.
pub fn status_input<'a>(
    tab: &'a str,
    failed: usize,
    window_label: &'a str,
    watching: bool,
    time: Option<&'a str>,
    active_only: bool,
    source: &'a str,
) -> StatusInput<'a> {
    StatusInput {
        tab,
        failed,
        window_label,
        watching,
        time,
        version: version(),
        active_only,
        source: Some(source),
    }
}

/// the two colours a delta may take, exposed for the header (unused placeholder
/// to keep the delta role types coherent)
pub fn delta_color(role: Role, theme: &Theme) -> Color {
    theme.color(role)
}

/// the total token figure the compact header prints (the range total, not the
/// grand total — App.tsx:335)
pub fn range_tokens(agg: &Aggregate, sessions: &[tokenwhor_core::types::SessionUsage]) -> i64 {
    let _ = agg;
    sessions
        .iter()
        .map(|s| {
            let t = &s.tokens;
            t.input + t.output + t.cache_read + t.cache_write + t.reasoning
        })
        .sum()
}

/// the hints the footer offers this phase: every hint whose views are live.
/// A hint for a dead key is a lie about the UI, so views that are still
/// placeholders do not advertise their keys yet.
pub fn live_hints(all: &[Hint], live_tabs: &[&str]) -> Vec<Hint> {
    all.iter()
        .copied()
        .filter(|h| match h.tabs {
            None => true,
            Some(tabs) => tabs.iter().any(|t| live_tabs.contains(t)),
        })
        .collect()
}

/// the same filter for the wide status bar's hint list (a queued view's keys
/// must not surface there either)
pub fn live_status_hints(
    all: &[crate::tui::shell::StatusHint],
    live_tabs: &[&str],
) -> Vec<crate::tui::shell::StatusHint> {
    all.iter()
        .copied()
        .filter(|h| match h.tabs {
            None => true,
            Some(tabs) => tabs.iter().any(|t| live_tabs.contains(t)),
        })
        .collect()
}

/// count of harnesses whose reader failed (App.tsx:349)
pub fn failed_count(harnesses: &[HarnessResult]) -> usize {
    harnesses.iter().filter(|h| h.error.is_some()).count()
}
