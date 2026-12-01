//! Colour flag normalisation, ported from `apps/cli/src/lib/color-flags.ts`.
//!
//! "NO IMPORTS — deliberately" in TS (an ESM evaluation-order hazard with
//! `theme.ts`); here it stays a leaf module for the same reason: nothing may
//! read the resolved level before argv/env have been consulted. The TUI (P6)
//! consumes it; P4 only needs the decision to exist so `--color`, `--mono`,
//! `NO_COLOR` and `TERM=dumb` are honoured from day one.

/// Level the user asked for via a flag value (TS `parseLevel`): NAMED values
/// first — `--color=16` means "16 colours", not "level 16".
pub fn parse_level(v: Option<&str>) -> Option<u8> {
    let v = v?;
    match v.to_lowercase().as_str() {
        // 'truecolor' is not in the TS table (it fell through to parseInt and
        // became "no opinion"); accepted here as the obvious spelling — see
        // the task's --color=16|256|truecolor surface.
        "" | "true" | "truecolor" | "always" | "24bit" | "24" | "3" => Some(3),
        "256" => Some(2),
        "16" => Some(1),
        "none" | "off" => Some(0),
        "false" | "never" => Some(0),
        _ => {
            let n: i64 = v.parse().ok()?;
            u8::try_from(n.clamp(0, 3)).ok()
        }
    }
}

fn flag_value(argv: &[String], name: &str) -> Option<String> {
    argv.iter()
        .find(|a| a == &name || a.starts_with(&format!("{name}=")))
        .map(|hit| {
            if let Some(pos) = hit.find('=') {
                hit[pos + 1..].to_string()
            } else {
                String::new()
            }
        })
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn env_set(name: &str) -> bool {
    std::env::var_os(name).is_some()
}

/// The level the user asked for, or None for "no opinion".
/// 0 = none, 1 = ansi16, 2 = ansi256, 3 = truecolor (TS `requestedLevel`).
pub fn requested_level(argv: &[String]) -> Option<u8> {
    if argv.iter().any(|a| a == "--no-color" || a == "--mono") {
        return Some(0);
    }
    if let Some(level) = parse_level(flag_value(argv, "--color").as_deref()) {
        return Some(level);
    }
    if env("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return Some(0);
    }
    if let Some(level) = parse_level(env("FORCE_COLOR").as_deref()) {
        return Some(level);
    }
    if env("TERM").as_deref() == Some("dumb") {
        return Some(0);
    }
    None
}

/// Did the user say anything about colour at all? (TS `colorFlagGiven` — the
/// `--card` path only force-colours when this is false.)
pub fn color_flag_given(argv: &[String]) -> bool {
    argv.iter()
        .any(|a| a == "--no-color" || a == "--mono" || a == "--color" || a.starts_with("--color="))
        || env_set("NO_COLOR")
        || env_set("FORCE_COLOR")
}

/// What the terminal itself appears to support (TS `sniffLevel`).
pub fn sniff_level(
    force_color: Option<&str>,
    colorterm: Option<&str>,
    term: Option<&str>,
    is_tty: bool,
) -> u8 {
    if term == Some("dumb") {
        return 0;
    }
    if env("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return 0;
    }
    if let Some(level) = parse_level(force_color) {
        return level;
    }
    let ct = colorterm.unwrap_or("").to_lowercase();
    if ct.contains("truecolor") || ct.contains("24bit") {
        return 3;
    }
    if term.unwrap_or("").contains("256") {
        return 2;
    }
    if is_tty { 1 } else { 0 }
}

/// Resolve the effective colour depth for this run. `None` = no colour
/// (nothing in P4 renders colour; the JSON path must never emit escapes).
pub fn effective_level(argv: &[String], is_tty: bool) -> Option<u8> {
    match requested_level(argv) {
        Some(0) | None => None,
        Some(want) => {
            let inferred = sniff_level(
                None,
                env("COLORTERM").as_deref(),
                env("TERM").as_deref(),
                is_tty,
            );
            (want > inferred).then_some(want).or(Some(inferred))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn named_values_first_16_means_16_colours() {
        // color-flags.ts:23 — Number.parseInt('16') is 16, clamping to 3 made
        // --color=16 behave exactly like --color
        assert_eq!(parse_level(Some("16")), Some(1));
        assert_eq!(parse_level(Some("256")), Some(2));
        assert_eq!(parse_level(Some("truecolor")), Some(3));
        assert_eq!(parse_level(Some("24")), Some(3));
        assert_eq!(parse_level(Some("")), Some(3));
        assert_eq!(parse_level(Some("none")), Some(0));
        assert_eq!(parse_level(Some("false")), Some(0));
        assert_eq!(parse_level(Some("7")), Some(3)); // numeric clamps 0-3
        assert_eq!(parse_level(Some("garbage")), None);
        assert_eq!(parse_level(None), None);
    }

    /// One test on purpose: it mutates NO_COLOR/FORCE_COLOR/TERM, and the
    /// lib test runner is multi-threaded — two env-mutating tests race.
    /// The ambient env (e.g. TERM=dumb under a test harness) is pinned
    /// first so the "no opinion" baseline is real.
    #[test]
    fn flags_env_and_term_resolve_in_the_ts_order() {
        // SAFETY: the only env-mutating test in this crate (see above).
        unsafe {
            std::env::remove_var("NO_COLOR");
            std::env::remove_var("FORCE_COLOR");
            std::env::set_var("TERM", "xterm-256color");
        }
        let none: Vec<String> = vec![];
        assert_eq!(requested_level(&none), None);
        assert_eq!(requested_level(&argv(&["--mono"])), Some(0));
        assert_eq!(requested_level(&argv(&["--no-color"])), Some(0));
        assert_eq!(requested_level(&argv(&["--color=16"])), Some(1));
        assert_eq!(requested_level(&argv(&["--color"])), Some(3));
        // NO_COLOR beats TERM, flag beats NO_COLOR
        // SAFETY: the only env-mutating test in this crate (see above).
        unsafe {
            std::env::set_var("NO_COLOR", "1");
        }
        assert_eq!(requested_level(&argv(&["--color=16"])), Some(1));
        assert_eq!(requested_level(&none), Some(0));
        unsafe {
            std::env::set_var("FORCE_COLOR", "256");
            std::env::remove_var("NO_COLOR");
        }
        assert_eq!(requested_level(&none), Some(2));
        unsafe {
            std::env::set_var("TERM", "dumb");
            std::env::remove_var("FORCE_COLOR");
        }
        assert_eq!(requested_level(&none), Some(0));
        // colorFlagGiven never consults TERM (color-flags.ts:63) — only a
        // flag, NO_COLOR or FORCE_COLOR makes it true
        assert!(!color_flag_given(&none));
        unsafe {
            std::env::set_var("NO_COLOR", "1");
        }
        assert!(color_flag_given(&none));
        unsafe {
            std::env::remove_var("NO_COLOR");
            std::env::remove_var("TERM");
        }
        // TERM gone entirely: still "no opinion", and no colour was ever asked
        assert!(!color_flag_given(&none));
        assert_eq!(requested_level(&none), None);
        assert_eq!(
            sniff_level(None, Some("Truecolor"), Some("xterm"), false),
            3
        );
        assert_eq!(sniff_level(None, None, Some("xterm-256color"), false), 2);
        assert_eq!(sniff_level(None, None, Some("xterm"), true), 1);
        assert_eq!(sniff_level(None, None, Some("xterm"), false), 0);
        assert_eq!(sniff_level(Some("0"), Some("truecolor"), None, true), 0);
    }
}
