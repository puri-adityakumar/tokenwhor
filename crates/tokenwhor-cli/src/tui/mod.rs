//! The ratatui TUI (phase P6): crossterm event loop, tab bar, the footer hint
//! engine, themes, the wide/compact layouts — read-only, fed by the same
//! [`crate::stats_service::StatsSnapshot`] the headless CLI uses.
//!
//! | Rust | TS |
//! |---|---|
//! | [`tabs`] | `apps/cli/src/tabs.ts` — the view registry |
//! | [`footer`] | `apps/cli/src/lib/footer.ts` — the hint layout engine |
//! | [`tabbar`] | `apps/cli/src/lib/tabbar.ts` — the windowed tab bar |
//! | [`shell`] | `apps/cli/src/lib/shell.ts` — sidebar/status-bar geometry |
//! | [`theme`] | `apps/cli/src/theme.ts` + `lib/theme-store.ts` |
//! | [`identity`] | `apps/cli/src/lib/identity.ts` — glyphs, marks, ramps |
//! | [`views`] | `App.tsx` + `components/` — line builders per view |
//! | [`app`] | `App.tsx` — state, key handling, the frame painter |
//!
//! Redesign in ratatui, not a port of the Ink tree (docs/PLAN.md P6): the
//! layout engine is line-builder functions `width -> Vec<Line>` that the frame
//! painter draws verbatim, which is what makes the width guarantee testable
//! with `TestBackend` at 60/80/100/120/160 columns.

pub mod app;
pub mod footer;
pub mod identity;
pub mod setup;
pub mod shell;
pub mod tabbar;
pub mod tabs;
pub mod theme;
pub mod views;

/// run the TUI. `argv` is the raw process argv so the colour flags resolve
/// exactly as the headless paths resolve them.
pub fn run(args: &crate::cli::CliArgs, argv: &[String]) -> Result<(), String> {
    app::run(args, argv)
}
