//! `tokenwhor-rs` — the headless CLI entry point (P4); the ratatui TUI
//! arrives in P6. Binary name deliberately `tokenwhor-rs` so it never fights
//! an installed TS `tokenwhor` on PATH (docs/PLAN.md §"Ground rules").
//!
//! Flow mirrors `apps/cli/src/index.tsx`: subcommands first, then the viewer
//! flags (validation → env → unknown-source guard → help/html/json/card →
//! interactive).

use clap::Parser;
use crossterm::tty::IsTty;

use tokenwhor_cli::cli::{Cli, Command, VALID, parse_args};
use tokenwhor_cli::tui::setup::{self, Choice};

fn main() {
    let cli = Cli::parse();

    // The scan's subprocess isolation re-executes the binary this way, one
    // child per harness; it must answer before anything else runs.
    if let Some(id) = cli.collect.as_deref() {
        std::process::exit(tokenwhor_app::run_collector(id));
    }

    let Some(command) = cli.command else {
        run_viewer(&cli);
        return;
    };
    let code = match command {
        Command::Sync { rest } => tokenwhor_cli::commands::sync::run_sync(&rest),
        Command::Import { rest } => tokenwhor_cli::commands::import::run_import(&rest),
        Command::Service { rest } => tokenwhor_cli::commands::service::run_service(&rest),
        Command::Cloud { rest } => tokenwhor_cli::commands::cloud::run_cloud(&rest),
        Command::Device { rest } => tokenwhor_cli::commands::cloud::run_device(&rest),
    };
    std::process::exit(code);
}

fn run_viewer(cli: &Cli) {
    let mut args = parse_args(cli);
    if !args.validation_errors.is_empty() {
        eprintln!("tokenwhor: {}", args.validation_errors.join("; "));
        std::process::exit(2);
    }
    // Children inherit these, exactly like index.tsx:18-19.
    // SAFETY: single-threaded, before any child is spawned.
    unsafe {
        if args.offline {
            std::env::set_var("TOKENWHOR_OFFLINE", "1");
        }
        if let Some(ms) = args.scan_timeout_ms {
            std::env::set_var("TOKENWHOR_SCAN_TIMEOUT_MS", ms.to_string());
        }
    }

    // A typo'd --sources used to filter to an empty list, which loadAll
    // reads as "no filter" — so --sources=cdox silently scanned EVERY
    // harness (cli.ts:23). Refuse, naming the offenders.
    if !args.unknown_sources.is_empty() {
        let plural = if args.unknown_sources.len() > 1 {
            "es"
        } else {
            ""
        };
        eprintln!(
            "tokenwhor: unknown harness{plural}: {}",
            args.unknown_sources.join(", ")
        );
        eprintln!("known: {}", VALID.join(", "));
        std::process::exit(2);
    }

    if args.html {
        // ONE self-contained file: data inlined as JSON, charts as
        // hand-written SVG, theme as CSS custom properties. No CDN, no build
        // step, no `fetch` — so it works from `file://` on a machine with no
        // network, the same guarantee the TUI makes about the data itself.
        if let Err(err) = tokenwhor_cli::web::run_html(&args) {
            eprintln!("tokenwhor: {err}");
            std::process::exit(1);
        }
        std::process::exit(0);
    }

    if args.json {
        match tokenwhor_cli::stats_service::run_json(&args).and_then(|mut document| {
            document.push('\n');
            tokenwhor_cli::write_stdout(&document)
        }) {
            Ok(()) => std::process::exit(0),
            Err(err) => {
                eprintln!("tokenwhor: {err}");
                std::process::exit(1);
            }
        }
    }

    if args.card {
        // The shareable stats card and exit: no tab bar, no header, no footer,
        // just the card, so a screenshot is clean (index.tsx:84-108).
        // Colour is forced for the share path — but only when the user has not
        // opted out by ANY route: a flag, NO_COLOR, FORCE_COLOR or TERM=dumb.
        let argv: Vec<String> = std::env::args().collect();
        let level = if tokenwhor_cli::color::color_flag_given(&argv) {
            tokenwhor_cli::color::requested_level(&argv).unwrap_or(0)
        } else {
            3
        };
        match tokenwhor_cli::tui::views::flex::print_card(&args, &argv, level) {
            Ok(()) => std::process::exit(0),
            Err(err) => {
                eprintln!("tokenwhor: {err}");
                std::process::exit(1);
            }
        }
    }

    // An interactive TUI needs a TTY on both ends. Without this,
    // `tokenwhor | tee` or any editor task would erase the scrollback.
    if !(std::io::stdout().is_tty() && std::io::stdin().is_tty()) {
        eprintln!(
            "tokenwhor-rs: needs an interactive terminal (stdout and stdin must both be a TTY)."
        );
        eprintln!("For non-interactive use: tokenwhor-rs --json | jq .");
        eprintln!("For a shareable summary:   tokenwhor-rs --card");
        if args.setup {
            eprintln!(
                "For scripted device enrollment, run tokenwhor-rs cloud enroll --url URL --owner-token-file PATH"
            );
        }
        std::process::exit(2);
    }

    if args.setup {
        match setup::run(&args) {
            Ok(Choice::Local) => {
                args.offline = true;
                args.device = "this".into();
            }
            Ok(Choice::Connect {
                url,
                name,
                owner_token,
            }) => {
                std::process::exit(tokenwhor_cli::commands::cloud::enroll_device(
                    url,
                    &name,
                    &owner_token,
                ));
            }
            Ok(Choice::Sources(ids)) => {
                let ids: Vec<_> = ids.iter().map(|id| id.as_str()).collect();
                if ids.is_empty() {
                    println!("Enabled: (none)\nRun: tokenwhor-rs --sources=");
                } else {
                    println!(
                        "Enabled: {}\nRun: tokenwhor-rs --sources {}",
                        ids.join(", "),
                        ids.join(",")
                    );
                }
                return;
            }
            Ok(Choice::Cancelled) => return,
            Err(err) => {
                eprintln!("tokenwhor-rs: {err}");
                std::process::exit(1);
            }
        }
    }

    // The argv pre-scan the colour flags make (TS index.tsx passes process.argv
    // straight through; lib.rs carries the module table).
    let argv: Vec<String> = std::env::args().collect();
    if let Err(err) = tokenwhor_cli::tui::run(&args, &argv) {
        eprintln!("tokenwhor-rs: {err}");
        std::process::exit(1);
    }
}
