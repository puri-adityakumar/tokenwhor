# tokenwhor

Tokenwhor is a local-first Rust tool for tracking AI coding token usage and cost across 18 coding agents. It keeps your history in local SQLite so totals survive log pruning, and optionally syncs anonymized usage across your own machines through a self-hosted server.

## What's included

Tokenwhor ships as independent installs so you can use just the desktop app, just the terminal tool, or both.

| Component | Binary / App | What it does |
| --- | --- | --- |
| **Desktop App** | `Tokenwhor.app` (`tokenwhor-desktop`) | Native macOS GPUI dashboard with charts, agent breakdown, device totals, Settings, and configurable reopen auto-refresh (defaults to 3 hours) |
| **Menu-Bar Widget** | `Tokenwhor.app` (`--menu-bar`) | Compact macOS menu-bar popup showing this Mac's usage with one-click handoff into the full dashboard |
| **Terminal UI & CLI** | `tokenwhor-rs` (`tokenwhor-cli`) | Interactive Ratatui TUI (`--watch`), JSON export (`--json`), ANSI stats card (`--card`), and `sync` / `cloud` / `device` subcommands |
| **Cloud Sync Server** | `tokenwhor-server` | Optional self-hosted HTTPS API backed by PostgreSQL for private multi-device sync with one-time pairing codes |

## Supported agents

All 18 readers scan local agent data in **read-only mode** inside isolated, timed subprocesses. Costs use reported amounts when present and list-price estimates where pricing is known.

| Agent | `--sources` ID | Agent | `--sources` ID |
| --- | --- | --- | --- |
| Amp | `amp` | Hermes | `hermes` |
| Claude Code | `claude` | Kimi CLI | `kimi` |
| Cline | `cline` | OpenCode | `opencode` |
| Codebuff | `codebuff` | Pi | `pi` |
| Codex CLI | `codex` | Qwen Code | `qwen` |
| Command Code | `commandcode` | ZCode | `zcode` |
| Crush | `crush` | Zed | `zed` |
| Droid (Factory) | `droid` | | |
| Gemini CLI | `gemini` | | |
| Goose | `goose` | | |
| Grok CLI | `grok` | | |

## Install

Choose Homebrew, GitHub Releases, or build from source. Desktop and CLI/TUI install independently and share the same local SQLite history.

### Homebrew (macOS)

```sh
# Desktop app + menu-bar widget
brew install --cask --no-quarantine puri-adityakumar/tokenwhor/tokenwhor-desktop

# CLI + Terminal UI
brew install puri-adityakumar/tokenwhor/tokenwhor
```

To update later:

```sh
brew upgrade puri-adityakumar/tokenwhor/tokenwhor
brew upgrade --cask --no-quarantine puri-adityakumar/tokenwhor/tokenwhor-desktop
```

### GitHub Releases

