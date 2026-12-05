# Device sync implementation contract

This supersedes the earlier local-only cloud cuts. Native Rust CLI + future GPUI share local SQLite. Game deferred. No files or old TS code removed.

## Agreed behavior

- Local-first, no credentials/network required. Persist scans on use.
- Optional Rust HTTPS service backed by Postgres. No direct client database credentials or MCP.
- Sync on first enrollment, viewer use, explicit sync; no mandatory background worker. No sync for help, collector child processes, validation failures or explicit offline.
- Device histories are separate and additive: D1 10M + D2 5M = All 15M. Same raw session ID on different devices is NOT deduped away. Repeated upload from one device does not inflate data. Never run cross-device dedupe on flattened raw session IDs.
- Retain origin metadata. Downloads go to separate cache and never upload as local changes.
- Display this/all/device-ID views and last sync status. Offline shows local/cached data.
- Existing local history is backfilled on enrollment. Local retention policy remains; protocol accepts revision-guarded replacements, not additive deltas.
- Public sharing opt-in with allowlisted aggregate JSON and SVG. No prompts/titles/project paths/raw account IDs in wire payload. Key is local SHA256 opaque identifier. Protocol types in tokenwhor-sync/src/protocol.rs are shared authoritative contract.

## Routes (v1)

- POST /v1/enroll : bearer owner bootstrap secret; EnrollRequest -> Enrollment. Owner token MUST NOT be persisted by client; device token persisted restrictively. Personal single-owner server MVP, not public SaaS signup. Owner passed env/interactive hidden input, never printed.
- POST /v1/push : device bearer; PushRequest -> PushResponse.
- GET /v1/pull?cursor=N&limit=200 : device bearer; PullResponse, account-scoped changes and device list.
- GET /v1/devices : device bearer; DevicesResponse.
- PATCH /v1/devices/{id} : owner bearer; RenameRequest -> DeviceInfo.
- DELETE /v1/devices/{id} : owner bearer; revoke (keeps existing history), DeviceInfo response. Check revoked on every private read/write.
- GET /api/public/{slug}/stats and /api/public/{slug}/card.svg : only if server sharing enabled. Counts, token buckets, costs/floors, device/harness summaries, updatedAt. No device IDs or session records publicly.
- GET /health : no secrets.

Unknown protocol versions rejected. Bounded body/batch/field sizes. Newer revision wins even if smaller; equal revision/different payload => 409 atomic rejection; older revisions ack without replacing. Server receipt only after DB commit. All session updates and cursor increment in same transaction. Pull cursor must be safe under concurrent commits (serialize per-owner/account writes; do not use unchecked global sequence commit order). Pages never skip data.

Enrollment now sends the stable local installation ID. Owner-authorized
re-enrollment rotates that installation's token, preserving device identity and
history. The client commits a monotonically increasing attempt number in SQLite
before each request and sends it in the optional `X-Tokenwhor-Enrollment-Attempt`
header. The server rejects numbers at or below the last accepted attempt for
that installation with HTTP 409 and `X-Tokenwhor-Enrollment-Floor`. The client
can retry once with a number above that floor while it still holds the
installation lock. This lets an installation re-enroll after restoring an older
counter. See the server README for deployment order and legacy compatibility.

Switching server bindings clears downloaded cache/cursor and queues
retained local snapshots again without resetting per-record revisions. Cloning
an enrolled SQLite/config pair to two active machines is unsupported.

Automatic source pruning never removes retained sessions. A sync tombstone
means an old stored identity was explicitly removed/replaced (for example by
account enrichment); it is not a command to delete source files or a device's
entire history. Revocation keeps uploaded history.

## Ownership during parallel implementation

- Orchestrator: protocol base, root workspace membership/lockfile, integration, final docs.
- Local agent: tokenwhor-store ONLY (including dependency manifest, migrations/tests), additive cloud cache/outbox/device identity APIs; no dependency cycle with sync (sync depends core only).
- Server agent: tokenwhor-server ONLY; HTTP/Postgres, deployment files inside crate; tests. May add crate deps, not root Cargo.toml or lockfile.
- Client agent: tokenwhor-sync ONLY except stable protocol.rs (request protocol changes via report); HTTP client, secret config, snapshot conversion and shared device-view projection/tests.
- CLI agent: tokenwhor-cli ONLY; use contract with sibling agents' APIs, no root/other crate changes. Focus cloud commands/filter integration + sync-on-use, no graphs in this slice.

No source/config changes outside owned scope; no commits, pushes, production scans/sync/import/service or real DB calls. Tests use temp fixture state. Use isolated CARGO_TARGET_DIR; do not print secrets. New crates use existing core and serde types. No GPUI scaffolding/graph studio in cloud slice; report clearly deferred features.
