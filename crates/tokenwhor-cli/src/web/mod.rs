//! The shareable HTML report (P5), ported from `apps/cli/src/web/`:
//!
//! | Rust | TS |
//! |---|---|
//! | [`payload`] | `web/payload.ts` (the safe-to-share projection) |
//! | [`scrub`] | `scrubText`/`redactPath` from `web/payload.ts` |
//! | [`html`] | `web/html.ts` (one self-contained file) |
//! | [`identity`] | `providerMark`/`providerLabel` from `lib/identity.ts` |
//!
//! `--html` prints the report to stdout; `--out PATH` writes a file. The TS
//! repo's `bun run web` script is `cargo web` here (`.cargo/config.toml`):
//! it writes `usage.html` and, unlike the TS script, does not open a browser.
//!
//! The `web` script equivalent and the report share one rule set: project and
//! harness paths reduce to base names, session titles are scrubbed of
//! absolute paths, URLs and identifier-shaped tokens, and raw session ids are
//! never shipped — while every shown number stays exact.

pub mod html;
pub mod identity;
pub mod payload;
pub mod scrub;

use crate::cli::CliArgs;
use tokenwhor_app::StatsService;

/// `--html` / `--out` (TS index.tsx:45-64): scan once, project, render, and
/// either write the file (with a stderr summary) or print to stdout.
pub fn run_html(args: &CliArgs) -> Result<(), String> {
    let mut service = StatsService::new(args.stats_options());
    let snapshot = service.query(args.days)?;
    let p = payload::build_web_payload(
        &snapshot.aggregate,
        &snapshot.harnesses,
        &snapshot.sessions,
        &snapshot.stats,
        &snapshot.generated_at,
    );
    let document = html::render_html(&p);
    match &args.out {
        Some(out) => {
            // `resolve(process.cwd(), args.out)` — absolute paths stay put.
            let raw = std::path::Path::new(out);
            let path = if raw.is_absolute() {
                raw.to_path_buf()
            } else {
                std::env::current_dir()
                    .map_err(|e| e.to_string())?
                    .join(raw)
            };
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, &document).map_err(|e| e.to_string())?;
            eprintln!(
                "tokenwhor: wrote {} ({} KB)",
                path.display(),
                html::kilobytes(&document)
            );
            eprintln!("  {}", html::html_summary(&p));
        }
        None => {
            use std::io::Write as _;
            std::io::stdout()
                .write_all(document.as_bytes())
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
