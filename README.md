# tokenwhor

> **Early beta (`0.x`):** Tokenwhor works today, but it is still in its early stages and actively evolving toward its full vision.

Tokenwhor is a local-first Rust tool for tracking AI coding token usage and cost across 18 coding agents. It keeps your history in local SQLite so totals survive log pruning, and optionally syncs anonymized usage across your own machines through a self-hosted server.

## What's included

Tokenwhor ships as independent installs so you can use just the desktop app, just the terminal tool, or both.

| Component | Binary / App | Platforms | What it does |
| --- | --- | --- | --- |
| **Desktop App** | `Tokenwhor.app` / `tokenwhor-desktop` | macOS, Linux, Windows | Native GPUI dashboard with charts, agent breakdown, device totals, Settings, and configurable reopen auto-refresh (defaults to 3 hours) |
| **Menu-Bar / Tray Widget** | `tokenwhor-desktop --menu-bar` | macOS, Linux, Windows | Compact popup showing this device's usage with one-click handoff into the full dashboard |
| **Terminal UI & CLI** | `tokenwhor-rs` (`tokenwhor-cli`) | macOS, Linux, Windows | Interactive Ratatui TUI (`--watch`), JSON export (`--json`), ANSI stats card (`--card`), and `sync` / `cloud` / `device` subcommands |
| **Cloud Sync Server** | `tokenwhor-server` | Docker / Linux | Optional self-hosted HTTPS API backed by PostgreSQL for private multi-device sync with one-time pairing codes |

## Supported agents

All 18 readers scan local agent data in **read-only mode** inside isolated, timed subprocesses. Costs use reported amounts when present and list-price estimates where pricing is known.

| Agent | `--sources` ID | Agent | `--sources` ID |
| --- | --- | --- | --- |
| Amp | `amp` | Goose | `goose` |
| Claude Code | `claude` | Grok CLI | `grok` |
| Cline | `cline` | Hermes | `hermes` |
| Codebuff | `codebuff` | Kimi CLI | `kimi` |
| Codex CLI | `codex` | OpenCode | `opencode` |
| Command Code | `commandcode` | Pi | `pi` |
| Crush | `crush` | Qwen Code | `qwen` |
| Droid (Factory) | `droid` | ZCode | `zcode` |
| Gemini CLI | `gemini` | Zed | `zed` |

## Install

Choose Homebrew, GitHub Releases, or build from source. Desktop and CLI/TUI install independently and share the same local SQLite history.

### Homebrew (macOS & Linux CLI)

```sh
# Tap this repository once (Homebrew 7+ also requires `brew trust`)
brew tap puri-adityakumar/tokenwhor https://github.com/puri-adityakumar/tokenwhor
brew trust puri-adityakumar/tokenwhor

# CLI + Terminal UI (macOS Apple Silicon & Linux x86_64)
brew install puri-adityakumar/tokenwhor/tokenwhor

# Desktop app + menu-bar widget (macOS Apple Silicon)
brew install --cask --no-quarantine puri-adityakumar/tokenwhor/tokenwhor-desktop
```

To update later:

```sh
brew upgrade puri-adityakumar/tokenwhor/tokenwhor
brew upgrade --cask --no-quarantine puri-adityakumar/tokenwhor/tokenwhor-desktop
```

### GitHub Releases (macOS, Linux, Windows)

