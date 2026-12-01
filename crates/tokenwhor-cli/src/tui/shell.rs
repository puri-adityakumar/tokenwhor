//! Geometry and text for the wide layout: a left sidebar plus a bottom status
//! bar, ported 1:1 from `apps/cli/src/lib/shell.ts` — pure functions, so the
//! width behaviour is testable without a terminal.
//!
//! As in [`super::footer`], the hint list is a parameter so the app can drop
//! hints for views that are not live yet; the tests run against the full
//! [`STATUS_HINTS`].

use tokenwhor_core::format::{display_width, fmt_tokens};
use tokenwhor_core::types::TokenBreakdown;

/// below this the sidebar would leave the views under 70 columns, so the top
/// tab bar is used (shell.ts:11)
pub const SIDEBAR_MIN_WIDTH: usize = 100;
/// the sidebar column, including its right rule (shell.ts:13)
pub const SIDEBAR_WIDTH: usize = 19;
/// text columns inside the sidebar: the width less one of padding and one of rule
pub const SIDEBAR_INNER: usize = SIDEBAR_WIDTH - 2;

pub fn has_sidebar(width: usize) -> bool {
    width >= SIDEBAR_MIN_WIDTH
}

/// the width a view gets: the sidebar and the one-column gutter after it are
/// not theirs (shell.ts:20)
pub fn main_width(width: usize) -> usize {
    if has_sidebar(width) {
        width - SIDEBAR_WIDTH - 1
    } else {
        width
    }
}

/// Share of input-side tokens served from cache. Output and reasoning are not
/// input, so they are not in the denominator. (shell.ts:26)
pub fn cache_hit_rate(t: &TokenBreakdown) -> Option<f64> {
    let denom = t.input + t.cache_read + t.cache_write;
    (denom > 0).then(|| t.cache_read as f64 / denom as f64)
}

/// 1615 -> "1.6k"; small counts stay whole (shell.ts:32)
pub fn fmt_count(n: usize) -> String {
    let n = n as f64;
    if n < 1000.0 {
        return format!("{}", n as i64);
    }
    if n < 10_000.0 {
        return format!("{:.1}k", n / 1000.0);
    }
    if n < 1_000_000.0 {
        return format!("{}k", tokenwhor_core::format::js_round(n / 1000.0));
    }
    format!("{:.1}M", n / 1e6)
}

/// A status-bar hint (TS `StatusHint`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusHint {
    pub key: &'static str,
    pub label: &'static str,
    /// never dropped: the way out, the help and the view keys
    pub essential: bool,
    /// 1 keeps this view's own keys and the theme key longer; the default 2
    /// goes first (shell.ts:44)
    pub tier: u8,
    /// the views where the key does something; `None` means every view
    pub tabs: Option<&'static [&'static str]>,
}

const fn s_hint(key: &'static str, label: &'static str, essential: bool, tier: u8) -> StatusHint {
    StatusHint {
        key,
        label,
        essential,
        tier,
        tabs: None,
    }
}

const fn s_scoped(
    key: &'static str,
    label: &'static str,
    essential: bool,
    tier: u8,
    tabs: &'static [&'static str],
) -> StatusHint {
    StatusHint {
        key,
        label,
        essential,
        tier,
        tabs: Some(tabs),
    }
}

const LISTS: &[&str] = &["models", "projects", "sessions"];

/// in display order: this view's keys first, then the common ones
/// (shell.ts:53)
pub const STATUS_HINTS: &[StatusHint] = &[
    s_scoped("[ ]", "plot", false, 1, &["graphs"]),
    s_scoped("m", "metric", false, 1, &["graphs"]),
    s_scoped(
        "\u{2190}\u{2192}",
        "day",
        false,
        1,
        &["home", "graphs", "harnesses", "flex"],
    ),
    s_scoped("j/k", "harness", false, 1, &["home", "harnesses"]),
    s_scoped("\u{23ce}", "inspect", false, 1, &["home", "harnesses"]),
    s_scoped("j/k", "scroll", false, 1, LISTS),
    s_scoped("s", "sort", false, 1, &["models", "sessions"]),
    s_scoped(
        "/",
        "filter",
        false,
        1,
        &["providers", "models", "projects", "sessions"],
    ),
    s_scoped(
        "a",
        "active",
        false,
        2,
        &["home", "graphs", "harnesses", "health", "flex"],
    ),
    s_hint("1-9", "view", true, 2),
    s_hint("f", "range", false, 2),
    s_hint("t", "theme", false, 1),
    s_hint("w", "watch", false, 2),
    s_hint("r", "refresh", false, 2),
    s_hint("?", "help", true, 2),
    s_hint("q", "quit", true, 2),
];

