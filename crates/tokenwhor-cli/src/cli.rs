//! The argument surface, 1:1 with the TS `apps/cli/src/cli.ts`.
//!
//! clap carries the flag grammar (names, aliases, `=`-forms); the TS-specific
//! semantics — `--days needs a positive integer` validation, `--sources`
//! typo reporting, empty-string-is-absent `--out` — are ported on top so the
//! error TEXTS and exit codes match the TS tool, not clap's defaults.

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use tokenwhor_core::types::{HARNESS_IDS, HarnessId};

/// The registry every `--sources` name is checked against (TS `VALID`).
pub const VALID: [&str; 18] = HARNESS_IDS;

/// Subcommands. Commands with custom argument handling use the raw remaining
/// argv to preserve their existing messages.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Scan every harness, merge into local history, publish totals.
    #[command(trailing_var_arg = true, allow_hyphen_values = true)]
    Sync { rest: Vec<String> },
    /// Copy earlier history (old history.sqlite or a backup .json) in.
    Import { path: Option<PathBuf> },
    /// Sync at login and on a schedule (launchd on macOS).
    #[command(trailing_var_arg = true, allow_hyphen_values = true)]
    Service { rest: Vec<String> },
    /// Manage opt-in cloud synchronization and enrolled devices.
    #[command(trailing_var_arg = true, allow_hyphen_values = true)]
    Cloud { rest: Vec<String> },
    /// List, rename, or revoke enrolled devices.
    #[command(trailing_var_arg = true, allow_hyphen_values = true)]
    Device { rest: Vec<String> },
}

/// Scan AI coding-harness usage on this machine.
#[derive(Debug, Parser)]
#[command(
    name = "tokenwhor-rs",
    version,
    about = "TUI for AI-harness token consumption",
    propagate_version = true,
    // `--days -5` is a VALUE in the TS tool (positive() then rejects it);
    // without this clap would abort on the flag-looking token first.
    allow_negative_numbers = true,
    after_help = "History stays local unless you connect a device in --setup or run `cloud enroll`. Use --offline to use local and cached data without networking."
)]
pub struct Cli {
    /// Dump aggregate usage as JSON and exit.
    #[arg(long)]
    pub json: bool,

    /// Re-scan every 30s while the TUI is open.
    #[arg(short = 'w', long)]
    pub watch: bool,

    /// Open the setup menu for local use, device enrollment, or source selection.
    #[arg(long)]
    pub setup: bool,

    /// Print the shareable stats card and exit (screenshot bait).
    #[arg(long = "card", alias = "flex")]
    pub card: bool,

    /// Emit a single self-contained HTML report and exit.
    #[arg(long = "html", alias = "web")]
    pub html: bool,

    /// Write the HTML report to this path instead of stdout.
    /// An empty value (a bare `--out`) means stdout, as in the TS tool.
    #[arg(short = 'o', long, value_name = "PATH", num_args = 0..=1, default_missing_value = "")]
    pub out: Option<String>,

    /// Only include the last n days.
    #[arg(long, value_name = "N", num_args = 0..=1, default_missing_value = "")]
    pub days: Option<String>,

    /// Column width for --card (default: terminal width, max 120).
    #[arg(long, value_name = "N", num_args = 0..=1, default_missing_value = "")]
    pub width: Option<String>,

    /// Scan local logs only; do not read or write retained history.
    #[arg(long)]
    pub no_history: bool,

    /// Keep local history and cached cloud data; disable cloud networking.
    #[arg(long)]
    pub offline: bool,

    /// Select local and remote history: this, all, or a device ID.
    #[arg(long, value_name = "this|all|DEVICE_ID", default_value = "all")]
    pub device: String,

    /// Per-harness deadline in milliseconds (default: 15000, hard kill).
    #[arg(long, value_name = "MS", num_args = 0..=1, default_missing_value = "")]
    pub scan_timeout: Option<String>,

    /// Comma list of harnesses to scan (alias: --only).
    #[arg(long, alias = "only", value_name = "LIST", num_args = 0..=1, default_missing_value = "")]
    pub sources: Option<String>,

    /// Colour level: 16, 256 or truecolor (also '' | always | never | 0-3).
    /// Value only via `=`, as in the TS tool.
    #[arg(long, value_name = "LEVEL", num_args = 0..=1, require_equals = true, default_missing_value = "")]
    pub color: Option<String>,

