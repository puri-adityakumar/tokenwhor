# tokenwhor-server

A self-hosted, single-owner HTTPS sync API backed by PostgreSQL. This is not a public SaaS signup service. Terminate TLS at a trusted reverse proxy and keep the service/database private. The server does not log request bodies, bearer credentials, or database connection strings.

## Run

Set `DATABASE_URL`, `OWNER_TOKEN` (at least 32 random characters), and optionally `BIND`/`PORT`; then run `cargo run -p tokenwhor-server`. PostgreSQL TLS is required with verified public roots by default; the connection never silently downgrades. `sslmode=disable` is accepted only when every configured database host is loopback or a Unix socket, for isolated local development. Schema creation runs at startup. The owner token is a bootstrap/administration secret: use it only for enrollment, device rename, and revocation. Enrolled device tokens are random 256-bit values; only SHA-256 digests are stored. Device tokens authorize private reads and writes. Revoked devices are rejected on each private request.

`GET /health` is unauthenticated. The v1 routes are `POST /v1/enroll`, `POST /v1/push`, `GET /v1/pull?cursor=N&limit=200`, `GET /v1/devices`, `PATCH /v1/devices/{id}`, and `DELETE /v1/devices/{id}`. The protocol version is fixed at 1. A push batch is atomic; stale revisions are acknowledged without replacement, equal identical revisions are acknowledged, and equal revisions with different payloads return 409. Newer revisions replace older snapshots, including when usage totals decrease. Account writes are serialized before cursor allocation so pull pages cannot skip committed rows. Tombstones retain history and are delivered as changes.

## Using the same database as the legacy app

The older app stores history in `public.sessions` and has its own
`public.devices` table. To use the same database, give the Rust service a
separate schema and login. In a psql session connected as the owner of that
database, run this one-time setup:

```sql
BEGIN;
CREATE ROLE tokenwhor_sync_service LOGIN;
CREATE SCHEMA tokenwhor_sync;
GRANT USAGE, CREATE ON SCHEMA tokenwhor_sync TO tokenwhor_sync_service;
SELECT format('ALTER ROLE tokenwhor_sync_service IN DATABASE %I SET search_path TO tokenwhor_sync', current_database()) \gexec
COMMIT;
\password tokenwhor_sync_service
```

Use a direct Neon connection for the service. Set `DATABASE_URL` to that
database's connection string for `tokenwhor_sync_service`. Before starting the
server, verify that `SELECT current_user, current_schema()` on a fresh service
connection returns `tokenwhor_sync_service` and `tokenwhor_sync`. Startup then
creates its tables under that schema. Each client pairs with the service URL.
To bring a device's old sessions into sync, import its legacy backup on the
corresponding device before enrollment.

## Public sharing

Public routes are disabled unless `PUBLIC_SHARING=true` and a valid `PUBLIC_SLUG` are both configured. Then `GET /api/public/{slug}/stats` and `/card.svg` expose only aggregate session counts, the number of devices with retained snapshots, per-harness counts, token buckets, known-cost floor, and update time/caveats. They do not expose IDs, names, projects, prompts, raw session records, or account details. The response explicitly says that only synced session snapshots are represented; sources that cannot provide snapshots are omitted, so totals may be incomplete. Cost totals include known reported and estimated values; unknown costs are excluded, the amount is rounded down and capped at $1 trillion, and the response labels it a floor. No daily totals are exposed; session day basis comes from source snapshots. The SVG escapes interpolated text and has short shared-cache headers. Public aggregate counts treat each device's session as separate; no cross-device deduplication is performed.

## Operational limits

The API caps JSON requests at 2 MiB, push batches at the protocol limit (200), pull pages at 200, and limits names, keys, nested model/day arrays, and field sizes. Snapshot timestamps, token counts, API calls, and costs are validated. PostgreSQL must be reachable at startup. Use network-level rate limiting at the TLS proxy; this MVP does not implement built-in IP throttling. HTTPS is assumed to be terminated by the host/proxy. There is no owner-token recovery mechanism: preserve a secure copy and restrict access to environment configuration. Back up the database; revocation prevents future use but retains already uploaded history. PostgreSQL integration tests only read `TOKENWHOR_ISOLATED_TEST_DATABASE_URL` and require a database named `tokenwhor_test` or `tokenwhor_test_*`; they never read `DATABASE_URL`.

## Container

From the repository root, build with `docker build -f crates/tokenwhor-server/Dockerfile -t tokenwhor-server .`. Provide the environment variables above and a reachable PostgreSQL instance when running it.

### Two-device smoke test

Run from the repository root on a Linux host with Docker, a stable Rust
toolchain, Python 3, curl, and jq.

```sh
docker build -f crates/tokenwhor-server/Dockerfile -t tokenwhor-server:smoke .
cargo build --locked -p tokenwhor-cli --bin tokenwhor-rs
bash crates/tokenwhor-server/smoke-test.sh tokenwhor-server:smoke target/debug/tokenwhor-rs
```

The script creates a disposable PostgreSQL 17 database and two isolated CLI
homes. Both containers bind to loopback using Docker host networking. The test
enrolls both devices, queues synthetic usage during a server outage, and checks
that it uploads on reconnect and reaches the other client. Each client sees
100 tokens for device A, 250 for device B, and 350 across two sessions. The
script restarts PostgreSQL and the API, then replays an already accepted upload
and checks that both the row counts and the server cursor stay the same. It
removes the test containers, volume, and client homes on exit.

## Recovery and verification

Startup applies versioned, transactional schema initialization under an advisory
lock and refuses a newer or incompatible schema. The server uses one serialized
database connection for this personal MVP. If that connection closes, health
becomes unavailable and the process exits with an error; configure the hosting
supervisor to restart it. This is not a high-availability pool.

Snapshots are capped at 256 KiB and one trillion total tokens per record;
upload batches are byte-bounded and download pages stay below the client limit.
Public aggregates are cached inside the process for 60 seconds; rate limiting
at the proxy remains necessary. That cache and GitHub's image proxy can delay
public updates. Tombstones remove a snapshot from active totals, not from the
change log; source-log disappearance alone does not remove retained history.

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
migration 2 automatically. Old server binaries reject that schema version, and
instances that were already running ignore the request header. Preserve both
enrollment headers through any proxy. The v1 JSON format stays the same. Older
clients can still enroll without the header, but their requests rotate by arrival
order and leave the stored attempt number in place. Avoid mixing client versions
for the same installation while enrollment requests are outstanding. Keep each
local installation identity on one active machine.

Postgres tests are explicitly ignored in the default suite. With a disposable
database and the test-only URL configured, run:

```sh
cargo test --locked -p tokenwhor-server --test postgres_contract -- --ignored
```

CI provisions its own Postgres service for this command. The container smoke
test above exercises the deployment with the Rust CLI.