/// the right-hand status segment tones (TS `StatusSegment['tone']`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Warn,
    Live,
    Dim,
}

/// which segment this is, so the layout can drop them in a fixed order
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegId {
    Window,
    Source,
    Clock,
    Version,
}

/// A right-hand status segment (TS `StatusSegment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusSegment {
    pub text: String,
    pub tone: Tone,
    pub id: Option<SegId>,
}

impl StatusSegment {
    fn dim(text: impl Into<String>, id: SegId) -> StatusSegment {
        StatusSegment {
            text: text.into(),
            tone: Tone::Dim,
            id: Some(id),
        }
    }
}

/// The status bar layout (TS `StatusLayout`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusLayout {
    pub mode: String,
    pub hints: Vec<(String, String)>,
    pub right: Vec<StatusSegment>,
    /// how many hints did not fit
    pub dropped: usize,
}

/// The status bar inputs (TS `StatusInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusInput<'a> {
    /// a tab id, or `help` / `filter` for the overlays
    pub tab: &'a str,
    pub failed: usize,
    /// "all · 65d": the window the numbers cover
    pub window_label: &'a str,
    pub watching: bool,
    pub time: Option<&'a str>,
    pub version: &'a str,
    pub active_only: bool,
    /// where the numbers come from: "synced 2m ago", "offline, live scan"
    pub source: Option<&'a str>,
}

const HINT_GAP: usize = 2;
const RIGHT_SEP: &str = " \u{2502} ";
const MIN_GAP: usize = 2;

/// HOME reads as OVERVIEW on the badge (shell.ts:103)
fn mode_name(tab: &str) -> String {
    let upper = tab.to_uppercase();
    if upper == "HOME" {
        "OVERVIEW".to_string()
    } else {
        upper
    }
}

fn hint_width(h: &(String, String)) -> usize {
    display_width(&format!("{} {}", h.0, h.1))
}

fn left_width(mode: &str, hints: &[(String, String)]) -> usize {
    let badge = display_width(&format!(" {mode} "));
    if hints.is_empty() {
        return badge;
    }
    badge + 1 + hints.iter().map(hint_width).sum::<usize>() + HINT_GAP * (hints.len() - 1)
}

fn right_width(right: &[StatusSegment]) -> usize {
    right.iter().map(|s| display_width(&s.text)).sum::<usize>()
        + display_width(RIGHT_SEP) * right.len().saturating_sub(1)
}

