# tokenwhor-server

A self-hosted, single-owner HTTPS sync API backed by PostgreSQL. This is not a public SaaS signup service. Terminate TLS at a trusted reverse proxy (or PaaS such as Render) and keep the database private. The server does not log request bodies, bearer credentials, pairing codes, or database connection strings.

## Run

Copy `.env.example` or set `DATABASE_URL`, `OWNER_TOKEN` (at least 32 random characters, e.g. `openssl rand -hex 32`), and optionally `BIND`/`PORT`; then run `cargo run -p tokenwhor-server`.

PostgreSQL TLS is required with verified public roots by default; the connection never silently downgrades. `sslmode=disable` is accepted only when every configured database host is loopback or a Unix socket, for isolated local development. Schema initialization and migrations run transactionally at startup.

The owner token is the root administration secret: use it to mint short-lived one-time pairing codes, inspect account/device status, and rename or revoke devices. Enrolled device tokens are random 256-bit values; only SHA-256 digests are stored. Device tokens authorize private sync and read endpoints. Revoked devices are rejected on every request.

## Endpoints

- `GET /health` — Unauthenticated liveness check (`200 OK`). Pass `?db=true` to actively verify PostgreSQL connectivity (auto-reconnecting if needed).
- `GET /v1/status` — Owner or active device bearer. Returns active/revoked device counts, synced session count, latest sync timestamp, and current cursor.
- `POST /v1/pairing-codes` — Owner bearer only. Creates a one-time pairing code (`XXXX-XXXX-XXXX`, 60 bits of entropy, SHA-256 hashed in PostgreSQL). Optional JSON body `{"ttlSeconds": 300}` (default 300s, allowed range 60–900s, max 20 active codes).
- `GET /v1/pairing-codes` — Owner bearer only. Lists active (unused, unexpired) pairing code metadata without exposing plaintext codes.
- `DELETE /v1/pairing-codes/{id}` — Owner bearer only. Revokes an unused pairing code.
- `POST /v1/enroll` — Accepts either `OWNER_TOKEN` or a valid unused, unexpired one-time pairing code as the bearer token. Pairing codes match case- and hyphen-insensitively and are marked used atomically on success.
- `POST /v1/push` — Active device bearer. Atomic snapshot batch push (protocol version 1): stale revisions are acknowledged without replacement, identical equal revisions are acknowledged, and equal revisions with different payloads return `409`. Newer revisions replace older snapshots, including when usage totals decrease. Account writes are serialized before cursor allocation so pull pages cannot skip committed rows. Tombstones retain history and are delivered as changes.
- `GET /v1/pull?cursor=N&limit=200` — Active device bearer. Returns changes after `cursor` and the current device roster.
- `GET /v1/devices?status=active|revoked|all` — Owner or active device bearer. Lists devices (default `all`) with per-device synced `sessionCount`.
- `GET /v1/devices/{id}` — Owner or active device bearer. Returns one device summary with `sessionCount`.
- `PATCH /v1/devices/{id}` — Owner bearer only. Renames a device (`{"name": "..."}`).
- `DELETE /v1/devices/{id}` — Owner bearer only. Revokes a device (retains already synced snapshots).

## Deploy (Render + Neon)

1. Create a PostgreSQL database (for example on [Neon](https://neon.tech)) and copy its direct TLS connection string (`sslmode=require`).
2. Generate an `OWNER_TOKEN`:
   ```sh
   openssl rand -hex 32
   ```
3. Deploy the repository on [Render](https://render.com) using the root `render.yaml` Blueprint (uses `crates/tokenwhor-server/Dockerfile`, binds `0.0.0.0:$PORT`, health check at `/health`), and fill in `DATABASE_URL` and `OWNER_TOKEN` in Render's environment variables.
4. Mint a 5-minute one-time pairing code from a trusted machine and enroll each device without copying `OWNER_TOKEN` everywhere:
   ```sh
   # On your trusted admin machine:
   TOKENWHOR_OWNER_TOKEN=... tokenwhor-rs cloud pair-code create --url https://your-service.onrender.com

   # On the device you want to enroll (CLI or desktop/TUI onboarding):
   TOKENWHOR_PAIRING_CODE=XXXX-XXXX-XXXX tokenwhor-rs cloud enroll --url https://your-service.onrender.com --name "My Laptop"
   ```

## Operational limits

The API caps JSON requests at 2 MiB, push batches at the protocol limit (200), pull pages at 200, and limits names, keys, nested model/day arrays, and field sizes. Snapshot timestamps, token counts, API calls, and costs are validated. PostgreSQL must be reachable at startup. Use network-level rate limiting at the TLS proxy; this service does not implement built-in IP throttling. HTTPS is assumed to be terminated by the host/proxy. There is no owner-token recovery mechanism: preserve a secure copy and restrict access to environment configuration. Back up the database; revocation prevents future use but retains already uploaded history. PostgreSQL integration tests only read `TOKENWHOR_ISOLATED_TEST_DATABASE_URL` and require a database named `tokenwhor_test` or `tokenwhor_test_*`; they never read `DATABASE_URL`.

## Container

From the repository root, build with `docker build -f crates/tokenwhor-server/Dockerfile -t tokenwhor-server .`. Provide the environment variables above and a reachable PostgreSQL instance when running it.

## Recovery and verification

Startup applies versioned, transactional schema initialization under an advisory
lock (currently schema version 3) and refuses a newer or incompatible schema.
The server maintains a serialized database connection that pings after 30s of
inactivity and reconnects automatically if PostgreSQL or serverless compute
(such as Neon scale-to-zero) closes an idle socket. If PostgreSQL is
unreachable, requests fail cleanly with `503 Service Unavailable` without
exiting the process. The HTTP server also handles `SIGINT` and `SIGTERM` for
graceful shutdown during deploys.

Snapshots are capped at 256 KiB and one trillion total tokens per record;
upload batches are byte-bounded and download pages stay below the client limit.
Tombstones remove a snapshot from active totals, not from the change log;
source-log disappearance alone does not remove retained history.

Owner-authorized re-enrollment supplies the stable local installation ID and
rotates that device's credential. Clients can send a positive signed 64-bit
attempt number in `X-Tokenwhor-Enrollment-Attempt` with the installation ID.
PostgreSQL records the highest accepted number atomically with credential
rotation. Older and duplicate attempts return HTTP 409 and
`X-Tokenwhor-Enrollment-Floor` with the last accepted number. An updated client
persists numbers in SQLite and retries one such conflict above the server's
floor, including after a restore that kept the installation ID.

Deploy the updated server before updated clients and retire any old server
instances before sending ordered requests. Startup applies server schema
migrations 2 and 3 automatically. Old server binaries reject newer schema
versions, and older running instances ignore the request header. Preserve both
enrollment headers through any proxy. The v1 JSON format stays backwards
compatible. Older clients can still enroll without the header, but their
requests rotate by arrival order and leave the stored attempt number in place.
Avoid mixing client versions for the same installation while enrollment
requests are outstanding. Keep each local installation identity on one active
machine.

Postgres tests are explicitly ignored in the default suite. With a disposable
database and the test-only URL configured, run:

```sh
cargo test --locked -p tokenwhor-server --test postgres_contract -- --ignored
```

CI provisions its own Postgres service for this command.
