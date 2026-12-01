//! Windowed tab bar, ported 1:1 from `apps/cli/src/lib/tabbar.ts` — a pure
//! function so the layout guarantees are testable without a terminal.
//!
//! WHY THIS EXISTS. The bar used to be one `<Box flexWrap>` of ten `<Text>`
//! children with `flexWrap={width >= 96 ? 'wrap' : undefined}` — which enables
//! wrapping only where the 86-column registry already fits, and disables it
//! exactly where it is needed. At 60 columns ink flex-shrank each child instead
//! of wrapping, so the row came out as shredded half-words. Here the bar is ONE
//! row at every width. (tabbar.ts:3-13)
//!
//! TWO THINGS THIS DOES NOT DO.
//!  - It never disables a shortcut. Digits 1-9 always select every tab, hidden
//!    or not, so windowing hides LABELS, never behaviour.
//!  - It does not centre the active tab. Centring moves every label on every
//!    keypress; shifting only at the edge moves one label, and only when the
//!    active tab would actually have left the row.

use tokenwhor_core::format::display_width;

use super::tabs::{TABS, tab_label};

/// the separator between segments; 1 column
const SEP: &str = " ";

/// `‹N` on the left, `N›` on the right: chevron at the row's edge, count facing
/// inward, so a tab (`digit glyph name`) and an indicator (`chevron digit`)
/// never share a shape.
///
/// NOT `…`: the footer already uses it for "dropped from the end", and one
/// glyph meaning two things is how you get a misread key. NOT `←`/`→`: this
/// app binds arrows to scroll, so arrows here would advertise a binding that
/// does not exist. (tabbar.ts:29-38)
const CHEV_L: &str = "\u{2039}";
const CHEV_R: &str = "\u{203a}";

/// `<digit> <label>` for each tab, in registry order (TS `TAB_PIECES`).
pub fn tab_pieces() -> Vec<String> {
    TABS.iter()
        .enumerate()
        .map(|(i, t)| format!("{} {}", i + 1, tab_label(t)))
        .collect()
}

/// columns the whole registry needs, unwindowed (TS `TAB_FULL_WIDTH`)
pub fn tab_full_width() -> usize {
    display_width(&tab_pieces().join(SEP))
}

/// The tab bar layout result (TS `TabBarLayout`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabBarLayout {
    /// `‹N`, or "" when nothing is hidden on the left
    pub left: String,
    /// the visible tab pieces, always including the active one
    pub shown: Vec<String>,
    /// `N›`, or "" when nothing is hidden on the right
    pub right: String,
    pub hidden_left: usize,
    pub hidden_right: usize,
    /// true when even one tab did not fit and something had to be sacrificed
    pub degraded: bool,
}

fn cost(from: usize, to: usize) -> usize {
    if to <= from {
        return 0;
    }
    tab_pieces()[from..to]
        .iter()
        .map(|p| display_width(p))
        .sum::<usize>()
        + display_width(SEP) * (to - from - 1)
}

/// chevron OUTERMOST, count facing inward: `‹4` left, `4›` right (tabbar.ts:67)
fn badge(chev_left: bool, n: usize) -> String {
    if chev_left {
        format!("{CHEV_L}{n}")
    } else {
        format!("{n}{CHEV_R}")
    }
}

fn emit(s: usize, e: usize) -> TabBarLayout {
    TabBarLayout {
        left: if s > 0 { badge(true, s) } else { String::new() },
        shown: tab_pieces()[s..e].to_vec(),
        right: if e < TABS.len() {
            badge(false, TABS.len() - e)
        } else {
            String::new()
        },
        hidden_left: s,
        hidden_right: TABS.len() - e,
        degraded: e - s < TABS.len(),
    }
}