Download the macOS release archive from [GitHub Releases](https://github.com/puri-adityakumar/tokenwhor/releases).

Release builds are ad-hoc signed rather than Apple-notarized. If you download through a browser, clear the macOS quarantine flag once before opening:

```sh
xattr -cr ~/Applications/Tokenwhor.app
```

### From source (setup script)

Requires Rust 1.89+ and a C toolchain (for bundled SQLite).

```sh
git clone https://github.com/puri-adityakumar/tokenwhor.git
cd tokenwhor

# Build, ad-hoc sign, and install ~/Applications/Tokenwhor.app
./scripts/install-macos.sh

# Build and install the CLI + Terminal UI (~/.cargo/bin/tokenwhor-rs)
cargo install --locked --path crates/tokenwhor-cli
```

## Run locally

### Desktop app & menu-bar widget

```sh
open ~/Applications/Tokenwhor.app          # Full dashboard
tokenwhor-desktop --menu-bar               # macOS menu-bar widget
```

First launch walks through agent discovery and local profile setup. Click the menu-bar icon to view this Mac's usage, then choose **Inspect** or **Dashboard** to open the full window. You can change the reopen auto-refresh interval (default: **3 hours**) in **Settings → Connection**.

### Terminal UI & CLI

Run `tokenwhor-rs` with no flags to open the interactive TUI (or `tokenwhor-rs --setup` to configure agents and cloud sync).

| Command | What it does |
| --- | --- |
| `tokenwhor-rs` | Open the interactive terminal dashboard |
| `tokenwhor-rs --watch` | Refresh the TUI every 30 seconds |
| `tokenwhor-rs --json --days 7` | Export seven days of aggregate usage as JSON |
| `tokenwhor-rs --card` | Print a shareable ANSI stats card |
| `tokenwhor-rs sync` | Scan saved sources, update SQLite history, and sync if connected |
| `tokenwhor-rs --offline` | Use local and cached history without cloud requests |
| `tokenwhor-rs --no-history` | Live scan only; bypass local SQLite and cloud sync |
| `tokenwhor-rs --sources codex,claude` | Scan only the listed agents |

Inside the TUI: press `2` for Graphs, `[` and `]` to switch charts, `f` for time range, `m` for metrics, `x` for token sources, `p` to toggle Bayer/radial chart patterns, `F2` for setup, and `?` for all shortcuts.

### Local storage

Retained history is stored in SQLite so totals persist after agent log cleanup:
- **macOS:** `~/Library/Application Support/tokenwhor-rs/history-v2.sqlite`
- **Linux:** `${XDG_DATA_HOME:-$HOME/.local/share}/tokenwhor-rs/history-v2.sqlite`
- **Windows:** `%APPDATA%\tokenwhor-rs\history-v2.sqlite`

Set `TOKENWHOR_DATA_DIR` to override the data directory.

## Multi-device cloud sync (optional)

Cloud sync is off by default. To combine usage across multiple machines, self-host `tokenwhor-server` with a PostgreSQL database (such as Neon).

```mermaid
flowchart LR
    subgraph DevA["Device A (Mac)"]
        A_Logs["18 AI Agents<br/>(read-only)"] --> A_DB["Local SQLite"]
        A_DB --> A_UI["Desktop / Widget / TUI"]
    end

    subgraph Cloud["Your Self-Hosted Sync Server"]
        API["tokenwhor-server<br/>(HTTPS API)"] <--> PG[("PostgreSQL<br/>(e.g. Neon)")]
    end

    subgraph DevB["Device B"]
        B_UI["Desktop / Widget / TUI"] --> B_DB["Local SQLite"]
        B_Logs["18 AI Agents<br/>(read-only)"] --> B_DB
    end

    A_DB -- "1. Strip private fields<br/>2. Push/pull snapshots (device token)" --> API
    B_DB -- "Push/pull snapshots<br/>(device token)" --> API
    Admin["Owner Token<br/>(admin machine)"] -. "Mint one-time pairing code<br/>(XXXX-XXXX-XXXX)" .-> API
```

**Privacy model:** Prompts, session titles, project paths, and raw session/account IDs stay on each machine. Only anonymized usage totals and derived identifiers are uploaded to your server. Usage is additive across devices.

### 1. Deploy the server

Deploy `crates/tokenwhor-server` using the included [Dockerfile](crates/tokenwhor-server/Dockerfile) or [render.yaml](render.yaml). Example platforms include **Render, Vercel, Docker, and Railway**.

Set two required environment variables (see [.env.example](.env.example)):
- `DATABASE_URL` — PostgreSQL connection string (`sslmode=require`)
- `OWNER_TOKEN` — Random admin secret (at least 32 characters: `openssl rand -hex 32`)

Schema migrations run automatically on startup. See [crates/tokenwhor-server/README.md](crates/tokenwhor-server/README.md) for all API endpoints and operational limits.

### 2. Pair and connect devices

```sh
# On your trusted admin machine, mint a 5-minute one-time pairing code:
TOKENWHOR_OWNER_TOKEN=... tokenwhor-rs cloud pair-code create --url https://your-server.example.com

# On each device you want to connect (or paste the URL + pairing code in Desktop Settings -> Connection):
TOKENWHOR_PAIRING_CODE=XXXX-XXXX-XXXX tokenwhor-rs cloud enroll --url https://your-server.example.com --name "My Mac"
```

Once connected, view combined or per-device usage with `--device all`, `--device this`, or `--device DEVICE_ID` (or the device switcher in Desktop Settings).

## Development

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

## Contributing

Contributions and external pull requests are not open right now. You are welcome to use, inspect, and self-host the code under the license below.

---

[Changelog](CHANGELOG.md) · [MIT License](LICENSE)
