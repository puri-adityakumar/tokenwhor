# Decisions and run log

What we decided, why, and what each run showed, newest last. Keep entries
short. Commit hashes are there so you can look things up. (Convention carried
over from the TS repo's `LOGS.md` / `AGENTS.md`.)

## 2026-10-25 — P0 scaffold

- Workspace laid out exactly as `docs/PLAN.md` §"Rust workspace": core (pure,
  serde only) ← harnesses / store ← cli (bin `tokenwhor-rs`). Layering is
  enforced by the Cargo dependency graph, so the TS `tests/boundaries.test.ts`
  guarantee comes free.
- All shared dependency versions hoisted to `[workspace.dependencies]`; member
  crates inherit with `workspace = true`, so later phases add lines, not
  version churn. `ratatui` + `crossterm` are already on the CLI for the same
  reason — P6 would otherwise re-touch `Cargo.toml`.
- `serde_json` carries `preserve_order` workspace-wide: `--json`
  byte-compatibility with the TS oracle depends on insertion-ordered maps.
- The Neon/Postgres store is not ported. Retained history is a local SQLite
  DB (user call, 2026-10-25, recorded in `docs/PLAN.md`); `tokenwhor-store`
  starts life as that local-store crate.
- `.github/workflows/ci.yml` runs the three gates (fmt / clippy `-D warnings`
  / test) on push and PR. The repo has no remote yet, so nothing executes it
  today — it is the documented gate list for when one exists.
- `/.zcode/` (local workflow state) added to `.gitignore` alongside
  `/reference/` so neither can be committed by accident.

## 2026-10-25 — P1 core port

- `packages/core/src` → `crates/tokenwhor-core` 1:1, in the ask's order:
  types → normalize → aggregate → format → history-merge → quota → summary →
  harnesses → testing. Tokens i64, timestamps epoch-ms i64, day keys
  local-time strings.
- **Core's dependency list grew past serde**, deliberately: `indexmap` (the
  ask mandates IndexMap wherever TS uses Map, for `--json` key-order parity),
  `serde_json` (the attribution key is literally `JSON.stringify([...])`), and
  `chrono` (TS `localDayKey`/`dayKey` do implicit local-timezone math via
  `new Date()`; chrono::Local is the only faithful equivalent). All pure
  data/time crates — the no-I/O contract (fs/db/network) is intact, and the
  boundary test that matters (core imports no tokenwhor crate) is enforced by
  the Cargo graph. sha2 stays OUT of core; it is a dev-dependency used only by
  the test fixture `account()`, which reproduces the TS
  `accountFromMetadata` hash.
- `HarnessId` is a transparent string newtype, not an enum: TS's `HarnessId`
  is a string union whose runtime values flow through every map key, and an
  unknown id must behave like any other key rather than be rejected.
- JS numeric semantics reproduced exactly where they differ from Rust:
  `Math.round` = `floor(x+0.5)` (ties toward +∞), `toFixed` tie-picks the
  larger n, `String::localeCompare` ≈ byte compare for model names (noted in
  code where a tie could theoretically reorder).
- Port quirks found and preserved, not fixed: `daySlicesFor` never carries
  per-slice costs, so aggregate's per-slice day-cost branch is dead code in
  TS — and stays dead here; `fmtTokens` doc says "1.2M" but code renders
  "1.23M" — code wins; a day bucket whose slices all had null cost reports
  $0.00, not null.
- Tests: backend.test.ts + invariants.test.ts core paths (31 + 46). The TS
  live-data invariants (run against `loadAll()`) are re-expressed on a
  synthetic corpus until P2 provides scans; null/shape-coercion cases are
  covered by the type system (serde rejects at the boundary) — the TS string
  `"12.50"` cost test is ported as the NaN/inf-cost equivalent. Collector
  parsing, sqlite rules, scan orchestration and account mappings are P2;
  stats-service/theme/footer/tabbar are P4/P6; on-disk history (0600,
  user_version) is P3.

## 2026-10-25 — P2a harness infrastructure