/// TS `tabBarAt` (tabbar.ts:71), verbatim. `reserved_right` is width already
/// promised to something else on the row (the help marker).
pub fn tab_bar_at(width: usize, active: &str, reserved_right: usize) -> TabBarLayout {
    let active_idx = TABS.iter().position(|t| *t == active).unwrap_or(0);
    let avail = width.saturating_sub(reserved_right) as isize;

    // A. everything fits — no indicators at all, no padding, no windowing
    if avail >= tab_full_width() as isize {
        return emit(0, TABS.len());
    }

    // B. reserve BOTH indicators up front. A side with nothing hidden costs 0,
    //    so capacity appears to grow, so the window grows, so the indicator
    //    appears, so capacity shrinks — that feedback loop is what makes naive
    //    windowers oscillate. Reserving both makes capacity independent of
    //    window position. (tabbar.ts:91-95)
    let budget = avail - 2 * (display_width(CHEV_L) as isize + 1 + display_width(SEP) as isize);

    // C. largest k such that SOME window of size k containing `active` fits
    let mut k = 0usize;
    for cand in 1..=TABS.len() {
        let lo = active_idx.saturating_sub(cand - 1);
        let hi = lo + cand;
        if hi > TABS.len() {
            break;
        }
        if cost(lo, hi) as isize <= budget {
            k = cand;
        } else {
            break;
        }
    }
    if k == 0 {
        k = 1;
    }

    // D. leftmost window that still contains the active tab. "Leftmost" is the
    //    whole point: hold still while the active tab is anywhere inside, slide
    //    by exactly one tab when it would fall off the right edge.
    let mut s = active_idx.saturating_sub(k - 1).min(TABS.len() - k);
    // structural guarantee, checked not assumed. The shrink path can otherwise
    // step `e` below the active index and silently render a row that fits and
    // shows the WRONG tab — worse than an overflow. (tabbar.ts:112-118)
    let mut e = s + k;
    if !(s <= active_idx && active_idx < e) {
        s = active_idx;
        e = active_idx + 1;
    }

    // E. hand back the columns the both-sides reservation over-charged, at the
    //    true cost. Terminates because s and e only move toward TABS.length.
    for _ in 0..TABS.len() * 2 {
        let real_left: isize = if s > 0 {
            (display_width(SEP) + display_width(&badge(true, s))) as isize
        } else {
            0
        };
        let real_right: isize = if e < TABS.len() {
            (display_width(SEP) + display_width(&badge(false, TABS.len() - e))) as isize
        } else {
            0
        };
        let used = cost(s, e) as isize + real_left + real_right;
        if used <= avail {
            break;
        }
        // too wide: grow the window if we can, else shrink toward the active tab
        if e < TABS.len()
            && (cost(s, e + 1) as isize
                + real_left
                + display_width(SEP) as isize
                + display_width(&badge(false, TABS.len() - e - 1)) as isize)
                <= avail
        {
            e += 1;
            continue;
        }
        if s > 0
            && (cost(s - 1, e) as isize
                + display_width(SEP) as isize
                + display_width(&badge(true, s - 1)) as isize
                + real_right)
                <= avail
        {
            s -= 1;
            continue;
        }
        if e > active_idx + 1 {
            e -= 1;
            continue;
        }
        if s < active_idx {
            s += 1;
            continue;
        }
        break;
    }

    // F. floors. Below one tab's width nothing can be shown; still never
    //    substitute a different tab for the active one.
    while e - s > 1
        && (cost(s, e) as isize
            + if s > 0 {
                display_width(SEP) as isize + 2
            } else {
                0
            }
            + if e < TABS.len() {
                display_width(SEP) as isize + 2
            } else {
                0
            })
            > avail
    {
        if e > active_idx + 1 {
            e -= 1;
        } else if s < active_idx {
            s += 1;
        } else {
            break;
        }
    }
    while e - s < TABS.len() {
        let grow_right = e < TABS.len() && e + 1 > active_idx;
        let grow_left = s > 0 && s - 1 <= active_idx;
        if grow_right
            && (cost(s, e + 1) as isize
                + if s > 0 {
                    display_width(SEP) as isize + 2
                } else {
                    0
                }
                + if e + 1 < TABS.len() {
                    display_width(SEP) as isize + 2
                } else {
                    0
                })
                <= avail
        {
            e += 1;
            continue;
        }
        if grow_left
            && (cost(s - 1, e) as isize
                + if s - 1 > 0 {
                    display_width(SEP) as isize + 2
                } else {
                    0
                }
                + if e < TABS.len() {
                    display_width(SEP) as isize + 2
                } else {
                    0
                })
                <= avail
        {
            s -= 1;
            continue;
        }
        break;
    }
    if s > active_idx {
        s = active_idx;
    }
    if e <= active_idx {
        e = active_idx + 1;
    }

    let out = emit(s, e);
    let total = cost(s, e)
        + if out.left.is_empty() {
            0
        } else {
            display_width(SEP) + display_width(&out.left)
        }
        + if out.right.is_empty() {
            0
        } else {
            display_width(SEP) + display_width(&out.right)
        };
    TabBarLayout {
        degraded: total > avail as usize || out.degraded,
        ..out
    }
}

