//! Footer hint layout, ported 1:1 from `apps/cli/src/lib/footer.ts` — a pure
//! function so the "always show the way out" guarantee is testable without a
//! terminal.
//!
//! The one intentional difference from the TS signature: the hint list is a
//! parameter, not a module global (no global mutable state in Rust). The app
//! passes [`super::footer::HINTS`] filtered down to hints whose views are
//! actually live this phase — a hint for a dead key is a lie about the UI —
//! while every test here runs against the full [`HINTS`], exactly like the TS
//! `invariants.test.ts` suite.

use tokenwhor_core::format::display_width;

/// A footer hint (TS `Hint`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hint {
    pub keys: &'static str,
    pub label: &'static str,
    /// never dropped: the way out, the help and the view keys
    pub essential: bool,
    /// The views where this key DOES something. A hint for a dead key is a lie
    /// about the UI: `[s] sort` never changed the projects table. Unscoped
    /// (`None`) means every view.
    pub tabs: Option<&'static [&'static str]>,
}

const fn hint(keys: &'static str, label: &'static str, essential: bool) -> Hint {
    Hint {
        keys,
        label,
        essential,
        tabs: None,
    }
}

const fn scoped(
    keys: &'static str,
    label: &'static str,
    essential: bool,
    tabs: &'static [&'static str],
) -> Hint {
    Hint {
        keys,
        label,
        essential,
        tabs: Some(tabs),
    }
}

/// `essential` hints are never dropped.
///
/// The drop loop removed hints from the END of the list and `[q] quit` was
/// last, so the app showed no way to exit below 187 columns — `q` and ctrl+c
/// still worked, but nothing on screen said so. Quit, help and the view keys
/// are what a reader needs first; the rest are conveniences. (footer.ts:21)
pub const HINTS: &[Hint] = &[
    hint("[q]", "quit", true),
    hint("[?]", "help", true),
    hint("[1-9]", "switch", true),
    hint("[f]", "range", true),
    hint("[r]", "refresh", true),
    scoped(
        "[j/k]",
        "scroll",
        false,
        &["models", "projects", "sessions"],
    ),
    scoped("[g/G]", "ends", false, &["models", "projects", "sessions"]),
    scoped("[s]", "sort", false, &["models", "sessions"]),
    scoped(
        "[/]",
        "filter",
        false,
        &["providers", "models", "projects", "sessions"],
    ),
    hint("[w]", "watch", false),
    scoped(
        "[a]",
        "active",
        false,
        &["home", "graphs", "harnesses", "health", "flex"],
    ),
    scoped("[ ]", "plot", false, &["graphs"]),
    scoped(
        "\u{2190}\u{2192}",
        "day",
        false,
        &["home", "graphs", "harnesses", "flex"],
    ),
    scoped("\u{23ce}", "inspect", false, &["home", "harnesses"]),
    hint("[t]", "theme", false),
];

/// the separator between hints; 3 COLUMNS, not 2 characters of slack
pub const SEP: &str = " \u{b7} ";

/// The footer layout result (TS `FooterLayout`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FooterLayout {
    pub hints: String,
    pub status: String,
    /// how many hints did not fit
    pub dropped: usize,
    /// true when an ESSENTIAL hint could not fit, so the list stopped early
    pub truncated: bool,
}

const ELLIPSIS: usize = 2;

/// The hints that mean something on `tab`, in priority order (TS inline filter).
pub fn hints_for_tab<'a>(hints: &'a [Hint], tab: &str) -> Vec<&'a Hint> {
    hints
        .iter()
        .filter(|h| h.tabs.is_none_or(|tabs| tabs.contains(&tab)))
        .collect()
}