- `packages/harnesses/src` minus the collectors →
  `crates/tokenwhor-harnesses`, 1:1: scan (subprocess isolation), sqlite,
  sqlite-identity, files, usage-buckets, attribution, identity-mappings,
  pricing, providers/{registry,collector,index}. All 18 harness ids and their
  probe paths are in `registry.rs`; `Provider.collect: Option<CollectFn>` is
  `None` for all of them until P2b, and `--collect <id>` answers
  `{"error":"Harness collector not yet ported"}` (exit 1) in the meantime —
  a deliberate temporary state, replaced when the first collector lands.
- **Pricing tables verified byte-identical to the TS source** (48 PRICING
  patterns in order with all five price fields; 20 PROVIDER_MULTIPLIER
  entries in order), by a script diffing the two sources. The z.ai
  `builtin:`/`account:` coding-plan aliases retain the regression test for
  incorrect list-price charges.
  Account ids hash byte-identically to the TS implementation (checked
  against reference bun), so mappings/history survive the rewrite.
- **SQLite open strategy deviates from the TS code, on the TS repo's own
  authority.** bun/macOS fails a plain read-only open of a WAL database with
  no `-shm`, so TS tries plain first and falls back to `immutable=1`. The
  bundled rusqlite SQLite (≥3.22) is the TS repo's "Linux behavior": the
  plain open *succeeds* and then creates `-wal`/`-shm` beside the harness's
  database — the exact bug TS LOGS.md:73-84 records, with the planned fix
  "when there's no pending WAL, open with immutable=1 straight away". The
  port implements that fix, gated tightly: immutable-first only when the
  file header says WAL mode AND no pending `-wal` frames AND no `-shm`
  coordinator (a live app is never declared immutable — the README rule).
  Live-database reads keep the plain path with one consistent read
  transaction; a pending WAL is never ignored; a torn state fails visibly.
- Port bugs caught by tests during this phase: failure results must also go
  through `normalize_result` (TS `finish()` always normalizes — coverage was
  missing otherwise); a child that prints its envelope and then hangs must
  still hit the deadline (TS races the timer against
  `Promise.all([output, exited])`, a naive `wait()` blocks forever);
  `hex slice(0,24)` is 24 hex chars, not 24 bytes.
- `map_files` (TS concurrency-8 parse) keeps its worker pool but fills
  results by file slot: the TS version pushed in completion order, which made
  session order nondeterministic; slot-order is the "or better" half of the
  port contract (`--json` byte-stability). `walk_files` sorts directory
  entries for the same reason — TS readdir order was unspecified.
- `LoadOptions` carries only `timeout_ms` for now; the store half
  (`store`/`write`/`storeTimeoutMs`, the 8s degrade) arrives with the P3
  local SQLite store, matching the TS index.ts merge order.

## 2026-10-26 — P3 local SQLite store

- `crates/tokenwhor-store` is the retained history, per the plan's store
  decision: schema columns mirror the hosted `001_init.sql` minus
  `device_id`/RLS (`sessions` PK `(harness, session_key)`, `quotas` PK
  `quota_key`, single-row `summary` for the `device_summaries` totals), with
  the Postgres `tw_migrations` version table and `include_str!`-embedded
  SQL. Merge I/O is `history-pg.ts` 1:1 (two ordered reads per merge, upsert
  with `excluded.observed_at > quotas.observed_at` guard, deletes for
  nulled keys, one transaction per merge with `BEGIN IMMEDIATE` as the
  SQLite analog of `pg_advisory_xact_lock`). The retention brain stays in
  core's `merge_harness`; the store is only I/O around it.
- Deliberate deviation, on the TS repo's own authority: a database whose
  `tw_migrations` version is NEWER than the build refuses to open
  (`UnsupportedSchema`) instead of being written — the guard the TS local
  `history.ts` had for `user_version`, which Postgres-migrate never needed.
- The new DB is `history-v2.sqlite` in the platform data dir
  (`~/Library/Application Support/tokenwhor-rs/` on macOS, `TOKENWHOR_DATA_DIR`
  override kept), NOT `~/.local/share/tokenwhor` where the TS tool lived and
  NOT the name `history.sqlite` — `import`'s no-arg default reads the legacy
  file, and the two must never collide even when the env override points at
  the old directory. File `0600`, directory `0700`: permissions are the RLS.