/// join the segments with exactly one space between each (TS `tabBarText`)
pub fn tab_bar_text(l: &TabBarLayout) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if !l.left.is_empty() {
        parts.push(&l.left);
    }
    for p in &l.shown {
        parts.push(p);
    }
    if !l.right.is_empty() {
        parts.push(&l.right);
    }
    parts.join(SEP)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABS: [&str; 9] = [
        "home",
        "graphs",
        "harnesses",
        "providers",
        "models",
        "projects",
        "sessions",
        "health",
        "flex",
    ];

    #[test]
    fn the_registry_is_9_tabs() {
        // asserted rather than hardcoded elsewhere, so adding a 10th tab fails loudly
        assert_eq!(TABS.len(), super::TABS.len());
        assert_eq!(
            tab_full_width(),
            display_width(&tab_pieces().join(" ")),
            "TAB_FULL_WIDTH is the display width of the joined registry"
        );
        // 9 numbered labels at 60 columns must NOT all fit — that is
        // why the windowing exists
        assert!(tab_full_width() > 60);
    }

    #[test]
    fn never_overflows_never_hides_the_active_tab_never_duplicates_or_loses_one() {
        for w in 20..=300 {
            for t in TABS {
                for reserved_right in [0usize, 2] {
                    let l = tab_bar_at(w, t, reserved_right);
                    let why = format!("{t} @{w} reserved {reserved_right}");
                    assert!(
                        display_width(&tab_bar_text(&l)) <= w - reserved_right,
                        "{why}: {}",
                        tab_bar_text(&l)
                    );
                    assert!(
                        l.shown.iter().any(|p| p.ends_with(tab_label(t))),
                        "{why} hid the active tab: {}",
                        tab_bar_text(&l)
                    );
                    assert_eq!(
                        l.hidden_left + l.shown.len() + l.hidden_right,
                        super::TABS.len(),
                        "{why} lost a tab"
                    );
                    let mut uniq = l.shown.clone();
                    uniq.sort();
                    uniq.dedup();
                    assert_eq!(uniq.len(), l.shown.len(), "{why} showed a tab twice");
                }
            }
        }
    }

    #[test]
    fn a_wide_terminal_shows_every_tab_and_no_indicators() {
        for w in [100usize, 120, 160, 200, 240] {
            let l = tab_bar_at(w, "home", 0);
            assert_eq!(l.shown.len(), super::TABS.len(), "{w} cols");
            assert!(l.left.is_empty(), "{w} cols");
            assert!(l.right.is_empty(), "{w} cols");
            assert!(!l.degraded, "{w} cols");
        }
    }

    #[test]
    fn the_window_holds_still_then_slides_by_one_never_recentres() {
        // Centring moves every label on every keypress. Shifting only when the
        // active tab would fall off the edge means walking home..models costs
        // zero shifts. (invariants.test.ts:1218)
        for w in [60usize, 72, 80] {
            let starts: Vec<usize> = TABS
                .iter()
                .map(|t| tab_bar_at(w, t, 0).hidden_left)
                .collect();
            let first_slide = starts
                .iter()
                .enumerate()
                .position(|(i, v)| i > 0 && *v != starts[0]);
            if let Some(first_slide) = first_slide {
                assert!(
                    starts[..first_slide].iter().all(|v| *v == starts[0]),
                    "{w} cols shifted early"
                );
            }
            // and once it slides it only ever moves by one
            for pair in starts.windows(2) {
                assert!(
                    pair[1].abs_diff(pair[0]) <= 1,
                    "{w} cols jumped: {starts:?}"
                );
            }
        }
    }

    #[test]
    fn the_last_tab_has_no_right_indicator_and_wrapping_clears_the_left_one() {
        let at_end = tab_bar_at(60, "flex", 0);
        assert!(
            at_end.right.is_empty(),
            "nothing is hidden after the last tab"
        );
        let back_home = tab_bar_at(60, "home", 0);
        assert!(
            back_home.left.is_empty(),
            "nothing is hidden before the first tab"
        );
        // the shift is truthful: it jumps back rather than parking home at the right
        assert_eq!(back_home.hidden_left, 0);
    }

    #[test]
    fn indicators_are_2_columns_with_the_chevron_outermost() {
        // `›4` would read as "four more, pointing right, count outside"; the
        // count faces inward so a tab (digit glyph name) and an indicator
        // (chevron digit) never share a shape. (invariants.test.ts:1238)
        let l = tab_bar_at(60, "sessions", 0);
        let left = &l.left;
        let chars: Vec<char> = left.chars().collect();
        assert_eq!(chars.first(), Some(&'\u{2039}'), "chevron outermost");
        assert!(
            chars.get(1).is_some_and(|c| c.is_ascii_digit()),
            "count faces inward"
        );
        assert_eq!(super::display_width(left), 2, "2 columns");
        let right = &l.right;
        let chars: Vec<char> = right.chars().collect();
        assert_eq!(chars.last(), Some(&'\u{203a}'));
        assert!(chars.first().is_some_and(|c| c.is_ascii_digit()));
        assert_eq!(super::display_width(right), 2);
    }

    #[test]
    fn at_10_columns_it_degrades_to_the_active_tab_never_to_a_different_one() {
        // the shrink path once stepped the window below the active index and
        // returned a row that fit, was 9 columns, and showed the wrong tab.
        // Silent substitution is worse than an overflow. (invariants.test.ts:1249)
        for t in TABS {
            let l = tab_bar_at(10, t, 0);
            assert!(
                l.shown.iter().any(|p| p.ends_with(tab_label(t))),
                "10 cols, active {t}: {}",
                tab_bar_text(&l)
            );
        }
    }
}
