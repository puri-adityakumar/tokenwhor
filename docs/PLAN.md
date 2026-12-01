# tokenwhor-rs — build plan

> Historical migration plan. For current development and verification, follow the [Rust workspace README](../README.md#development).


> Historical build plan. The 2026-11-04 decisions supersede the local-only
> hosted-store cuts below: see [SYNC-IMPLEMENTATION.md](SYNC-IMPLEMENTATION.md)
> and the current README. Rust CLI + future GPUI remain the client direction;
> optional Rust/Postgres cloud keeps device histories separate and additive.

Written 2026-10-25 after the handover (`reference/handover.md`, gitignored) and a
full inventory of the TS reference clone (`reference/tokenwhor`, gitignored).
This is the plan the 9-hour workflow build executes against.

## Mission

Ground-up Rust rewrite of `tokenwhor` — **design 1:1 with the TS repo, or better** —
in this fresh workspace. The TS repo is a read-only reference and the parity
oracle. It is never edited.

**Order (from the handover): headless CLI with parity tests → ratatui TUI →
GPUI desktop widget (separate, later).** The parity test is the backbone:
`tokenwhor-rs --json` must match TS `tokenwhor --json`.

## Ground rules

- All work stays in the Rust workspace. The only reads outside
  are the reference clone (inside, gitignored) and system harness data paths the
  collectors scan.
- Binary name during development: `tokenwhor-rs` (never fights installed
  `tokenwhor` on PATH).
- Commits: conventional `<type>(<scope>): <description>`, direct to `main` (fresh
  solo repo — no PR flow yet). `CHANGELOG.md` gets a line under
  `[Unreleased]` for anything users notice; `LOGS.md` gets an entry for
  decisions and course changes.
- Design rules carry over verbatim: one accent + monotone ramp, identity by
  glyph and label never hue, caveats are floors not facts (cost is list price,
  day attribution follows timestamps, failed harnesses make totals LOW and must
  say so), `% of all` means `/ grandTotal` everywhere, cost breakdowns do not
  reconcile by design — never "fix" that.
- **Store decision (user call, 2026-10-25): retained history is a local SQLite
  DB.** No hosted Postgres/Neon, no multi-device sync, zero network. The tool is
  fully offline.

## What exists in the TS repo (port inventory)

| area | TS location | LOC | notes |
|---|---|---|---|
| core (pure) | `packages/core/src` | 1,815 | `aggregate.ts` 812, `types.ts` 288, `history-merge.ts` 262, `format.ts` 240, `normalize/quota/harnesses/summary` ~200 |
| harness infra | `packages/harnesses/src` | 475 | `scan.ts` (subprocess isolation, 4-way parallel, 15s deadline), `pricing.ts` 199 (first-match-wins pattern table + provider multipliers + `costSource`), sqlite/files/usage-buckets/attribution/identity-mappings |
| 18 collectors | `packages/harnesses/src/providers/` | 2,363 | zcode 283, droid-codebuff 216, opencode 211, commandcode 198, hermes 173, zed 160 (zstd SQLite), codex 159, grok 155, cline 140, gemini 118, goose 93, amp 93, jsonl-agents 93 (qwen+kimi), crush 88, claude 76, pi 12 |
| store | `packages/store` | 293 + 2 SQL migrations | Postgres/Neon: `devices`, `sessions` (jsonb), `quotas`, `device_summaries`, `tw_migrations`; RLS per device; embedded migrations |
| headless CLI | `apps/cli/src/cli.ts`, `lib/` | ~1,400 | arg parsing, `stats-service.ts` (StatsSnapshot + hierarchy), `hosted.ts` (loadWithHistory, 6s degrade), `history.ts`, `shell.ts` (launchd), `identity.ts`, backup/paths/device-config |
| HTML report | `apps/cli/src/web/` | 1,353 | `payload.ts` + `html.ts`; self-contained, no network, redaction |
| TUI | `apps/cli/src/App.tsx`, `components/`, `lib/` TUI bits | ~6,300 | 9 views + graph studio (8 graphs) — **redesign in ratatui, not a port** |
| tests | `apps/cli/tests` (14 files), `tests/boundaries`, store tests | — | fixture builders (`S`/`T`), scenarios, invariants vs live data, neon tests skip without `.env.test.local` |

Not present anywhere in the TS repo: econometrics / tokens-per-dollar /
volatility / curve analytics. Out of scope for this port.

## Rust workspace

```
tokenwhor-rs/
├── crates/
│   ├── tokenwhor-core/       # pure domain: types, aggregate, format, merge, quota — no I/O
│   ├── tokenwhor-harnesses/  # 18 collectors + pricing + scan orchestration (rusqlite, zstd)
│   ├── tokenwhor-store/      # local SQLite retained history (rusqlite), embedded migrations
│   └── tokenwhor-cli/        # clap CLI + report + (phase 2) ratatui TUI; bin `tokenwhor-rs`
├── reference/                # gitignored: TS clone + handover
└── docs/
```

Layering is enforced by the Cargo dependency graph itself (core depends on
nothing; harnesses → core; store → core; cli → all) — the TS `boundaries.test.ts`
comes free.

### Tech mapping

| TS | Rust |
|---|---|
| `bun:sqlite` readers | `rusqlite` (bundled), same read-only/WAL/immutable rules |
| Neon/Postgres hosted history (`packages/store`) | **not ported** — replaced by a local SQLite history DB (user call, 2026-10-25); `import` still reads legacy `history.sqlite` + JSON backups |
| React Ink TUI | `ratatui` + `crossterm` (redesign) |
| HTML report | markup/JS as `include_str!` assets baked into the binary |
| `bun test` + `FORCE_COLOR=0..3` matrix | `cargo test`; colour-depth matrix rebuilt for ratatui |
| pty audits (`audit:width`, `audit:keys`) | same approach against the Rust binary (they test the running app, not the language) |
| subprocess collector isolation (`Bun.spawn` collector.ts) | self-exec: `tokenwhor-rs --collect <id>` child process per harness, stdout JSON — survives panics and stalls, 1:1 with TS |
| `Intl` timezone | `chrono` + `chrono-tz` (local `TimeZone` detection) |
| `structuredClone` | `Clone` |
| JSON key order (TS Maps serialize insertion-ordered) | `serde_json` with `preserve_order`, `IndexMap` where TS uses Map — byte-compatibility of `--json` depends on this |

Key crates: `serde`, `serde_json` (preserve_order), `clap` (derive), `rusqlite`, `zstd`, `chrono`, `chrono-tz`, `walkdir`, `sha2` (hashed attribution), `ratatui`, `crossterm`. Fully sync — threads for parallel scans; no sqlx/tokio/network. (The TS CLI's only network traffic was Neon; with the local store there is none, so `--offline` stays as an accepted no-op flag for script parity.)

## Parity strategy (the backbone)

1. `bun` 1.3.9 is on PATH; the reference clone runs `bun install && bun run json`
   once (inside `reference/`, gitignored) to become the live oracle.
2. Golden captures: run `tokenwhor --json --offline` against synthetic harness data
   for any committed fixtures.
3. `cargo test` parity: `tokenwhor-rs --json --offline` vs golden, compared
   structurally (order-insensitive where TS order is unspecified, exact where it
   is), float tolerance only for cost.
4. Collector-level fixtures: port the TS fixture builders (`S`/`T`,
   `scenarios.ts`) to Rust test helpers; every collector gets the same fixture
   cases the TS one has.
5. Use local-only live comparisons to supplement synthetic fixtures.

## The 9-hour workflow

Models: **GLM** (full — design, tricky ports, verification) and **GLM-flash**
(mechanical ports, tables, tests, docs). Every unit of work ends with
`cargo fmt --check && cargo clippy -D warnings && cargo test` green before it
counts as done. The workflow journal caches completed steps, so an amend or
resume never re-pays finished work.

| phase | budget | model | work |
|---|---|---|---|
| P0 scaffold | 25m | GLM | workspace + 4 crates + CI (fmt/clippy/test) + rustfmt.toml + CHANGELOG/LOGS/README stubs + first commit. Gate: `cargo build` green |
| P1 core | 75m | GLM | port types → normalize → aggregate → format → history-merge → quota → summary → harnesses registry, 1:1 from `packages/core/src`; port the TS unit tests and `S`/`T` builders. Gate: core tests green |
| P2 harnesses | 120m | GLM + flash fan-out | infra first (GLM): `scan.rs` (self-exec subprocess, 4-way, 15s deadline), files, sqlite (WAL/immutable rules), usage-buckets, attribution, identity-mappings; pricing table (flash: mechanical). Then collectors in parallel — flash: claude, pi, amp, goose, gemini, cline, crush, jsonl-agents; GLM: zcode, droid-codebuff, opencode, commandcode, hermes, zed (zstd), codex, grok. Gate: per-collector fixture tests + `--json --offline` runs live |
| P3 store | 30m | GLM | local SQLite history DB (app data dir, embedded migrations, sessions/quotas tables minus device/RLS), merge-on-launch read, `sync` writes, `import` legacy `history.sqlite`/JSON backups; `hosted` stays in the `--json` shape as `off` for parity. Gate: store unit tests on temp dirs |
| P4 headless CLI + parity | 60m | GLM | clap surface 1:1 with `cli.ts` (`--json --days --sources --watch --setup --card --html --out --color --mono --scan-timeout` + commands `sync import service`; hosted-history commands `onboard enroll device` are dropped with the Neon store), `stats-service` snapshot + `hierarchy()` output. Gate: **parity harness green vs golden + live TS oracle** |
| P5 HTML report | 45m | GLM | port `payload.ts` + `html.ts`, assets via `include_str!`, redaction rules (paths→basenames, scrub titles, no session ids). Gate: opens from `file://`, no external assets, redaction tests |
| P6 TUI v1 | 120m | GLM ×2 parallel | ratatui app loop, read-only; priority order: overview, harnesses, providers, models, health, sessions, flex card, projects; graph studio is stretch. Themes (Champagne/Braun × dark/light), footer rules (essential hints never dropped, caveat line last to go), 60-col minimum with "widen me", glyph identity, `⚠ N harnesses failed` on every view. Gate: pty smoke render at 60/80/100/120/160 cols, no line overflow |
| P7 audit & polish | 40m | flash + GLM | full gate matrix re-run, README rewritten for the Rust repo, CHANGELOG/LOGS entries, final parity re-run, commit history cleaned up |

Total ≈ 8.6h of the 9h budget; ~40m slack. If time runs short, cut in this
order: graph studio → `--setup` wizard → `service` launchd commands → projects
view. **Never cut: P1–P4 (parity is the product of phase one).**

## Risks / spikes (check early in P2/P6)

- **Zed's zstd-compressed SQLite** — needs zstd decode before rusqlite opens
  it (likely in-memory). Spike in P2, not mid-collector.
- **JSON byte-compatibility** — TS object/Map iteration order must be matched
  (serde_json preserve_order, IndexMap). Parity script must diff exact fields.
- **ratatui width rules** — display columns, not UTF-16 units (CJK/emoji
  project names); one `fit()` truncation helper, never clips a number.
- **launchd plist** (service.ts) — macOS-only; port late (P4 commands), it's
  self-contained.
- **ZCode live counters lower than retained history** — history preserves the
  higher observation, coverage marked partial. Port `history-merge.ts`
  retention semantics.

## "Even better" (only after parity is green)

- One static binary, no runtime deps; parallel rusqlite scans.
- `--json` in a fraction of the TS scan time; `--watch` cheap to keep accurate.
- `--collect <id>` debug command exposed (`tokenwhor-rs --collect zcode` dumps
  one harness result) — the subprocess hook P2 needs anyway.

## Out of scope (this build)

- GPUI desktop widget (phase 3 of the handover, needs its own GPUI+tray spike)
- `apps/web` Next.js dashboard + realm game (moves out separately per handover)
- hosted/multi-device history on Neon — replaced by the local SQLite store
  (user call, 2026-10-25); revisit only if multi-device totals are wanted
- econometrics/analytics extensions (not in the TS repo; separate thread)
- renaming the binary to `tokenwhor` (only at switch-over, user's call)
