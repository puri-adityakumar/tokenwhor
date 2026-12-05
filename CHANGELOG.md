# Changelog

## Unreleased

- Explore token usage in the native macOS desktop dashboard or open a harness
  from the compact menu-bar widget. Both use the same collection and history as
  the CLI and Ratatui terminal UI.
- Default desktop auto-refresh on window reopen to 3 hours, with a live setting
  in **Settings → Connection**.
- Add one-time pairing codes, batched sync push queries, automatic Postgres
  reconnection, and a root `render.yaml` Blueprint for self-hosted cloud sync.
- Switch between Bayer and radial patterns in the terminal dashboard and
  explore daily usage by harness using its keyboard controls.
- Trim unused features: removed `--html` web report, `service` (launchd),
  `import`/legacy/backup flows, server public sharing/SVG routes, and
  Linux/Windows desktop tray scaffolding.

## [0.1.0-beta.1]

First public beta of the Rust CLI.

- Track usage and cost across 18 coding harnesses. Browse interactive terminal
  charts and scan health, or export JSON or an ANSI card.
- Retain history in local SQLite.
- Use interactive setup to start locally, choose sources, or connect a device.
- Optionally self-host the Rust/PostgreSQL sync service for per-device and
  combined totals and offline caching.
- Build with Rust 1.89 or later. The installed command is `tokenwhor-rs`.
