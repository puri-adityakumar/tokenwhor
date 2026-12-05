# tokenwhor

Tokenwhor is a local-first Rust CLI for tracking token usage and cost across
18 AI coding harnesses. Explore usage in the terminal, in the desktop dashboard,
or from the system tray. Export usage as JSON, an ANSI stats card, or
a self-contained HTML report.

**Beta · `0.1.0-beta.1`**

## Install from source

Use Rust 1.89 or later and a C toolchain for the bundled SQLite build.

```sh
git clone https://github.com/puri-adityakumar/tokenwhor.git
cd tokenwhor
cargo install --locked --path crates/tokenwhor-cli
tokenwhor-rs --setup
```

Choose **Use locally** to open the terminal dashboard, or run `tokenwhor-rs`
directly. **Choose sources** prints a command that scans only the selected
harnesses. In the dashboard, press `2` for Graphs, `[` and `]` to switch
charts, or `?` for keyboard shortcuts. The Health view shows scan status
and data coverage.

| Command | What it does |
| --- | --- |
| `tokenwhor-rs --watch` | Refresh the dashboard every 30 seconds |
| `tokenwhor-rs --json --days 7` | Print seven days of aggregate usage as JSON |
| `tokenwhor-rs --card` | Print an ANSI stats card |
| `tokenwhor-rs --html --out usage.html` | Write a standalone HTML report |
| `tokenwhor-rs sync` | Scan all sources, retain usage, and refresh the local summary and backup |
| `tokenwhor-rs import PATH` | Import a JSON backup or legacy SQLite history |
| `tokenwhor-rs service install` | Schedule sync with launchd on macOS |

Run `tokenwhor-rs --help` for the available flags and subcommands.

## Desktop dashboard and tray widget

```sh
cargo install --locked --path crates/tokenwhor-desktop
tokenwhor-desktop
tokenwhor-desktop --menu-bar
```

The first command after installation opens the dashboard. The second puts the
stepped mark in the macOS menu bar, Windows notification area, or Linux
system tray. Click the mark to see this device’s usage. **Inspect** opens the
selected harness and **Dashboard** opens the overview. Both modes accept
`--offline`, `--no-history`, `--device`, and `--sources`.

On Linux, the dashboard uses Vulkan with X11 or Wayland. The widget also
needs a desktop panel that hosts StatusNotifierItem icons, such as KDE Plasma
or XFCE with the Status Tray plugin. See the [Ubuntu build dependencies](.github/native/install-linux-build-deps.sh).
On Windows, build with the MSVC Rust toolchain and Windows SDK. If the shader
compiler is outside your PATH, set `GPUI_FXC_PATH` to the SDK’s `fxc.exe`.

The terminal starts with the last seven days. Press `f` to change the totals
range, `m` to cycle graph metrics, and `x` to cycle token sources. Press `p`
to cycle chart and emblem textures, or set `TOKENWHOR_PATTERN=bayer` or
`TOKENWHOR_PATTERN=radial` before launching either binary.

## Supported sources

Amp, Claude Code, Cline, Codebuff, Codex CLI, Command Code, Crush, Droid
(Factory), Gemini CLI, Goose, Grok CLI, Hermes, Kimi CLI, OpenCode, Pi,
Qwen Code, ZCode, and Zed. Readers use local harness files in read-only
mode. Costs use reported amounts where available and list-price estimates
where pricing is known. The dashboard flags gaps in coverage.

## Local history and optional device sync

The viewer retains usage observations in SQLite so totals can survive source
log pruning. The database is at
`~/Library/Application Support/tokenwhor-rs/history-v2.sqlite` on macOS,
`${XDG_DATA_HOME:-$HOME/.local/share}/tokenwhor-rs/history-v2.sqlite` on Linux,
and `%APPDATA%\tokenwhor-rs\history-v2.sqlite` on Windows.
Set `TOKENWHOR_DATA_DIR` to choose a different location. Use `--offline` to
keep local and cached history without cloud requests, or `--no-history` for a
live scan without retained history or cloud sync.

Cloud sync is off by default. To combine your own devices, deploy the optional
[Rust sync service](crates/tokenwhor-server/README.md) with PostgreSQL (a root
`render.yaml` Blueprint and `.env.example` are included). Generate a short-lived
one-time pairing code with `tokenwhor-rs cloud pair-code create` and enroll each
device through **Connect a device** in `--setup` or `tokenwhor-rs cloud enroll`.
Enrolled devices sync on viewer use or explicit `sync`. Select `--device this`,
`--device all`, or `--device DEVICE_ID`. Usage is additive across devices, so
copies of the same source logs on two devices can count twice.

Sync snapshots omit prompts, session titles, project paths and raw account or
session identifiers. Usage totals and derived identifiers are visible to the
server and enrolled devices. The server can also publish aggregate JSON and
SVG cards when public sharing is enabled.

## Development

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

The fixture suite covers all 18 collectors. CI also runs the sync contract
against a disposable PostgreSQL database.

[Changelog](CHANGELOG.md) · [GitHub issues](https://github.com/puri-adityakumar/tokenwhor/issues) · [MIT license](LICENSE)

### First launch and local macOS installation

Run `./scripts/install-macos.sh` from this checkout to build, ad-hoc sign and install `~/Applications/Tokenwhor.app`. Open the app from Finder or run `open ~/Applications/Tokenwhor.app`.

The desktop app and plain interactive `tokenwhor-rs` guide you through storage, agent discovery and your local profile. To recover a missing source, choose **Add or locate an agent** and supply the agent’s data file or folder. A detected location can have no sessions yet. If earlier local history is present, the Profile step offers to import it. Review your choices before saving or enrolling.

Reopen setup through **Settings** on desktop, **F2** in the terminal dashboard, or `tokenwhor-rs --setup`. Explicit viewer flags, noninteractive reports, subcommands and the menu-bar widget keep their direct entry points.