/// Lay the bar out for `width` columns (TS `statusBarAt`).
///
/// The failed-reader warning is a mandatory caveat (every surface that shows a
/// total says when it is LOW), so it is the last thing to go. Everything else
/// sheds in a fixed order: the common keys, the clock, where the numbers came
/// from, this view's own keys, the version, the window, and only then is the
/// warning itself shortened. (shell.ts:116-124)
pub fn status_bar_at(width: usize, input: &StatusInput, hints: &[StatusHint]) -> StatusLayout {
    let mode = mode_name(input.tab);
    let scoped: Vec<StatusHint> = hints
        .iter()
        .copied()
        .filter(|h| {
            h.tabs.is_none_or(|tabs| {
                input.tab != "help" && input.tab != "filter" && tabs.contains(&input.tab)
            })
        })
        .collect();
    let mut hints: Vec<(String, String)> = scoped
        .iter()
        .map(|h| (h.key.to_string(), h.label.to_string()))
        .collect();
    let id_of = |h: &(String, String)| -> String { format!("{}{}", h.0, h.1) };
    let tier_of = |h: &StatusHint| -> u8 {
        if h.essential {
            0
        } else if h.tier == 0 {
            2
        } else {
            h.tier
        }
    };
    let drop_order = |tier: u8| -> Vec<String> {
        scoped
            .iter()
            .filter(|h| tier_of(h) == tier)
            .map(|h| format!("{}{}", h.key, h.label))
            .rev()
            .collect()
    };

    let warning: Option<StatusSegment> = (input.failed > 0).then(|| StatusSegment {
        text: format!(
            "\u{26a0} {} harness{} failed \u{b7} totals are LOW",
            input.failed,
            if input.failed > 1 { "es" } else { "" }
        ),
        tone: Tone::Warn,
        id: None,
    });
    let mut optional = vec![StatusSegment::dim(
        if input.active_only {
            format!("{} \u{b7} active", input.window_label)
        } else {
            input.window_label.to_string()
        },
        SegId::Window,
    )];
    if let Some(source) = input.source {
        optional.push(StatusSegment::dim(source, SegId::Source));
    }
    if input.watching {
        optional.push(StatusSegment {
            text: match input.time {
                Some(time) => format!("\u{25cf} live {time}"),
                None => "\u{25cf} live".to_string(),
            },
            tone: Tone::Live,
            id: Some(SegId::Clock),
        });
    } else if let Some(time) = input.time {
        optional.push(StatusSegment::dim(time, SegId::Clock));
    }
    optional.push(StatusSegment::dim(
        format!("v{}", input.version),
        SegId::Version,
    ));
    let mut right: Vec<StatusSegment> = warning.iter().cloned().chain(optional).collect();

    let fits = |hints: &[(String, String)], right: &[StatusSegment]| -> bool {
        left_width(&mode, hints) + MIN_GAP + right_width(right) <= width
    };
    let drop_hint = |hints: &mut Vec<(String, String)>, id: &str| {
        hints.retain(|h| id_of(h) != id);
    };
    let drop_seg = |right: &mut Vec<StatusSegment>, id: SegId| {
        right.retain(|s| s.id != Some(id));
    };

    // While watching, the live marker is the only sign the screen is refreshing
    // itself, so it loses its time first and goes only after the window does.
    let shorten_clock = |right: &mut Vec<StatusSegment>| {
        for s in right.iter_mut() {
            if s.id == Some(SegId::Clock) {
                s.text = "\u{25cf} live".to_string();
            }
        }
    };
    type HintList = Vec<(String, String)>;
    type SegmentList = Vec<StatusSegment>;
    type DropStep<'a> = Box<dyn Fn(&mut HintList, &mut SegmentList) + 'a>;
    let mut steps: Vec<DropStep> = Vec::new();
    for id in drop_order(2) {
        steps.push(Box::new(move |hints, _| drop_hint(hints, &id)));
    }
    if input.watching {
        steps.push(Box::new(|_, right| shorten_clock(right)));
    } else {
        steps.push(Box::new(|_, right| drop_seg(right, SegId::Clock)));
    }
    steps.push(Box::new(|_, right| drop_seg(right, SegId::Source)));
    for id in drop_order(1) {
        steps.push(Box::new(move |hints, _| drop_hint(hints, &id)));
    }
    steps.push(Box::new(|_, right| drop_seg(right, SegId::Version)));
    steps.push(Box::new(|_, right| drop_seg(right, SegId::Window)));
    steps.push(Box::new(|_, right| drop_seg(right, SegId::Clock)));

    for step in &steps {
        if fits(&hints, &right) {
            break;
        }
        step(&mut hints, &mut right);
    }
    // the warning, shortened
    if !fits(&hints, &right) && warning.is_some() {
        right = vec![StatusSegment {
            text: format!("\u{26a0} {} failed", input.failed),
            tone: Tone::Warn,
            id: None,
        }];
    }
    // nothing left to give but the right side
    if !fits(&hints, &right) {
        right.clear();
    }

    let dropped = scoped.len() - hints.len();
    StatusLayout {
        mode,
        hints,
        right,
        dropped,
    }
}