    /// No colour at all.
    #[arg(long)]
    pub no_color: bool,

    /// Monochrome: one weight, no colour (alias of --no-color here).
    #[arg(long)]
    pub mono: bool,

    /// Run one harness collector in-process and print its JSON envelope to
    /// stdout. The scan's subprocess isolation re-executes the binary this
    /// way, one child per harness.
    #[arg(long, value_name = "HARNESS_ID")]
    pub collect: Option<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

/// The validated view of the viewer flags (TS `CliArgs`).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct CliArgs {
    pub json: bool,
    pub watch: bool,
    pub setup: bool,
    /// render only the shareable stats card, no TUI chrome
    pub card: bool,
    /// emit a single self-contained HTML report to stdout
    pub html: bool,
    /// write the HTML report to this path instead of stdout
    pub out: Option<String>,
    pub days: Option<u64>,
    /// terminal width for --card
    pub width: Option<u64>,
    pub only: Option<Vec<HarnessId>>,
    pub local_sources: Option<Vec<HarnessId>>,
    /// disable cloud networking while retaining local and cached history
    pub offline: bool,
    /// scan only; bypass retained history and cloud data
    pub no_history: bool,
    /// this, all, or a server enrolled device ID
    pub device: String,
    pub scan_timeout_ms: Option<u64>,
    /// names that were asked for but are not harnesses
    pub unknown_sources: Vec<String>,
    pub validation_errors: Vec<String>,
}

/// `Number.isSafeInteger` ceiling — `/^\d+$/` can still spell an unsafe one.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// TS `positive` (cli.ts:44): `/^\d+$/`, a safe integer, and `> 0`; anything
/// else pushes `<flag> needs a positive integer` and returns undefined.
/// TS only ever calls it for a flag that APPEARED — `None` here means the
/// flag was absent and is never an error.
fn positive(raw: Option<&str>, flag: &str, errors: &mut Vec<String>) -> Option<u64> {
    // "" (a bare `--days`) is the TS `argv[++i] === undefined` case: it
    // reaches positive() and fails the /^\d+$/ test.
    let raw = raw?;
    let digits_only = !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit());
    match raw.parse::<u64>() {
        Ok(n) if digits_only && n > 0 && n <= MAX_SAFE_INTEGER => Some(n),
        _ => {
            errors.push(format!("{flag} needs a positive integer"));
            None
        }
    }
}

/// TS `takeSources` (cli.ts:34): split, trim, lowercase; keep the rejected
/// names so the caller can say WHICH were wrong. An empty value asks for an
/// EMPTY scan (not "no filter") — same as the TS `filter(Boolean)` result.
fn take_sources(raw: &str) -> (Option<Vec<HarnessId>>, Vec<String>) {
    let asked: Vec<String> = raw
        .split(',')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let only: Vec<HarnessId> = asked
        .iter()
        .filter(|s| VALID.contains(&s.as_str()))
        .map(|s| HarnessId::new(s))
        .collect();
    let unknown: Vec<String> = asked
        .iter()
        .filter(|s| !VALID.contains(&s.as_str()))
        .cloned()
        .collect();
    (Some(only), unknown)
}

impl CliArgs {
    pub(crate) fn stats_options(&self) -> tokenwhor_app::StatsOptions {
        tokenwhor_app::StatsOptions {
            only: self.only.clone(),
            local_sources: self.local_sources.clone(),
            offline: self.offline,
            no_history: self.no_history,
            device: self.device.clone(),
            scan_timeout_ms: self.scan_timeout_ms,
        }
    }
}