/// TS `footerAt` (footer.ts:60), verbatim. `note` is the status text
/// (`read-only local`); pass `active_only` when the active-only toggle is on.
pub fn footer_at(
    width: usize,
    tab: &str,
    active_only: bool,
    note: &str,
    hints: &[Hint],
) -> FooterLayout {
    let full = format!(
        "{tab}{SEP}{}{note}",
        if active_only {
            format!("active-only{SEP}")
        } else {
            String::new()
        }
    );

    // The TRUE rendered width of the essential chain. Charging `+2` per hint
    // undercounted by 4 (the separator is 3 columns, not 2), which let the
    // status stay while an essential hint was silently dropped — in every one
    // of the 18 tab x mode combinations, across a 6-7 column window.
    let essential_cost = display_width(
        &hints
            .iter()
            .filter(|h| h.essential)
            .map(|h| format!("{} {}", h.keys, h.label))
            .collect::<Vec<_>>()
            .join(SEP),
    );

    // The status is decorative and the way out is not, so the status is the
    // first thing to go — and it goes unless the ESSENTIAL hints still fit
    // beside it. A test that only checked `[q] quit` would have passed at 40
    // columns while the 22-column status was crowding `[?] help` off the row.
    // The ellipsis reservation is part of the budget, so it has to be part of
    // the feasibility test too: `60 + 25 <= 85` passed at exactly 85 columns,
    // then the budget came out 2 short of the essentials and `[r] refresh` was
    // dropped to pay for a decorative status. (footer.ts:78-85)
    let wide = display_width(&full) + display_width(SEP) + ELLIPSIS;
    let short = if active_only {
        display_width("active") + display_width(SEP) + ELLIPSIS
    } else {
        0
    };
    let status = if essential_cost + wide <= width {
        full
    } else if essential_cost + short <= width {
        if active_only {
            "active".to_string()
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    // Always reserve the ellipsis. It is appended AFTER the loop once we know
    // whether anything dropped, so budgeting for it only on overflow let the
    // row run 1-3 columns long at 60/72/100. (footer.ts:96-99)
    let mut budget = width
        - (if status.is_empty() {
            0
        } else {
            display_width(&status) + display_width(SEP)
        })
        - ELLIPSIS;

    // Only the hints that mean something on THIS view. The others are dead keys
    // here, and advertising a dead key is how a reader learns to ignore the row.
    let scoped = hints_for_tab(hints, tab);

    let mut kept: Vec<String> = Vec::new();
    let mut dropped = 0usize;
    let mut truncated = false;
    for (i, h) in scoped.iter().enumerate() {
        let piece = if kept.is_empty() {
            format!("{} {}", h.keys, h.label)
        } else {
            format!("{SEP}{} {}", h.keys, h.label)
        };
        let pw = display_width(&piece);
        // the ellipsis is already reserved, so no extra -1 margin here; keeping
        // one made even `[q] quit` fail to fit at exactly its own width
        if pw > budget {
            if h.essential {
                // STOP, do not `continue`. `continue` let a later, SHORTER
                // non-essential hint squeeze into the space the essential had
                // just failed to fit, so the row rendered `[g/G] ends` while
                // hiding `[r] refresh` — exactly inverting the priority
                // documented above HINTS. Once an essential does not fit,
                // nothing after it may be shown either. (footer.ts:115-122)
                truncated = true;
                dropped += scoped.len() - i;
                break;
            }
            dropped += 1;
            continue;
        }
        kept.push(piece);
        budget -= pw;
    }
    // the reservation is what pays for this
    let mut hints_text = kept.join("");
    if dropped > 0 {
        hints_text.push_str(" \u{2026}");
    }
    FooterLayout {
        hints: hints_text,
        status,
        dropped,
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// the width at which the Nth essential can first fit, given the ones
    /// before it (invariants.test.ts:932)
    fn essential_cost(n: usize) -> usize {
        let essential: Vec<&Hint> = HINTS.iter().filter(|h| h.essential).collect();
        let sum: usize = essential[..n]
            .iter()
            .map(|h| display_width(&format!("{} {}", h.keys, h.label)))
            .sum();
        sum + display_width(SEP) * (n - 1)
    }

    /// the TS test's `rendered` composite: the whole row's width including the
    /// status and its separator
    fn row_width(out: &FooterLayout) -> usize {
        display_width(&out.hints)
            + if out.status.is_empty() {
                0
            } else {
                display_width(&out.status) + 3
            }
    }

    const TABS: [&str; 10] = [
        "home",
        "graphs",
        "harnesses",
        "providers",
        "models",
        "projects",
        "sessions",
        "health",
        "flex",
        "help",
    ];

    #[test]
    fn quit_and_help_are_marked_essential() {
        let essential: Vec<&str> = HINTS
            .iter()
            .filter(|h| h.essential)
            .map(|h| h.keys)
            .collect();
        assert!(essential.contains(&"[q]"));
        assert!(essential.contains(&"[?]"));
    }

    #[test]
    fn hints_are_scoped_to_the_views_where_the_key_does_something() {
        // [s] sort never changed the projects table, [ ] graph only works in
        // graphs — a hint for a dead key trains the reader to ignore the row
        let keys_on = |tab: &str| -> Vec<&'static str> {
            hints_for_tab(HINTS, tab).iter().map(|h| h.keys).collect()
        };
        assert!(!keys_on("home").contains(&"[s]"));
        assert!(keys_on("home").contains(&"\u{23ce}"));
        assert!(!keys_on("projects").contains(&"[s]"));
        assert!(keys_on("projects").contains(&"[j/k]"));
        assert!(keys_on("models").contains(&"[s]"));
        assert!(keys_on("sessions").contains(&"[/]"));
        assert!(!keys_on("home").contains(&"[/]"));
        assert!(keys_on("graphs").contains(&"[ ]"));
        assert!(keys_on("graphs").contains(&"\u{2190}\u{2192}"));
        for tab in TABS {
            assert!(keys_on(tab).contains(&"[q]"), "{tab}");
            assert!(keys_on(tab).contains(&"[t]"), "{tab}");
        }
        for tab in TABS.iter().filter(|t| **t != "graphs") {
            assert!(!keys_on(tab).contains(&"[ ]"), "{tab}");
            assert_eq!(
                keys_on(tab).contains(&"\u{2190}\u{2192}"),
                matches!(*tab, "home" | "harnesses" | "flex"),
                "{tab}"
            );
        }
    }

    #[test]
    fn every_essential_appears_at_exactly_the_widths_it_can_physically_fit() {
        // The earlier test only checked quit, which passes even when the status
        // crowds out refresh — the real bug. Sweep all of them, and require
        // that an essential shows up the moment the row is wide enough, so the
        // status can never win. (invariants.test.ts:940)
        let essential: Vec<String> = HINTS
            .iter()
            .filter(|h| h.essential)
            .map(|h| format!("{} {}", h.keys, h.label))
            .collect();
        for tab in TABS {
            for active_only in [false, true] {
                for (n, hint) in essential.iter().enumerate() {
                    let first_possible = essential_cost(n + 1) + 2;
                    for w in 60..=400 {
                        let out = footer_at(w, tab, active_only, "read-only local", HINTS);
                        if w >= first_possible {
                            assert!(
                                out.hints.contains(hint.as_str()),
                                "{tab} {active_only} @{w} should fit {hint}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_row_never_exceeds_its_width() {
        for tab in TABS {
            for active_only in [false, true] {
                for w in 8..=400 {
                    let out = footer_at(w, tab, active_only, "read-only local", HINTS);
                    assert!(row_width(&out) <= w, "{tab} {active_only} @{w}: {out:?}");
                }
            }
        }
    }

    #[test]
    fn a_hint_is_never_shown_after_an_essential_was_dropped() {
        // The loop used to `continue` past an essential that did not fit, which
        // let a later SHORTER non-essential squeeze in: the row rendered
        // `[g/G] ends` while hiding `[r] refresh`, inverting the documented
        // priority. Once an essential does not fit, nothing after it may
        // appear. (invariants.test.ts:974)
        for tab in TABS {
            for active_only in [false, true] {
                for w in 8..=400 {
                    let out = footer_at(w, tab, active_only, "read-only local", HINTS);
                    let scoped = hints_for_tab(HINTS, tab);
                    let first_lost = scoped.iter().position(|h| {
                        h.essential && !out.hints.contains(&format!("{} {}", h.keys, h.label))
                    });
                    let Some(first_lost) = first_lost else {
                        continue;
                    };
                    for h in scoped.iter().skip(first_lost + 1) {
                        let piece = format!("{} {}", h.keys, h.label);
                        assert!(
                            !out.hints.contains(&piece),
                            "{tab} {active_only} @{w} shows {piece} past a dropped essential"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn quit_is_shown_at_every_renderable_width() {
        // `[q] quit` is 8 columns and the row reserves 2 for the ellipsis, so
        // 10 is the narrowest row that can hold it. The app never renders below
        // 60 anyway. (invariants.test.ts:1013)
        for w in 10..=400 {
            let out = footer_at(w, "home", false, "read-only local", HINTS);
            assert!(out.hints.contains("[q] quit"), "{w} cols: {out:?}");
        }
    }

    #[test]
    fn help_is_shown_as_soon_as_quit_and_help_can_fit() {
        // 8 + 3 + 8 + 2 = 21 columns is the real threshold
        for w in 21..=400 {
            let out = footer_at(w, "home", false, "read-only local", HINTS);
            assert!(out.hints.contains("[?] help"), "{w} cols: {out:?}");
        }
    }

    #[test]
    fn the_status_yields_before_any_essential_does() {
        for tab in TABS {
            for active_only in [false, true] {
                for w in 8..=400 {
                    let out = footer_at(w, tab, active_only, "read-only local", HINTS);
                    if out.status.is_empty() {
                        continue;
                    }
                    for h in HINTS.iter().filter(|h| h.essential) {
                        let piece = format!("{} {}", h.keys, h.label);
                        assert!(
                            out.hints.contains(&piece),
                            "{tab} {active_only} @{w} kept the status but lost {piece}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_ellipsis_appears_only_when_something_was_actually_dropped() {
        for w in 8..=400 {
            let out = footer_at(w, "home", false, "read-only local", HINTS);
            assert_eq!(
                out.hints.contains('\u{2026}'),
                out.dropped > 0,
                "{w} cols: {out:?}"
            );
        }
    }

    #[test]
    fn the_full_hint_set_is_offered_once_the_terminal_is_wide_enough() {
        for tab in TABS {
            let out = footer_at(200, tab, true, "read-only local", HINTS);
            for h in hints_for_tab(HINTS, tab) {
                let piece = format!("{} {}", h.keys, h.label);
                assert!(out.hints.contains(&piece), "{tab}: {piece}");
            }
            assert_eq!(out.dropped, 0, "{tab}");
        }
    }

    #[test]
    fn layout_is_measured_in_display_columns_not_utf16_units() {
        // a tab name is typed `string`; a CJK one is 2 columns per character
        for tab in ["\u{307b}\u{3052}", "\u{1b}[31mred\u{1b}[0m"] {
            for w in 8..=200 {
                let out = footer_at(w, tab, false, "read-only local", HINTS);
                assert!(row_width(&out) <= w, "{tab} @{w}: {out:?}");
            }
        }
    }

    #[test]
    fn no_hint_is_separated_by_a_doubled_space() {
        for tab in TABS {
            for active_only in [false, true] {
                for w in (8..=200).step_by(7) {
                    let out = footer_at(w, tab, active_only, "read-only local", HINTS);
                    assert!(!out.hints.contains(" \u{b7}  "), "{tab} @{w}");
                    assert!(!out.status.contains("  "), "{tab} @{w}");
                }
            }
        }
    }
}