/// the sidebar's nav-row figure for a view (TS `navBadge`, Sidebar.tsx:16).
/// Broken out here so the tab bar, sidebar and tests read one definition.
pub fn nav_badge(
    tab: &str,
    agg: &tokenwhor_core::aggregate::Aggregate,
    harnesses: &[tokenwhor_core::types::HarnessResult],
    failed: usize,
) -> String {
    let active_harnesses = harnesses
        .iter()
        .filter(|h| agg.by_harness.get(&h.id).map(|b| b.sessions).unwrap_or(0) > 0)
        .count();
    match tab {
        "home" => fmt_tokens(agg.grand_total as f64),
        "graphs" => format!("{}d", agg.by_day.len()),
        "harnesses" => format!("{active_harnesses}"),
        "providers" => format!("{}", agg.by_provider.len()),
        "models" => format!("{}", agg.by_model.len()),
        "projects" => format!("{}", agg.by_project.len()),
        "sessions" => fmt_count(agg.session_count),
        "health" => {
            if failed > 0 {
                format!("{failed}!")
            } else {
                "\u{2713}".to_string()
            }
        }
        "flex" => "\u{2605}".to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base<'a>() -> StatusInput<'a> {
        StatusInput {
            tab: "home",
            failed: 0,
            window_label: "all \u{b7} 55d",
            watching: false,
            time: Some("14:02"),
            version: "0.1.0",
            active_only: false,
            source: Some("synced 2h ago"),
        }
    }

    /// the TS test's `rendered` composite: everything the bar draws on one row
    fn rendered(width: usize, input: &StatusInput) -> (StatusLayout, String, String, usize) {
        let out = status_bar_at(width, input, STATUS_HINTS);
        let mut left = format!(" {} ", out.mode);
        if !out.hints.is_empty() {
            left.push(' ');
            left.push_str(
                &out.hints
                    .iter()
                    .map(|(k, l)| format!("{k} {l}"))
                    .collect::<Vec<_>>()
                    .join("  "),
            );
        }
        let right = out
            .right
            .iter()
            .map(|s| s.text.clone())
            .collect::<Vec<_>>()
            .join(RIGHT_SEP);
        let used = display_width(&left) + display_width(&right);
        (out, left, right, used)
    }

    #[test]
    fn the_sidebar_starts_at_exactly_100_columns() {
        assert!(!has_sidebar(SIDEBAR_MIN_WIDTH - 1));
        assert!(has_sidebar(SIDEBAR_MIN_WIDTH));
        assert!(!has_sidebar(60));
        assert!(has_sidebar(240));
    }

    #[test]
    fn a_view_gets_the_width_the_sidebar_and_its_gutter_leave() {
        assert_eq!(main_width(99), 99);
        assert_eq!(main_width(100), 100 - SIDEBAR_WIDTH - 1);
        assert_eq!(main_width(132), 132 - SIDEBAR_WIDTH - 1);
        // the narrowest sidebar layout still leaves a view the width the old
        // layout had at 72
        assert!(main_width(SIDEBAR_MIN_WIDTH) >= 72);
    }

    #[test]
    fn cache_hit_rate_is_cache_reads_over_everything_that_was_input() {
        let t = TokenBreakdown {
            input: 10,
            cache_read: 30,
            cache_write: 10,
            ..tokenwhor_core::types::empty_tokens()
        };
        assert!((cache_hit_rate(&t).unwrap() - 0.6).abs() < 1e-12);
        let t = TokenBreakdown {
            input: 100,
            ..tokenwhor_core::types::empty_tokens()
        };
        assert_eq!(cache_hit_rate(&t), Some(0.0));
        let t = TokenBreakdown {
            cache_read: 5,
            ..tokenwhor_core::types::empty_tokens()
        };
        assert_eq!(cache_hit_rate(&t), Some(1.0));
        // no input at all is unknown, not zero
        assert_eq!(cache_hit_rate(&tokenwhor_core::types::empty_tokens()), None);
    }

    #[test]
    fn fmt_count_small_counts_stay_whole_and_big_ones_shorten() {
        assert_eq!(fmt_count(0), "0");
        assert_eq!(fmt_count(999), "999");
        assert_eq!(fmt_count(1000), "1.0k");
        assert_eq!(fmt_count(1615), "1.6k");
        assert_eq!(fmt_count(12_400), "12k");
        assert_eq!(fmt_count(999_999), "1000k");
        assert_eq!(fmt_count(1_500_000), "1.5M");
    }

    #[test]
    fn never_wider_than_the_terminal_on_any_view_at_any_width() {
        let tabs: Vec<&str> = crate::tui::tabs::TABS
            .iter()
            .chain(["help", "filter"].iter())
            .copied()
            .collect();
        let modes: Vec<StatusInput> = vec![
            base(),
            StatusInput {
                failed: 3,
                ..base()
            },
            StatusInput {
                failed: 1,
                watching: true,
                ..base()
            },
            StatusInput {
                active_only: true,
                watching: true,
                ..base()
            },
            StatusInput {
                source: None,
                time: None,
                ..base()
            },
        ];
        for tab in tabs {
            for m in &modes {
                for width in SIDEBAR_MIN_WIDTH..=300 {
                    let input = StatusInput { tab, ..m.clone() };
                    let (_, _, _, used) = rendered(width, &input);
                    assert!(used <= width, "{tab} {m:?} @{width}: used {used}");
                }
            }
        }
    }

    #[test]
    fn the_way_out_the_help_and_the_view_keys_are_never_dropped() {
        for tab in crate::tui::tabs::TABS {
            for width in SIDEBAR_MIN_WIDTH..=300 {
                let input = StatusInput {
                    tab,
                    failed: 2,
                    ..base()
                };
                let (out, _, _, _) = rendered(width, &input);
                let keys: Vec<String> = out.hints.iter().map(|(k, l)| format!("{k} {l}")).collect();
                assert!(
                    keys.contains(&"q quit".to_string()),
                    "{tab} @{width}: {keys:?}"
                );
                assert!(
                    keys.contains(&"? help".to_string()),
                    "{tab} @{width}: {keys:?}"
                );
                assert!(
                    keys.iter().any(|k| k.ends_with(" view")),
                    "{tab} @{width}: {keys:?}"
                );
            }
        }
    }

    #[test]
    fn hints_go_in_one_fixed_order_what_shrinks_stays_shrunk() {
        for tab in crate::tui::tabs::TABS {
            let mut wider: std::collections::HashSet<String> =
                status_bar_at(300, &base(), STATUS_HINTS)
                    .hints
                    .iter()
                    .map(|(k, l)| format!("{k} {l}"))
                    .collect();
            let mut wider_right: Vec<String> = status_bar_at(
                300,
                &StatusInput {
                    failed: 2,
                    watching: true,
                    ..base()
                },
                STATUS_HINTS,
            )
            .right
            .iter()
            .map(|s| s.text.chars().take(4).collect())
            .collect();
            for width in (SIDEBAR_MIN_WIDTH..=300).rev() {
                let now: std::collections::HashSet<String> =
                    status_bar_at(width, &base(), STATUS_HINTS)
                        .hints
                        .iter()
                        .map(|(k, l)| format!("{k} {l}"))
                        .collect();
                for k in &now {
                    assert!(wider.contains(k), "{tab} @{width}: {k} came back");
                }
                wider = now;
                let right: Vec<String> = status_bar_at(
                    width,
                    &StatusInput {
                        failed: 2,
                        watching: true,
                        ..base()
                    },
                    STATUS_HINTS,
                )
                .right
                .iter()
                .map(|s| s.text.chars().take(4).collect())
                .collect();
                assert!(right.len() <= wider_right.len(), "{tab} @{width}");
                wider_right = right;
            }
        }
    }

    #[test]
    fn nothing_is_dropped_when_there_is_room() {
        for tab in crate::tui::tabs::TABS {
            let out = status_bar_at(300, &base(), STATUS_HINTS);
            assert_eq!(out.dropped, 0, "{tab}");
            let ids: Vec<Option<SegId>> = out.right.iter().map(|s| s.id).collect();
            assert_eq!(
                ids,
                vec![
                    Some(SegId::Window),
                    Some(SegId::Source),
                    Some(SegId::Clock),
                    Some(SegId::Version),
                ]
            );
        }
    }

    #[test]
    fn a_views_own_keys_outlast_the_common_ones() {
        // models: j/k scroll, s sort, / filter are its own. r refresh is common
        // and goes first. (shell.test.ts:131)
        let sweep: Vec<Vec<String>> = (SIDEBAR_MIN_WIDTH..=300)
            .rev()
            .map(|w| {
                status_bar_at(
                    w,
                    &StatusInput {
                        tab: "models",
                        ..base()
                    },
                    STATUS_HINTS,
                )
                .hints
                .iter()
                .map(|(_, l)| l.clone())
                .collect()
            })
            .collect();
        let first_without_refresh = sweep
            .iter()
            .position(|labels| !labels.contains(&"refresh".to_string()))
            .unwrap();
        assert!(first_without_refresh > 0);
        for own in ["scroll", "sort", "filter", "theme"] {
            assert!(
                sweep[first_without_refresh].contains(&own.to_string()),
                "{own}"
            );
        }
        // and the common ones go before them: watch and range are gone by the time scroll is
        let first_without_scroll = sweep
            .iter()
            .position(|labels| !labels.contains(&"scroll".to_string()));
        if let Some(i) = first_without_scroll {
            assert!(!sweep[i].contains(&"watch".to_string()));
            assert!(!sweep[i].contains(&"range".to_string()));
        }
    }

    #[test]
    fn keys_are_scoped_to_the_views_where_they_do_something() {
        let labels = |tab: &str| -> Vec<String> {
            status_bar_at(300, &StatusInput { tab, ..base() }, STATUS_HINTS)
                .hints
                .iter()
                .map(|(k, l)| format!("{k} {l}"))
                .collect()
        };
        assert!(labels("home").contains(&"\u{23ce} inspect".to_string()));
        assert!(labels("home").contains(&"j/k harness".to_string()));
        assert!(labels("graphs").contains(&"[ ] plot".to_string()));
        assert!(labels("graphs").contains(&"\u{2190}\u{2192} day".to_string()));
        assert!(!labels("graphs").contains(&"\u{23ce} inspect".to_string()));
        assert!(labels("models").contains(&"s sort".to_string()));
        assert!(!labels("projects").contains(&"s sort".to_string()));
        assert!(!labels("health").contains(&"/ filter".to_string()));
        for tab in crate::tui::tabs::TABS {
            assert!(labels(tab).contains(&"t theme".to_string()), "{tab}");
        }
    }

    #[test]
    fn the_mode_badge_names_the_view_and_home_reads_as_the_overview() {
        assert_eq!(status_bar_at(200, &base(), STATUS_HINTS).mode, "OVERVIEW");
        let graphs = StatusInput {
            tab: "graphs",
            ..base()
        };
        assert_eq!(status_bar_at(200, &graphs, STATUS_HINTS).mode, "GRAPHS");
        let help = StatusInput {
            tab: "help",
            ..base()
        };
        assert_eq!(status_bar_at(200, &help, STATUS_HINTS).mode, "HELP");
        let filter = StatusInput {
            tab: "filter",
            ..base()
        };
        assert_eq!(status_bar_at(200, &filter, STATUS_HINTS).mode, "FILTER");
        for tab in crate::tui::tabs::TABS {
            assert_eq!(
                status_bar_at(200, &StatusInput { tab, ..base() }, STATUS_HINTS).mode,
                crate::tui::tabs::tab_label(tab).to_uppercase()
            );
        }
    }

    #[test]
    fn the_failed_reader_caveat_is_first_on_the_right_and_says_totals_are_low() {
        let out = status_bar_at(
            200,
            &StatusInput {
                failed: 2,
                ..base()
            },
            STATUS_HINTS,
        );
        assert_eq!(out.right[0].tone, Tone::Warn);
        assert_eq!(
            out.right[0].text,
            "\u{26a0} 2 harnesses failed \u{b7} totals are LOW"
        );
        let one = status_bar_at(
            200,
            &StatusInput {
                failed: 1,
                ..base()
            },
            STATUS_HINTS,
        );
        assert!(one.right[0].text.contains("1 harness failed"));
        // absent when every reader worked
        assert!(
            status_bar_at(200, &base(), STATUS_HINTS)
                .right
                .iter()
                .all(|s| s.tone != Tone::Warn)
        );
    }

    #[test]
    fn the_caveat_is_the_last_thing_to_go_shortened_never_dropped() {
        for tab in crate::tui::tabs::TABS {
            for width in SIDEBAR_MIN_WIDTH..=300 {
                let out = status_bar_at(
                    width,
                    &StatusInput {
                        tab,
                        failed: 4,
                        ..base()
                    },
                    STATUS_HINTS,
                );
                assert_eq!(
                    out.right.first().map(|s| s.tone),
                    Some(Tone::Warn),
                    "{tab} @{width}"
                );
                assert!(
                    out.right[0].text.contains("failed"),
                    "{tab} @{width}: {:?}",
                    out.right[0].text
                );
            }
        }
    }

    #[test]
    fn squeezed_past_what_the_sidebar_layout_ever_uses_it_shortens_before_it_goes() {
        let out = status_bar_at(
            60,
            &StatusInput {
                failed: 4,
                ..base()
            },
            STATUS_HINTS,
        );
        let texts: Vec<String> = out.right.iter().map(|s| s.text.clone()).collect();
        assert_eq!(texts, vec!["\u{26a0} 4 failed"]);
        let labels: Vec<String> = out.hints.iter().map(|(_, l)| l.clone()).collect();
        assert!(labels.contains(&"quit".to_string()));
    }

    #[test]
    fn watching_shows_a_live_marker_and_the_time() {
        let live = status_bar_at(
            200,
            &StatusInput {
                watching: true,
                ..base()
            },
            STATUS_HINTS,
        )
        .right
        .into_iter()
        .find(|s| s.id == Some(SegId::Clock))
        .unwrap();
        assert_eq!(live.tone, Tone::Live);
        assert_eq!(live.text, "\u{25cf} live 14:02");
        let dim = status_bar_at(200, &base(), STATUS_HINTS)
            .right
            .into_iter()
            .find(|s| s.id == Some(SegId::Clock))
            .unwrap();
        assert_eq!(dim.tone, Tone::Dim);
    }

    #[test]
    fn while_watching_the_live_marker_outlasts_the_keys_the_source_and_the_version() {
        for tab in crate::tui::tabs::TABS {
            for width in SIDEBAR_MIN_WIDTH..=300 {
                let out = status_bar_at(
                    width,
                    &StatusInput {
                        tab,
                        watching: true,
                        ..base()
                    },
                    STATUS_HINTS,
                );
                assert!(
                    out.right
                        .iter()
                        .any(|s| s.id == Some(SegId::Clock) && s.text.starts_with("\u{25cf} live")),
                    "{tab} @{width}"
                );
            }
        }
        // it loses its time first
        let sessions = status_bar_at(
            120,
            &StatusInput {
                tab: "sessions",
                watching: true,
                ..base()
            },
            STATUS_HINTS,
        );
        let clock = sessions
            .right
            .iter()
            .find(|s| s.id == Some(SegId::Clock))
            .unwrap();
        assert_eq!(clock.text, "\u{25cf} live");
    }

    #[test]
    fn active_only_is_part_of_the_window_label() {
        let w = status_bar_at(
            200,
            &StatusInput {
                active_only: true,
                ..base()
            },
            STATUS_HINTS,
        )
        .right
        .into_iter()
        .find(|s| s.id == Some(SegId::Window))
        .unwrap();
        assert_eq!(w.text, "all \u{b7} 55d \u{b7} active");
    }

    #[test]
    fn every_scoped_hint_refers_to_a_real_view() {
        for h in STATUS_HINTS {
            if let Some(tabs) = h.tabs {
                for t in tabs {
                    assert!(crate::tui::tabs::TABS.contains(t), "{} -> {}", h.key, t);
                }
            }
        }
    }

    #[test]
    fn nav_badge_matches_the_ts_table() {
        use tokenwhor_core::aggregate::aggregate;
        use tokenwhor_core::testing::{r, s};
        let mut session = s(1_615_000);
        session.harness = tokenwhor_core::types::HarnessId::new("zcode");
        let harnesses = vec![r(vec![session], "zcode"), r(vec![], "goose")];
        let all: Vec<tokenwhor_core::types::SessionUsage> = harnesses
            .iter()
            .flat_map(|h| h.sessions.iter().cloned())
            .collect();
        let agg = aggregate(&all);
        assert_eq!(nav_badge("home", &agg, &harnesses, 0), "1.62M");
        assert_eq!(nav_badge("graphs", &agg, &harnesses, 0), "1d");
        assert_eq!(nav_badge("harnesses", &agg, &harnesses, 0), "1");
        assert_eq!(nav_badge("providers", &agg, &harnesses, 0), "1");
        assert_eq!(nav_badge("sessions", &agg, &harnesses, 0), "1");
        assert_eq!(nav_badge("health", &agg, &harnesses, 0), "\u{2713}");
        assert_eq!(nav_badge("health", &agg, &harnesses, 2), "2!");
        assert_eq!(nav_badge("flex", &agg, &harnesses, 0), "\u{2605}");
    }
}