/// Validate the clap-parsed flags into [`CliArgs`] (TS `parseArgs` semantics).
pub fn parse_args(cli: &Cli) -> CliArgs {
    let mut args = CliArgs {
        json: cli.json,
        watch: cli.watch,
        setup: cli.setup,
        card: cli.card,
        device: cli.device.clone(),
        html: cli.html,
        ..CliArgs::default()
    };
    args.days = positive(cli.days.as_deref(), "--days", &mut args.validation_errors);
    args.width = positive(cli.width.as_deref(), "--width", &mut args.validation_errors);
    args.scan_timeout_ms = positive(
        cli.scan_timeout.as_deref(),
        "--scan-timeout",
        &mut args.validation_errors,
    );
    // A bare `--out` parses as "" — the TS argv[++i] undefined case — and an
    // empty out means stdout there (`if (args.out)`).
    args.out = match cli.out.as_deref() {
        Some("") | None => None,
        Some(path) => Some(path.to_string()),
    };
    args.offline = cli.offline;
    args.no_history = cli.no_history;
    if args.device.is_empty() {
        args.validation_errors
            .push("--device needs this, all, or a device ID".to_string());
    } else if args.device != "this" && args.device != "all" {
        // Opaque server IDs are validated against cached device metadata once
        // enrolled. Syntax-only validation belongs here; don't reject IDs.
        if args.device.chars().any(char::is_whitespace) {
            args.validation_errors
                .push("--device needs this, all, or a device ID".to_string());
        }
    }
    if let Some(raw) = cli.sources.as_deref() {
        let (only, unknown) = take_sources(raw);
        args.only = only;
        args.unknown_sources = unknown;
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(argv: &[&str]) -> CliArgs {
        let mut cli = Cli::parse_from(std::iter::once("tokenwhor-rs").chain(argv.iter().copied()));
        // subcommands swallow the rest; the viewer path never has one
        assert!(
            cli.command.is_none() || argv.is_empty(),
            "no subcommand expected"
        );
        cli.command = None;
        parse_args(&cli)
    }

    #[test]
    fn the_ts_flag_grammar_parses_one_to_one() {
        let args = parse(&[
            "--json",
            "--watch",
            "--card",
            "--out",
            "report.html",
            "--days=7",
            "--width",
            "100",
            "--offline",
            "--scan-timeout=5000",
            "--sources=zcode,claude",
        ]);
        assert!(args.json && args.watch && args.card && args.offline);
        assert_eq!(args.out.as_deref(), Some("report.html"));
        assert_eq!(args.days, Some(7));
        assert_eq!(args.width, Some(100));
        assert_eq!(args.scan_timeout_ms, Some(5000));
        assert_eq!(
            args.only.as_deref().map(|v| v.len()),
            Some(2),
            "both names are known"
        );
        assert!(args.unknown_sources.is_empty());
    }

    #[test]
    fn aliases_match_the_ts_surface() {
        let args = parse(&[
            "-w",
            "--flex",
            "--web",
            "--only",
            "pi",
            "--no-history",
            "-o",
            "x.html",
        ]);
        assert!(args.watch && args.card && args.html && args.no_history);
        assert!(!args.offline);
        assert_eq!(args.out.as_deref(), Some("x.html"));
        assert_eq!(
            args.only.as_deref().map(|v| v[0].as_str().to_string()),
            Some("pi".to_string())
        );
    }

    #[test]
    fn device_selector_and_history_flags_are_independent() {
        let args = parse(&["--device", "dev-123", "--offline"]);
        assert_eq!(args.device, "dev-123");
        assert!(args.offline);
        assert!(!args.no_history);
        let default = parse(&[]);
        assert_eq!(default.device, "all");
    }

    #[test]
    fn non_positive_integers_collect_the_ts_error_text() {
        let args = parse(&["--days", "x", "--width", "-5", "--scan-timeout", "0"]);
        assert_eq!(
            args.validation_errors,
            vec![
                "--days needs a positive integer".to_string(),
                "--width needs a positive integer".to_string(),
                "--scan-timeout needs a positive integer".to_string(),
            ]
        );
        // a bare --days is the TS "argv[++i] === undefined" case
        assert!(parse(&["--days"]).validation_errors.len() == 1);
        // unsafe integers are rejected, not clamped
        assert!(
            parse(&["--days", "9007199254740992"])
                .validation_errors
                .len()
                == 1
        );
        assert_eq!(
            parse(&["--days", "9007199254740991"]).days,
            Some(MAX_SAFE_INTEGER)
        );
    }

    #[test]
    fn a_typoed_source_is_reported_not_silently_dropped() {
        // cli.ts:23 — a typo used to filter to an empty list, which loadAll
        // read as "no filter" and scanned EVERY harness
        let args = parse(&["--sources", "cdox,zcode"]);
        assert_eq!(args.unknown_sources, vec!["cdox".to_string()]);
        assert_eq!(args.only.as_deref().map(|v| v.len()), Some(1));
        // empty --sources asks for an empty scan, exactly like TS
        let args = parse(&["--sources", ""]);
        assert_eq!(args.only.as_deref().map(|v| v.len()), Some(0));
    }
}
