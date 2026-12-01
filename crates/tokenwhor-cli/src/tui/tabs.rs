//! The view registry — single source of truth, ported from `apps/cli/src/tabs.ts`.
//!
//! The tab bar, the help overlay and the footer hints all read from here. They
//! used to keep their own copies, which is how the help overlay went on listing
//! eight views while the app had nine (TS comment, tabs.ts:1).

/// The views in tab order (TS `TABS`). Views beyond `harnesses`/`providers`
/// exist in the registry from day one so navigation, the tab bar and the help
/// overlay are final; their screens arrive in later P6 slices.
pub const TABS: [&str; 9] = [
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

/// The default view (TS `initialTab ?? 'home'`).
pub const DEFAULT_TAB: &str = "home";

/// Identity glyph per view (TS `TAB_GLYPH`). Unicode escapes on purpose: raw
/// glyph characters have been mangled by tooling before.
pub fn tab_glyph(tab: &str) -> &'static str {
    match tab {
        "home" => "\u{25c6}",
        "graphs" => "\u{2581}",
        "harnesses" => "\u{2318}",
        "providers" => "\u{25ce}",
        "models" => "\u{25c8}",
        "projects" => "\u{25a0}",
        "sessions" => "\u{2261}",
        "health" => "\u{2713}",
        "flex" => "\u{2605}",
        _ => "\u{25aa}",
    }
}

/// The name the sidebar shows; the registry id stays the stable key
/// (TS `TAB_LABEL`).
pub fn tab_label(tab: &str) -> &'static str {
    match tab {
        "home" => "Overview",
        "graphs" => "Graphs",
        "harnesses" => "Harnesses",
        "providers" => "Providers",
        "models" => "Models",
        "projects" => "Projects",
        "sessions" => "Sessions",
        "health" => "Health",
        "flex" => "Flex",
        _ => "Unknown",
    }
}

/// One-line description per view, used by the help overlay (TS `TAB_BLURB`).
pub fn tab_blurb(tab: &str) -> &'static str {
    match tab {
        "home" => "dashboard: totals, leaders, trends",
        "graphs" => "daily tokens, sessions, known cost and day inspector",
        "harnesses" => "per-harness cards and sparklines",
        "providers" => "token share by upstream",
        "models" => "per-model tokens, cost and sources",
        "projects" => "token share by working directory",
        "sessions" => "every session, newest first",
        "health" => "detection, parsed-vs-reported, coverage",
        "flex" => "shareable stats card (also --card)",
        _ => "",
    }
}

/// "1-9" — the key range that selects a view (TS `TAB_KEY_RANGE`).
pub fn tab_key_range() -> String {
    format!("1-{}", TABS.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_matches_the_ts_shape() {
        assert_eq!(
            TABS,
            [
                "home",
                "graphs",
                "harnesses",
                "providers",
                "models",
                "projects",
                "sessions",
                "health",
                "flex"
            ]
        );
        assert_eq!(tab_key_range(), "1-9");
        assert_eq!(tab_glyph("home"), "\u{25c6}");
        assert_eq!(tab_glyph("flex"), "\u{2605}");
        assert_eq!(tab_label("home"), "Overview");
        assert_eq!(tab_blurb("providers"), "token share by upstream");
        // every tab has a label, a glyph and a blurb
        for tab in TABS {
            assert!(!tab_label(tab).is_empty());
            assert!(!tab_glyph(tab).is_empty());
            assert!(!tab_blurb(tab).is_empty());
        }
    }
}
