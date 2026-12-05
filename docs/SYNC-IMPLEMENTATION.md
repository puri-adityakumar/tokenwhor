# Device sync contract

`tokenwhor-cli`, `tokenwhor-desktop`, and `tokenwhor-server` share the wire
contract in `crates/tokenwhor-sync/src/protocol.rs` and local SQLite history in
`crates/tokenwhor-store`.

## Behavior

- Local-first: no credentials or network required. Scans persist locally on use.
- Optional Rust HTTPS service backed by PostgreSQL (`tokenwhor-server`). Clients never hold direct database credentials.
- Sync runs on first enrollment, interactive viewer use, and explicit `sync`; no mandatory background daemon. Help, collector child processes, validation failures, and `--offline` never sync.
- Device histories are separate and additive: D1 10M + D2 5M = All 15M. Identical raw session IDs on different devices are never deduplicated away, while repeated uploads from the same device are idempotent.
- Origin metadata is retained. Downloaded snapshots live in a separate remote cache and are never re-queued as local changes.
- Views support `--device this`, `--device all`, and `--device DEVICE_ID`. Offline mode displays local and cached data.
- Existing local history is backfilled on enrollment. The protocol accepts revision-guarded snapshot replacements, not additive deltas.
- Public sharing is opt-in with allowlisted aggregate JSON and SVG only. Prompts, session titles, project paths, and raw account/session IDs never leave the device; session keys are opaque local SHA-256 identifiers.

## Routes (v1)

- `GET /health` : unauthenticated liveness check (`?db=true` verifies PostgreSQL connectivity and auto-reconnects if idle/closed).
- `GET /v1/status` : owner or active device bearer; `AccountStatusResponse` (active/revoked device counts, synced session count, last sync timestamp, cursor).
- `POST /v1/pairing-codes` : owner bearer; creates a short-lived one-time pairing code (`XXXX-XXXX-XXXX`, default 300s, range 60-900s, SHA-256 hashed in Postgres, max 20 active).
- `GET /v1/pairing-codes` : owner bearer; lists active pairing code metadata without exposing plaintext codes.
- `DELETE /v1/pairing-codes/{id}` : owner bearer; revokes an unused pairing code.
- `POST /v1/enroll` : accepts either `OWNER_TOKEN` or a valid unused, unexpired pairing code as bearer; `EnrollRequest -> Enrollment`. Owner tokens and pairing codes are never persisted by the client; only the issued per-device token is stored restrictively. Pairing codes are marked used atomically on success.
- `POST /v1/push` : active device bearer; `PushRequest -> PushResponse`.
- `GET /v1/pull?cursor=N&limit=200` : active device bearer; `PullResponse`, account-scoped changes and device list.
- `GET /v1/devices?status=active|revoked|all` : owner or active device bearer; `DevicesResponse` with per-device `sessionCount`.
- `GET /v1/devices/{id}` : owner or active device bearer; `DeviceDetailResponse` with `sessionCount`.
- `PATCH /v1/devices/{id}` : owner bearer; `RenameRequest -> DeviceInfo`.
- `DELETE /v1/devices/{id}` : owner bearer; revokes a device (retains uploaded history), returns `DeviceInfo`. Revoked devices are rejected on every private read/write.
- `GET /api/public/{slug}/stats` and `/api/public/{slug}/card.svg` : enabled only when `PUBLIC_SHARING=true` and `PUBLIC_SLUG` are set. Aggregate counts, token buckets, cost floor, harness summary, and update time only; no device IDs or session records.

## Consistency and ordering

Unknown protocol versions are rejected. Body, batch, and field sizes are bounded. Newer revisions replace older snapshots even when totals decrease; equal revisions with identical payloads are acknowledged idempotently, while equal revisions with different payloads return `409 Conflict` atomically. Older revisions are acknowledged without replacement. All session updates and cursor increments commit in one serialized transaction so pull pages never skip committed rows.

Enrollment sends the stable local installation ID. Re-enrollment rotates that installation's token while preserving device identity and history. The client commits a monotonically increasing attempt number in SQLite before each request and sends it in `X-Tokenwhor-Enrollment-Attempt`. The server rejects numbers at or below the last accepted attempt with HTTP `409` and `X-Tokenwhor-Enrollment-Floor`, letting the client retry once above that floor while holding the installation lock. See `crates/tokenwhor-server/README.md` for deployment notes.

Switching server bindings clears the downloaded cache and cursor and re-queues retained local snapshots without resetting per-record revisions. Cloning an enrolled SQLite/config pair onto two active machines is unsupported.

Automatic source pruning never removes retained sessions. A sync tombstone means an old stored identity was explicitly removed or replaced (for example by account enrichment); it never deletes source files or a device's full history. Revocation retains uploaded history.
