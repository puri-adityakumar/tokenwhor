# Repository Guidelines

Tokenwhor is a local-first Rust workspace (Edition 2024, MSRV 1.89) that tracks token usage and cost across 18 AI coding harnesses via a macOS GPUI desktop/menu-bar app (`tokenwhor-desktop`), a Ratatui TUI/CLI (`tokenwhor-cli`), and an optional PostgreSQL sync server (`tokenwhor-server`).

## Commands

Run from the repository root:

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

- Single test: `cargo test --locked -p <crate> <test_name>`
- Postgres sync contract test (requires a disposable DB named `tokenwhor_test` or `tokenwhor_test_*`; never reads `DATABASE_URL`):
  ```sh
  TOKENWHOR_ISOLATED_TEST_DATABASE_URL="postgres://..." cargo test --locked -p tokenwhor-server --test postgres_contract -- --ignored
  ```
- macOS desktop bundle (`~/Applications/Tokenwhor.app`): `./scripts/install-macos.sh`
- Formatting uses stable `rustfmt` configured in `rustfmt.toml` (max width 100, Unix newlines).

## Workspace Rules

- `Cargo.toml` sets `default-members = ["crates/tokenwhor-cli"]`; pass `--workspace` for full-repo builds, lints, and tests.
- `tokenwhor-desktop` is macOS-only; non-macOS targets compile a stub `main` so Linux CI passes.
- Harness collectors (`crates/tokenwhor-harnesses`) execute read-only inside timed child subprocesses (`--collect <id>`); never mutate agent logs or databases.
- When making a major change to either the GPUI desktop UI (`crates/tokenwhor-desktop`) or the Ratatui TUI (`crates/tokenwhor-cli/src/tui`), suggest the corresponding change for the other UI and leave that decision to the user.

## Pre-Commit & Git

- Run `fmt`, `clippy`, and `test` before committing; fix all failures before finishing.
- Use single-line conventional commits: `<type>(<scope>): <description>`, with no body or trailers.

## Security & Privacy

- Never commit `.env`, `cloud-device.json`, `*.sqlite`, or local token/URL files.
- Cloud sync snapshots (`crates/tokenwhor-sync/src/snapshot.rs`) must omit prompts, session titles, project paths, and raw session or account identifiers.

## Maintenance

- If a change adds crates, scripts, or mandatory checks, note the drift and ask the maintainer before updating this file.