- Backup keeps the TS `BackupFile` envelope (`version`, `deviceId`,
  `exportedAt`, harnesses of `[key, row]` pairs) so TS-written backups and
  ours import both ways; ours stamps `deviceId: "local"`. Import follows TS
  `import.ts` exactly: `.json` suffix → backup, else legacy SQLite opened
  READ-ONLY (source kept untouched is asserted byte-for-byte in tests);
  buckets become `HarnessResult`s with `installed: false`, coverage
  `missing` and zeroed counts — never normalized, the stored rows are the
  whole story.
- Course change from the P2a note: the `LoadOptions` store half is NOT being
  added to `harnesses::load_all`. TS needed the `HistoryStore` callback there
  because the store was remote and raced an 8s timeout; with a local file the
  merge is a plain call after `load_all` returns (same order: scan →
  mappings → dedupe → merge), which keeps harnesses → core layering intact
  (a store-in-load_all hook would need harnesses to see the store trait).
  `HistoryDb::open_if_present` gives the launch path the TS "unenrolled →
  live scan" degrade; the CLI wires it in P4, where `hosted` stays in the
  `--json` shape as `off`.
- `core::normalize::now_ms` went `pub(crate)` → `pub` (the store stamps
  `summary.updated_at` and import fallbacks with it); it is still the only
  environment read in core.
- Pre-existing gate breakers fixed en route (mechanical, no behavior
  change): `cline.rs` unit-error lint (documented allow), `filter→rfind`,
  redundant closure, unused `PathBuf` imports in `crush.rs`/`goose.rs`
  (test-only re-import). P2's last commits had left
  `clippy --workspace -D warnings` red; it is green again with this phase.

## 2026-10-26 — P4 headless CLI + the parity harness

- **Port bug caught before parity could pass**: `daySlicesFor` had `daily?`
  where TS says `(s.daily ?? []).filter(...)` — a session with no per-request
  slices (the COMMON case: claude, gemini, cline, …) returned "undated"
  instead of landing on its last-active day, emptying `byDay` and inflating
  `undatedTokens`. Integer sums hid it (grand total is conserved either way);
  the flex-stats tests noticed `activeDays = 0`. Fixed in core with two
  regression tests (`backend_core.rs`).
- **A real TS bug worked around, not ported**: `index.tsx` does
  `process.stdout.write(json); process.exit(0)` — past the 64 KiB pipe
  buffer the write goes async and `exit` drops it, so `bun run json | jq .`
  silently truncates large reports when stdout is a pipe. The parity harness captures the oracle's
  stdout on a file descriptor; the Rust side has no such bug (`println!`
  flushes before exit).
- Parity harness rules, decided while diffing live documents:
  - integers exact for stable sources; floats need a 1e-9 relative epsilon
    because TS sums per-session costs in readdir order and the Rust scan in
    sorted order — float addition is not associative, so a cost total wobbles
    its last ulp (~6e-13 relative). Anything real is orders of magnitude
    bigger; the epsilon is 6 orders tighter than the volatile tolerance.
  - `timezone`: TS prints the ICU canonical alias (`Asia/Calcutta`), the Rust
    side the IANA link target (`Asia/Kolkata`). The
    harness normalises both names through node's own `Intl` before comparing.
  - `lastObservedAt` excluded alongside `scannedAt`/`generatedAt`/`syncedAt`
    (all scan wall-clocks), and `hosted` wholesale (PLAN P3: stays `off`).
  - arrays compared order-insensitively: rows by identity key
    (id/day/key/provider/project/harness), scalar rows as multisets — TS's
    `providers[].models` order is readdir-dependent.
  - volatile = {zcode, claude} ∪ installed harnesses whose data path mtime
    is < 5 min old, re-derived every run ("not being written right now").
- **Hosted commands dropped with the hosted store** (per PLAN): `onboard`,
  `enroll` and `device` do not exist in tokenwhor-rs; `sync`/`import` run
  against the local SQLite history with no enrollment gate. The `service`
  agent keeps the TS label `sh.tokenwhor.sync` so installation replaces an
  existing agent.
