# Changelog

## [0.0.1]

- Explore token usage in the native desktop dashboard or open a harness from
  the compact tray widget. Both use the same collection and history as the CLI.
- Switch between Bayer and radial patterns in the terminal dashboard and
  explore daily usage by harness using its keyboard controls.

## [0.1.0-beta.1]

First public beta of the Rust CLI.

- Track usage and cost across 18 coding harnesses. Browse interactive terminal
  charts and scan health, or export JSON, an ANSI card, or a standalone HTML
  report.
- Retain history in local SQLite and import legacy SQLite history or JSON backups.
  Schedule refreshes with launchd on macOS.
- Use interactive setup to start locally, choose sources, or connect a device.
- Optionally self-host the Rust/PostgreSQL sync service for per-device and
  combined totals, offline caching, and public aggregate JSON and SVG cards.
- Build with Rust 1.89 or later. The installed command is `tokenwhor-rs`.

[0.0.1]: https://github.com/puri-adityakumar/tokenwhor/releases/tag/v0.0.1
[0.1.0-beta.1]: https://github.com/puri-adityakumar/tokenwhor/releases/tag/v0.1.0-beta.1