Download separate Desktop or CLI/TUI archives (plus `SHA256SUMS.txt`) from [GitHub Releases](https://github.com/puri-adityakumar/tokenwhor/releases):

- **macOS (Apple Silicon):** `Tokenwhor-macos-arm64.dmg` (or `.zip`, Desktop + widget) and `tokenwhor-cli-macos-arm64.tar.gz` (CLI + TUI)
- **Linux (`x86_64`):** `tokenwhor-desktop-linux-x86_64.tar.gz` and `tokenwhor-cli-linux-x86_64.tar.gz`
- **Windows (`x86_64`):** `tokenwhor-desktop-windows-x86_64.exe` (or `.zip`, Desktop + tray) and `tokenwhor-cli-windows-x86_64.zip` (CLI + TUI)

Platform notes for prebuilt desktop downloads:
- **macOS:** Release builds are ad-hoc signed rather than Apple-notarized. Clear quarantine once after downloading through a browser:
  ```sh
  xattr -cr ~/Applications/Tokenwhor.app
  ```
- **Windows:** Unsigned browser downloads show a one-time Windows SmartScreen prompt; click **More info → Run anyway**.
- **Linux:** Runs directly with Vulkan (Wayland or X11). Minimal distros may need `libxkbcommon-x11-0` (Debian/Ubuntu) and a Vulkan driver (`mesa-vulkan-drivers`). Tray mode (`--menu-bar`) needs a StatusNotifierItem-capable panel (KDE Plasma, GNOME with AppIndicator, or XFCE Status Tray).

### From source (setup script)

Requires Rust 1.89+ and a C toolchain (for bundled SQLite).

```sh
git clone https://github.com/puri-adityakumar/tokenwhor.git
cd tokenwhor

# macOS: build, ad-hoc sign, and install ~/Applications/Tokenwhor.app
./scripts/install-macos.sh

# Any OS: build and install the CLI + Terminal UI (~/.cargo/bin/tokenwhor-rs)
cargo install --locked --path crates/tokenwhor-cli

# Linux / Windows: build and install the desktop app
cargo install --locked --path crates/tokenwhor-desktop
```

- **Linux build libraries (Ubuntu/Debian):** `sudo apt-get install -y build-essential pkg-config libfontconfig1-dev libwayland-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev`
- **Windows build note:** Build with the MSVC Rust toolchain and Windows SDK. If `fxc.exe` is not on your `PATH`, set `GPUI_FXC_PATH` to its path.

## Run locally

### Desktop app & menu-bar / tray widget

```sh
open ~/Applications/Tokenwhor.app          # macOS dashboard (or `tokenwhor-desktop` on Linux/Windows)
tokenwhor-desktop --menu-bar               # Menu-bar / system tray widget
```

First launch walks through agent discovery and local profile setup. Click the tray icon to view this device's usage, then choose **Inspect** or **Dashboard** to open the full window. You can change the reopen auto-refresh interval (default: **3 hours**) in **Settings → Connection**.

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
    subgraph DevA["Device A"]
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
- `DATABASE_URL`: PostgreSQL connection string (`sslmode=require`)
- `OWNER_TOKEN`: Random admin secret (at least 32 characters: `openssl rand -hex 32`)

Schema migrations run automatically on startup. See [crates/tokenwhor-server/README.md](crates/tokenwhor-server/README.md) for all API endpoints and operational limits.

### 2. Pair and connect devices

```sh
# On your trusted admin machine, mint a 5-minute one-time pairing code:
TOKENWHOR_OWNER_TOKEN=... tokenwhor-rs cloud pair-code create --url https://your-server.example.com

# On each device you want to connect (or paste the URL + pairing code in Desktop Settings -> Connection):
TOKENWHOR_PAIRING_CODE=XXXX-XXXX-XXXX tokenwhor-rs cloud enroll --url https://your-server.example.com --name "My Machine"
```

Once connected, view combined or per-device usage with `--device all`, `--device this`, or `--device DEVICE_ID` (or the device switcher in Desktop Settings).

## Development

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

## Contributing

Contributions are welcome! Whether it's a bug fix, a new agent collector, or a UI improvement:

1. Fork the repo and create a branch from `main`.
2. Make your changes and run the local checks above (`cargo fmt`, `cargo clippy`, `cargo test`).
3. Use conventional commit messages (for example `feat(harnesses): add reader for ...` or `fix(cli): ...`) — releases and changelogs are generated from commit history via `release-please`.
4. Open a pull request describing what changed and how you verified it.

---

[Changelog](CHANGELOG.md) · [Issues](https://github.com/puri-adityakumar/tokenwhor/issues) · [MIT License](LICENSE)