- `--setup` prints "not implemented in tokenwhor-rs yet" and exits 2 (cut:
  the wizard needs the TUI's interactive surface, P6); same treatment for
  `--html` (P5) and `--card` (P6) so the flag surface is complete now.
- `sync`'s "to <name>" uses the short hostname where the TS tool printed the
  enrolled device name — there is no roster to ask (`hostname -s`, fallback
  "this device"; never fails the sync over a label).
- clap grammar note: unknown flags now error (TS silently ignored them) and
  `--json sync` is a clap error rather than a silently-ignored positional —
  both stricter-than-TS, both "or better". Everything the TS tool ACCEPTS is
  accepted with the same messages and exit codes (`--days x` →
  `tokenwhor: --days needs a positive integer`, exit 2, etc.).
- Oracle wiring: `bun install` ran once in `reference/tokenwhor` (gitignored,
  human shell as required); the harness discovers the invocation from the
  reference ROOT `package.json` (`scripts.json` = `bun apps/cli/src/index.tsx
  --json`), not the apps/cli one — both exist; the root one is canonical.
- Gate status at phase end: `cargo fmt` clean, `cargo clippy --workspace
  --all-targets -- -D warnings` clean, `cargo test --workspace` 16/16 test
  binaries green, `node tests/parity.mjs` PASS for stable,
  volatile, and all-source comparisons.

## 2026-10-26 — P5 self-contained HTML report

- **The CSS and JS are verbatim TS assets, not rewrites.** `report.css` /
  `report.js` are byte copies of the template literals in
  `apps/cli/src/web/html.ts` (the only edit: the two build-time injections
  `${JSON.stringify(TABS)}` / `${JSON.stringify(VIEW_META)}` are written out
  as the literals they produced). Baked in with `include_str!` at
  `crates/tokenwhor-cli/src/web/assets/`; `node --check` parsed the JS and a
  browser walked all 9 views + 4 graph panes with zero console errors (the
  TS `audit:web` probe, run over loopback because the in-app browser cannot
  navigate `file:`; the file:// guarantee itself is the structural
  no-external-refs check, asserted in tests).
- **The redaction regexes are hand-compiled scanners, not a regex crate.**
  `scrub.rs` reimplements each JS pattern from `payload.ts` with JS's exact
  non-`u` semantics (ASCII `\w`/`\d`, the JS `\s` set — which excludes NEL —
  `\b` as exactly-one-side-word, greedy-then-backtrack ends). Verified two
  ways: a 74-string differential run against the TS `scrubText`/
  `redactPath` oracle (90 comparisons, 0 mismatches, including CJK, emoji,
  malformed timestamps, unclosed tags), plus the ported TS unit tests.
- **No `i` flag is easy to miss**: `/Users/…` home paths are matched
  case-SENSITIVELY (the one rule without `i`), while the URL scheme is
  case-insensitive but its localhost test stays case-sensitive — the TS
  pipeline then lets the bare-endpoint rule catch `HTTP://LOCALHOST:1/x`.
  All pinned by tests that were first written wrong (three expectations
  corrected against the oracle, not the implementation).
- **Model names are deliberately NOT scrubbed** (TS payload.ts:365 ships
  them raw — they are product identifiers). The first fixture test named a
  model `sess_deadbeefcafe` and failed the leak check; the fixture was
  wrong, not the port.
- **Payload colours are `var(--share-N)` indices** (theme steps 6/5), never
  hex — asserted in tests. Longest-session headlines the SPAN
  (`max(1, round(ms/86400000))`), titles/errors are UTF-16 `slice(0, n)`
  cuts, session ids never ship, `started` is the UTC day of `startedAt`.
- **`--html` order matches TS index.tsx**: validation → unknown-source guard
  → html (before `--json`), stdout by default, `--out` resolves against cwd
  and mkdir -p's the parent; the stderr summary keeps the TS wording
  (`wrote <path> (<KB> KB)` + one-line summary). `cargo web` is the
  `bun run web` script equivalent minus the browser auto-open.
- **Core API note**: `format::js_round`/`format::to_fixed` went from
  `pub(crate)` to `pub` — the web payload is a JS-numbers surface too.
  Behavior unchanged; `node tests/parity.mjs` re-run PASS after the change.
- Gate status at phase end: `cargo fmt` clean, clippy `-D warnings` clean,
  `cargo test --workspace` 17/17 suites green (189 tests incl. the 11 new
  web tests), parity PASS.

## 2026-10-26 — P6a ratatui TUI foundation

- **The architecture is "pure line builders + a thin painter", not an Ink
  port.** Every screen is `App::screen(width, height) -> Screen` — plain
  `Vec<Line<'static>>` data — and `paint()` only places those lines into
  frame areas. That is what makes the TS `audit:width` pty harness a normal
  Rust test: `tests/tui_render.rs` audits `screen()` at 60/80/100/120/160
  columns (every view, help overlay, failed/clean, active-only/filter states)
  asserting no line exceeds its area, then renders through `TestBackend` and
  checks the chrome actually drew. Width arithmetic is in display columns via
  core `format::display_width`/`fit`, so CJK/emoji project names never
  displace a border; the one truncation helper is core's `fit`.
- **footer.ts, tabbar.ts and shell.ts are verbatim ports with their TS test
  suites** (`invariants.test.ts` footer block, `shell.test.ts`): essential
  hints never dropped, status dropped first, `…` reserved up front, essential
  stop (nothing after a failed essential may render), tab-bar windowing that
  holds still then slides by one. The one signature change: the hint lists
  are parameters, not module globals.
- **Hints for views that do not exist yet are dropped at the app level.** The
  footer/status hint tables stay verbatim, but `live_hints(HINTS, live_tabs)`
  filters out hints scoped only to placeholder views — advertising `[s] sort`
  on a screen that has no table would be a lie about the UI (the TS
  footer.ts:12 rule). The hint lists un-filter as each view lands.
- **Every view carries the `⚠ N harnesses failed · totals are LOW` caveat**
  — overview, harnesses, providers, and the placeholders, in addition to the
  status bar (wide) — because the health view that normally surfaces failed
  readers is itself a placeholder this phase. The harnesses view also gained
  a `detection` list for non-active harnesses (error / installed-but-empty /
  not installed + data path), which is the README's own description of that
  view ("detection status + data paths") and the one place a failed reader
  would otherwise be invisible.
- **Themes are hex-identical to theme.ts**, downgraded through the resolved
  colour depth (truecolor verbatim → nearest xterm-256 → nearest ANSI-16 →
  nothing), with `hasBackgrounds`/`paintsPage` semantics kept (light themes
  paint their page; below 256 colours only the dark pair is offered). The
  theme store is pure (`startup_theme_id(env, file, level)`) so tests never
  touch the process env; `t` cycles and saves `<data dir>/theme`, and
  `TOKENWHOR_THEME` wins for one run. `capVisible`'s 16-colour track fix and
  `rankRamp`/`harnessColorFor`'s cumulative-share banding are ported with
  tests.
- **Two real bugs the audits caught during the build:** (1) the boot spinner
  ran forever because `scanning: true` as the initial state made the first
  `scan()` call hit its own in-flight guard — the scan worker never spawned
  (found by a live pty run; pinned by `the_first_scan_actually_starts`,
  which runs a real scan); (2) `f` cycled the range label without re-deriving
  the snapshot, so the totals stayed on the old range (pinned by
  `f_cycles_the_range_and_rederives_the_snapshot`).
- **Deferred, deliberately:** the block pixel font (`BigNumber`/`Monogram`
  use the bold fallback text), the graphs studio, models/projects/sessions/
  health/flex views, `--setup`, sort cycling — all queued behind the P6
  slices in the plan's priority order. The tab registry, help overlay and
  key surface are final now so later slices add views, not chrome.
- Gate status at phase end: `cargo fmt` clean, clippy `-D warnings` clean,
  `cargo test --workspace` 20/20 suites green (436 tests, +25 TUI/lib +
  12 render-audit), plus a live pty smoke of the binary at 60/80/100/160
  columns verified alternate-screen behavior, quit, navigation, help, theme
  persistence, range, and filtering.

## 2026-10-26 — P6b the TUI view set

- **The five remaining registry views are real now**: models, sessions,
  projects, health and flex. Ported from `ModelsView.tsx`, `SessionsView.tsx`,
  `ProjectsView.tsx`, `HealthView.tsx` and `FlexView.tsx` with the redesign's
  rules kept: identity is glyph + label, colour is the single-hue rank ramp
  over what is actually drawn (the TS projects palette and provider hues are
  gone), and every page view clamps its scroll against the FILTERED rows so
  `G` plus a shrinking filter can never render an empty page.
- **The models table shows the cost's provenance, not just its value.** The
  ask added a `src` column (shown with the detail columns, width ≥ 88):
  `R` reported · `E` estimated · `A` assumed · `?` no list price, sourced
  from the aggregate's weakest-source rollup; `+` after the cost still marks
  a floor. The legend rides at the bottom of the view.
- **Health is the honest screen**: the detection table keeps the TS status
  marks (✓ active · empty · ◇ history · ○ absent · ✗ error) with numbers
  right-aligned, the parsed-vs-reported section shows the pruned-history gap
  as a floor ("the gap is real, not a parse failure"), and the
  day-attribution section (`dayAccuracy` in `--json`) names the harnesses
  whose sessions collapse onto their last-active day. The hosted-history
  section is dropped with the store it described (Rust `HostedInfo` is
  constant `off`).
- **`--card` is the flex view.** `flex_lines` is the one render; the TUI's
  flex tab paints it inside the shell and `tokenwhor-rs --card` prints the
  same lines to stdout as ANSI (forced truecolour unless the user opted out
  by flag, NO_COLOR, FORCE_COLOR or TERM=dumb; `--mono` verified escape-free
  end to end). Width clamps to the TS card band, 60–120 columns. The old
  "not implemented yet (phase P6)" exit is gone.
- **Two real bugs found and fixed on the way:** (1) `to_fixed` — the JS
  `toFixed` port in tokenwhor-core — pushed its zero-fill into the output
  prefix before the decimal split, rendering every cost under $0.10 as
  `$00.1` (`fmt_cost(Some(0.01))` printed `$00.1`; the projects view's
  per-project figures caught it; regression test in core). (2) The wide
  status bar read `STATUS_HINTS` unfiltered, so the graphs keys surfaced on
  the status bar of a build where graphs is a placeholder — the footer
  filtered through `live_tabs`, the status bar now does too
  (`live_status_hints`), and a render test pins that `[ ]`/`←→` appear
  nowhere while graphs is queued.
- **Layout deviations from the TS components, all in the no-overflow
  direction:** `ShareMeter` shares the free columns between label and right
  field (the right field wins its declared width first) instead of
  overflowing below its fixed-width floor; the flex donut legend sizes its
  label column adaptively (the TS floor of 8 overflowed below ~52 columns);
  the heatmap drops its legend below 22 columns and fits its right label;
  the models "how to read this" card is wrapped dim lines (a single fitted
  line cut the legend mid-sentence); the flex partial warning LEADS with
  "these totals are LOW" because at 60 columns a trailing caveat was the
  first thing truncation removed — the caveat must survive. Sessions/health
  keep the TS column floors and are only audited from the app's own 60-column
  floor down.
- **Cut, deliberately: the graph studio** (the eighth tab stays an honest
  placeholder with unadvertised keys). The ask ranks it stretch behind the
  view set; it is ~2,150 lines of TS (8 chart types + the studio shell) and
  every required view plus the gate was already green. It is the first item
  of any follow-up slice, and the charts module (`views/charts.rs`: meter,
  heatmap, donut, `fmt_short`) is built so its graphs reuse these parts.
- Gate status at phase end: `cargo fmt --check` clean, `cargo clippy
  --workspace --all-targets -- -D warnings` clean, `cargo test --workspace`
  green (492 tests across 15 suites, of which +37 lib, +8 render-audit,
  +2 binary-level `--card` are new this slice).

## 2026-10-26 — P7a docs, the store decision and the cuts ledger

- **The store decision, consolidated** (first made by the user 2026-10-25,
  recorded in P0 and implemented in P3): retained history is a **local SQLite
  database**, never a hosted store. Consequences now final across the
  surface: no Neon, no device dimension or RLS — file permissions
  (`0600`/`0700`) are the access control; `--json`'s `hosted` object is
  constant `off`; `--offline`/`--no-history` survive as accepted no-ops for
  script parity (there is nothing remote to avoid — the tool makes zero
  network calls); and `import` is the one bridge from the TS tool's
  `history.sqlite`/backup files, reading both formats and never modifying a
  source.
- **The cuts ledger as of P7a** — what this build deliberately does not do:
  - Hosted store + the `onboard`/`enroll`/`device` commands — dropped with
    Neon per the store decision (PLAN P4); `sync`/`import` run with no
    enrollment gate.
  - Graph studio — cut in P6b as plan-stretch: ~2,150 lines of TS (8 chart
    types + studio shell) behind a view set that was already green. The
    eighth tab stays a placeholder with unadvertised keys, and the charts
    module (`views/charts.rs`) is built so its graphs reuse the
    meter/heatmap/donut parts. First item of any follow-up slice.
  - `--setup` wizard — cut in P4 ("needs the TUI's interactive surface, P6"),
    and P6 shipped without it: it still prints
    `not implemented in tokenwhor-rs yet` and exits 2. The honest status is
    "cut twice"; it and the graph studio are the follow-up queue.
  - TS `bun run audit:keys` — not ported as a committed script. `audit:width`
    became the Rust render audit (`tests/tui_render.rs`, 60–160 columns on
    every view); the key audit ran as a live pty smoke of the real binary
    during P6a instead of landing as a script.
  - `cargo web` writes `usage.html` and never auto-opens a browser (the one
    `bun run web` step dropped).
  - Out of scope per PLAN — not cuts of this build: GPUI desktop widget,
    `apps/web` dashboard + realm game, econometrics extensions, renaming the
    binary to `tokenwhor` (switch-over is the user's call).
- README rewritten for the Rust build: prerequisites, cargo build/run/
  install, the full command surface (including `sync`/`import`/`service`),
  where the history DB lives, tests + `node tests/parity.mjs`, and the
  honest differences from the TS tool. CHANGELOG `[Unreleased]` consolidated
  from the commits: the stale transitional states (P2a's "collectors arrive
  in P2b", P4's not-yet `--card`, P6a's placeholder-views parenthetical) are
  gone, and the 18 collectors finally have their entry.
- Gate status at phase end: `cargo fmt --all --check` clean, `cargo clippy
  --workspace --all-targets -- -D warnings` clean with nothing to fix,
  `cargo test --workspace` green (496 tests, 5 ignored, 0 failed), and
  `node tests/parity.mjs` PASS for stable, volatile, and all-source comparisons.

## 2026-11-04 — Local-first device sync implementation

- User locked Rust CLI + future GPUI in one workspace, preserving all TS and
  prior work. Game deferred. No files/data removed, no commit/push/deployment.
- The earlier local-only cloud cut is superseded: SQLite remains local in both
  modes; optional Rust HTTP service uses Postgres. Device histories stay
  separate and additive (10M + 5M = 15M), not deduped across devices.
- Collection/persistence and cloud sync occur on use, pairing and explicit
  sync. No mandatory background daemon. Startup cloud work has a deadline and
  bounded pages, with incomplete progress reported as pending.
- Added sync and server crates, schema v2 identity/outbox/cache migration,
  stable installation enrollment/token rotation, source/device filtering,
  offline cached views, owner-only administration, opt-in public JSON/SVG.
- Parallel Codex GPT-6 Luna max implementation split by crate, followed by two
  independent read-only reviews. Integration fixed reviewed backfill, self-ID,
  source filtering, acknowledgement validation, partial status, size bounds,
  numeric overflow checks, server schema/health and cached public aggregates.
- Minimum declared Rust is now 1.89, matching resolved dependency requirements
  (old 1.85 claim was already below several dependencies). Docker uses 1.89.
- Isolated final workspace tests: 522 passed, 0 failed, 7 ignored (six
  explicit live-source checks and one Postgres contract). Real CLI fixture
  asserts all=15M, this/self-ID=10M, other=5M and source filter isolation.
- Docker daemon unavailable locally; Postgres integration was NOT executed.
  It is now explicitly ignored unless invoked with an isolated test URL, and
  CI provisions a disposable Postgres 17 service to run it. CI/deployment not
  run or pushed in this session.
- Formatting/diff checks pass. Strict Clippy on Rust 1.98 reports pre-existing
  collapsible-if/manual-is-multiple-of warnings newly eligible after raising
  the declared MSRV; Clippy passes when only those two lints are allowed. Do
  not describe the strict gate as green until the baseline is addressed.
- Remaining: real Postgres/Docker end-to-end verification, rate limiting at
  proxy, recovery/clone policy, retention/purge, GPUI, setup and graph studio.

## 2026-12-01 — Rust CLI development baseline

- Graphs, source selection and compact-terminal fixes complete the CLI cutover.
  Cargo tests own the behavior contract for future changes. The historical live
  comparator is optional migration tooling. The final offline fixture matched
  across 18 readers, 18 sessions and 1,800 tokens, excluding scan clocks and
  hosted state. A Rust integration test now checks this fixture in CI.
