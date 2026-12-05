use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::{
    env,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokenwhor_core::types::TokenBreakdown;
use tokenwhor_sync::protocol::{
    AccountStatusResponse, ChangeAck, CreatePairingCodeRequest, DeviceDetailResponse, DeviceInfo,
    DeviceSummary, DevicesResponse, ENROLLMENT_ATTEMPT_HEADER, ENROLLMENT_FLOOR_HEADER,
    EnrollRequest, Enrollment, PAIRING_CODE_ALPHABET, PAIRING_CODE_LEN, PROTOCOL_VERSION,
    PairingCodeCreated, PairingCodeInfo, PairingCodesResponse, PullResponse, PushRequest,
    PushResponse, RemoteChange, RenameRequest, RevokedPairingCodeResponse, SyncChange,
    UsageSnapshot, normalize_pairing_code, parse_enrollment_attempt,
};
use tokenwhor_sync::snapshot::{valid_snapshot, valid_snapshot_key};
use tokio::sync::{Mutex, MutexGuard};
use tokio_postgres::{
    Client, Config, NoTls, Transaction,
    config::{Host, SslMode},
    types::Json as PgJson,
};
use tokio_postgres_rustls::MakeRustlsConnect;

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_NAME: usize = 80;
const PULL_LIMIT: i64 = 200;
const IDLE_PING_AFTER: Duration = Duration::from_secs(30);
const DEFAULT_PAIRING_TTL_SECS: i64 = 300;
const MIN_PAIRING_TTL_SECS: i64 = 60;
const MAX_PAIRING_TTL_SECS: i64 = 900;
const MAX_ACTIVE_PAIRING_CODES: i64 = 20;

fn database_config(database_url: &str) -> Result<Config, String> {
    let mut config = database_url
        .parse::<Config>()
        .map_err(|_| "DATABASE_URL is invalid".to_string())?;
    config.connect_timeout(std::time::Duration::from_secs(10));
    if config.get_ssl_mode() == SslMode::Disable {
        return pin_plaintext_hosts(config);
    }
    // The default libpq mode is `prefer`, which can silently downgrade.
    config.ssl_mode(SslMode::Require);
    Ok(config)
}

fn pin_plaintext_hosts(config: Config) -> Result<Config, String> {
    const NON_LOCAL: &str = "PostgreSQL TLS cannot be disabled for a non-local host";
    let hosts = config.get_hosts();
    let addresses = config.get_hostaddrs();
    if !addresses.is_empty() {
        // The driver uses these literal IPs as the TCP destinations.
        return addresses
            .iter()
            .all(IpAddr::is_loopback)
            .then_some(config)
            .ok_or_else(|| NON_LOCAL.into());
    }
    if hosts.is_empty() {
        return Err(NON_LOCAL.into());
    }
    let ports = config.get_ports();
    if ports.len() > 1 && ports.len() != hosts.len() {
        return Err("DATABASE_URL has an invalid number of ports".into());
    }

    // Config only appends hosts. Rebuild it to replace localhost with both
    // loopback literals while preserving port pairing and Unix socket fallback.
    let mut pinned = Config::new();
    for (i, host) in hosts.iter().enumerate() {
        let port = ports.get(i).or(ports.first()).copied().unwrap_or(5432);
        match host {
            Host::Tcp(name) if name.eq_ignore_ascii_case("localhost") => {
                pinned.host(Ipv6Addr::LOCALHOST.to_string()).port(port);
                pinned.host(Ipv4Addr::LOCALHOST.to_string()).port(port);
            }
            Host::Tcp(name) => {
                let ip = name
                    .parse::<IpAddr>()
                    .ok()
                    .filter(IpAddr::is_loopback)
                    .ok_or(NON_LOCAL)?;
                pinned.host(ip.to_string()).port(port);
            }
            #[cfg(unix)]
            Host::Unix(path) => {
                pinned.host_path(path).port(port);
            }
        }
    }
    pinned
        .ssl_mode(SslMode::Disable)
        .ssl_negotiation(config.get_ssl_negotiation())
        .keepalives(config.get_keepalives())
        .keepalives_idle(config.get_keepalives_idle())
        .target_session_attrs(config.get_target_session_attrs())
        .channel_binding(config.get_channel_binding())
        .load_balance_hosts(config.get_load_balance_hosts());
    if let Some(user) = config.get_user() {
        pinned.user(user);
    }
    if let Some(password) = config.get_password() {
        pinned.password(password);
    }
    if let Some(dbname) = config.get_dbname() {
        pinned.dbname(dbname);
    }
    if let Some(options) = config.get_options() {
        pinned.options(options);
    }
    if let Some(name) = config.get_application_name() {
        pinned.application_name(name);
    }
    if let Some(timeout) = config.get_connect_timeout() {
        pinned.connect_timeout(*timeout);
    }
    if let Some(timeout) = config.get_tcp_user_timeout() {
        pinned.tcp_user_timeout(*timeout);
    }
    if let Some(interval) = config.get_keepalives_interval() {
        pinned.keepalives_interval(interval);
    }
    if let Some(retries) = config.get_keepalives_retries() {
        pinned.keepalives_retries(retries);
    }
    Ok(pinned)
}

struct DbSlot {
    client: Client,
    last_used: Instant,
}

async fn open_client(config: &Config) -> Result<Client, String> {
    if config.get_ssl_mode() == SslMode::Disable {
        let (client, connection) = config
            .connect(NoTls)
            .await
            .map_err(|_| "could not connect to PostgreSQL".to_string())?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        Ok(client)
    } else {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (client, connection) = config
            .connect(MakeRustlsConnect::with_webpki_roots())
            .await
            .map_err(|_| "could not connect to PostgreSQL over verified TLS".to_string())?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        Ok(client)
    }
}

#[derive(Clone)]
pub struct AppState {
    db_config: Arc<Config>,
    db: Arc<Mutex<Option<DbSlot>>>,
    owner_hash: Vec<u8>,
    public_slug: Option<String>,
    public_cache: Arc<Mutex<Option<(Instant, PublicStats)>>>,
}

impl AppState {
    pub async fn connect(
        database_url: &str,
        owner_token: &str,
        public_slug: Option<String>,
    ) -> Result<Self, String> {
        if owner_token.len() < 32 {
            return Err("OWNER_TOKEN must contain at least 32 characters".into());
        }
        if let Some(slug) = &public_slug
            && (slug.is_empty()
                || slug.len() > 80
                || !slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        {
            return Err("PUBLIC_SLUG must be 1-80 ASCII letters, digits, or hyphens".into());
        }
        let config = database_config(database_url)?;
        let mut client = open_client(&config).await?;
        {
            let tx = client
                .transaction()
                .await
                .map_err(|_| "could not start schema migration")?;
            tx.batch_execute("SELECT pg_advisory_xact_lock(78344091); CREATE TABLE IF NOT EXISTS server_migrations(version integer PRIMARY KEY)")
            .await.map_err(|_| "could not lock server schema")?;
            let version: i32 = tx
                .query_one(
                    "SELECT COALESCE(MAX(version),0) FROM server_migrations",
                    &[],
                )
                .await
                .map_err(|_| "could not read server schema version")?
                .get(0);
            if version > 3 {
                return Err("server schema is newer than this binary".into());
            }
            for statement in [
                "CREATE TABLE IF NOT EXISTS account_state (id boolean PRIMARY KEY DEFAULT true CHECK (id), cursor bigint NOT NULL DEFAULT 0)",
                "INSERT INTO account_state(id,cursor) VALUES(true,0) ON CONFLICT(id) DO NOTHING",
                "CREATE TABLE IF NOT EXISTS devices (id text PRIMARY KEY, name text NOT NULL, token_hash bytea NOT NULL UNIQUE, revoked boolean NOT NULL DEFAULT false, last_sync_at bigint)",
                "CREATE TABLE IF NOT EXISTS session_state (device_id text NOT NULL REFERENCES devices(id), key text NOT NULL, revision bigint NOT NULL CHECK(revision > 0), snapshot jsonb, PRIMARY KEY(device_id,key))",
                "CREATE TABLE IF NOT EXISTS change_log (cursor bigint PRIMARY KEY, device_id text NOT NULL, key text NOT NULL, revision bigint NOT NULL, snapshot jsonb)",
            ] {
                tx.batch_execute(statement)
                    .await
                    .map_err(|_| "could not initialize server schema".to_string())?;
            }
            if version < 2 {
                tx.batch_execute(
                    "ALTER TABLE devices ADD COLUMN enrollment_attempt bigint NOT NULL DEFAULT 0
                         CHECK (enrollment_attempt >= 0);
                     INSERT INTO server_migrations(version) VALUES(2) ON CONFLICT DO NOTHING",
                )
                .await
                .map_err(|_| "could not migrate enrollment ordering")?;
            }
            if version < 3 {
                tx.batch_execute(
                    "CREATE TABLE IF NOT EXISTS pairing_codes (
                         id text PRIMARY KEY,
                         code_hash bytea NOT NULL UNIQUE,
                         created_at bigint NOT NULL,
                         expires_at bigint NOT NULL,
                         used_at bigint,
                         used_device_id text REFERENCES devices(id)
                     );
                     INSERT INTO server_migrations(version) VALUES(3) ON CONFLICT DO NOTHING",
                )
                .await
                .map_err(|_| "could not migrate pairing codes")?;
            }
            for statement in [
                "SELECT id,cursor FROM account_state LIMIT 0",
                "SELECT id,name,token_hash,revoked,last_sync_at,enrollment_attempt FROM devices LIMIT 0",
                "SELECT device_id,key,revision,snapshot FROM session_state LIMIT 0",
                "SELECT cursor,device_id,key,revision,snapshot FROM change_log LIMIT 0",
                "SELECT id,code_hash,created_at,expires_at,used_at,used_device_id FROM pairing_codes LIMIT 0",
            ] {
                tx.query(statement, &[])
                    .await
                    .map_err(|_| "incompatible server schema")?;
            }
            tx.execute(
                "INSERT INTO server_migrations(version) VALUES(1) ON CONFLICT DO NOTHING",
                &[],
            )
            .await
            .map_err(|_| "could not record schema version")?;
            tx.commit()
                .await
                .map_err(|_| "could not commit schema migration")?;
        }
        Ok(Self {
            db_config: Arc::new(config),
            db: Arc::new(Mutex::new(Some(DbSlot {
                client,
                last_used: Instant::now(),
            }))),
            owner_hash: hash(owner_token.as_bytes()),
            public_slug,
            public_cache: Arc::new(Mutex::new(None)),
        })
    }

    async fn acquire_db(&self) -> ApiResult<DbLease<'_>> {
        let mut guard = self.db.lock().await;
        if let Some(existing) = guard.as_mut()
            && (existing.client.is_closed()
                || (existing.last_used.elapsed() >= IDLE_PING_AFTER
                    && existing.client.simple_query("").await.is_err()))
        {
            *guard = None;
        }
        let client = match guard.take() {
            Some(slot) => slot.client,
            None => open_client(&self.db_config)
                .await
                .map_err(|_| unavailable())?,
        };
        Ok(DbLease {
            guard,
            config: Arc::clone(&self.db_config),
            primary: Some(client),
            primary_failed: false,
            retry: None,
        })
    }
}

struct DbLease<'a> {
    guard: MutexGuard<'a, Option<DbSlot>>,
    config: Arc<Config>,
    primary: Option<Client>,
    primary_failed: bool,
    retry: Option<Client>,
}

impl DbLease<'_> {
    async fn transaction(&mut self) -> ApiResult<Transaction<'_>> {
        if let Some(client) = self.primary.as_mut()
            && let Ok(tx) = client.transaction().await
        {
            return Ok(tx);
        }
        self.primary_failed = true;
        let fresh = open_client(&self.config).await.map_err(|_| unavailable())?;
        self.retry = Some(fresh);
        self.retry
            .as_mut()
            .expect("retry client initialized")
            .transaction()
            .await
            .map_err(|_| unavailable())
    }

    async fn ping(&mut self) -> ApiResult<()> {
        if let Some(client) = self.primary.as_ref()
            && client.simple_query("SELECT 1").await.is_ok()
        {
            return Ok(());
        }
        self.primary = None;
        self.primary_failed = true;
        let fresh = open_client(&self.config).await.map_err(|_| unavailable())?;
        if fresh.simple_query("SELECT 1").await.is_err() {
            return Err(unavailable());
        }
        self.retry = Some(fresh);
        Ok(())
    }
}

impl Drop for DbLease<'_> {
    fn drop(&mut self) {
        let candidate = self.retry.take().or_else(|| {
            (!self.primary_failed)
                .then(|| self.primary.take())
                .flatten()
        });
        if let Some(client) = candidate
            && !client.is_closed()
        {
            *self.guard = Some(DbSlot {
                client,
                last_used: Instant::now(),
            });
        }
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/status", get(account_status))
        .route("/v1/enroll", post(enroll))
        .route("/v1/push", post(push))
        .route("/v1/pull", get(pull))
        .route("/v1/devices", get(devices))
        .route(
            "/v1/devices/{id}",
            get(device_detail)
                .patch(rename_device)
                .delete(revoke_device),
        )
        .route(
            "/v1/pairing-codes",
            get(list_pairing_codes).post(create_pairing_code),
        )
        .route("/v1/pairing-codes/{id}", delete(revoke_pairing_code))
        .route("/api/public/{slug}/stats", get(public_stats))
        .route("/api/public/{slug}/card.svg", get(public_card))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state)
}

#[derive(Deserialize)]
struct HealthQuery {
    #[serde(default)]
    db: bool,
}

async fn health(State(s): State<AppState>, Query(q): Query<HealthQuery>) -> ApiResult<StatusCode> {
    if q.db {
        let mut lease = s.acquire_db().await?;
        lease.ping().await?;
    }
    Ok(StatusCode::OK)
}

#[derive(Debug)]
struct ApiError(StatusCode, &'static str);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}
type ApiResult<T> = Result<T, ApiError>;
fn bad() -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, "invalid request")
}
fn internal() -> ApiError {
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, "server error")
}
fn unauthorized() -> ApiError {
    ApiError(StatusCode::UNAUTHORIZED, "unauthorized")
}
fn conflict() -> ApiError {
    ApiError(StatusCode::CONFLICT, "revision conflict")
}
fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "not found")
}
fn unavailable() -> ApiError {
    ApiError(StatusCode::SERVICE_UNAVAILABLE, "database unavailable")
}
fn too_many_requests() -> ApiError {
    ApiError(
        StatusCode::TOO_MANY_REQUESTS,
        "too many active pairing codes",
    )
}
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}
fn hash(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes).to_vec()
}
fn random_hex(n: usize) -> Result<String, ApiError> {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).map_err(|_| internal())?;
    Ok(hex::encode(b))
}
fn random_pairing_code() -> Result<String, ApiError> {
    let mut b = [0u8; PAIRING_CODE_LEN];
    getrandom::fill(&mut b).map_err(|_| internal())?;
    let chars: Vec<char> = b
        .iter()
        .map(|byte| PAIRING_CODE_ALPHABET[(byte & 0x1f) as usize] as char)
        .collect();
    Ok(format!(
        "{}-{}-{}",
        chars[0..4].iter().collect::<String>(),
        chars[4..8].iter().collect::<String>(),
        chars[8..12].iter().collect::<String>()
    ))
}
fn raw_bearer(headers: &HeaderMap) -> ApiResult<&str> {
    let value = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(unauthorized)?;
    value
        .strip_prefix("Bearer ")
        .filter(|s| !s.is_empty())
        .ok_or_else(unauthorized)
}
fn bearer(headers: &HeaderMap) -> ApiResult<Vec<u8>> {
    let token = raw_bearer(headers)?;
    if token.len() < 32 {
        return Err(unauthorized());
    }
    Ok(hash(token.as_bytes()))
}
fn owner(headers: &HeaderMap, state: &AppState) -> ApiResult<()> {
    let got = bearer(headers)?;
    if constant_time_eq(&got, &state.owner_hash) {
        Ok(())
    } else {
        Err(unauthorized())
    }
}
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= MAX_NAME && name.chars().all(|c| !c.is_control())
}
fn parse_device_status_filter(status: Option<&str>) -> ApiResult<Option<bool>> {
    match status {
        None | Some("all") => Ok(None),
        Some("active") => Ok(Some(false)),
        Some("revoked") => Ok(Some(true)),
        Some(_) => Err(bad()),
    }
}
fn parse_pairing_ttl(ttl_seconds: Option<i64>) -> ApiResult<i64> {
    let ttl = ttl_seconds.unwrap_or(DEFAULT_PAIRING_TTL_SECS);
    if !(MIN_PAIRING_TTL_SECS..=MAX_PAIRING_TTL_SECS).contains(&ttl) {
        return Err(bad());
    }
    Ok(ttl)
}
async fn active_device_tx(tx: &Transaction<'_>, token_hash: &[u8]) -> ApiResult<String> {
    let row = tx
        .query_opt(
            "SELECT id,revoked FROM devices WHERE token_hash=$1",
            &[&token_hash],
        )
        .await
        .map_err(|_| internal())?
        .ok_or_else(unauthorized)?;
    if row.get::<_, bool>(1) {
        return Err(unauthorized());
    }
    Ok(row.get(0))
}
async fn authorize_reader_tx(
    tx: &Transaction<'_>,
    token_hash: &[u8],
    state: &AppState,
) -> ApiResult<()> {
    if constant_time_eq(token_hash, &state.owner_hash) {
        return Ok(());
    }
    let _ = active_device_tx(tx, token_hash).await?;
    Ok(())
}

async fn enroll(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<EnrollRequest>,
) -> ApiResult<Response> {
    let secret = raw_bearer(&headers)?;
    let is_owner = secret.len() >= 32 && constant_time_eq(&hash(secret.as_bytes()), &s.owner_hash);
    let pairing_hash = if is_owner {
        None
    } else {
        let normalized = normalize_pairing_code(secret).ok_or_else(unauthorized)?;
        Some(hash(normalized.as_bytes()))
    };
    let mut lease = s.acquire_db().await?;
    let tx = lease.transaction().await?;
    lock_account(&tx).await?;
    let now = now_ms();
    let pairing_id: Option<String> = if let Some(code_hash) = pairing_hash.as_deref() {
        let row = tx
            .query_opt(
                "SELECT id FROM pairing_codes
                 WHERE code_hash=$1 AND used_at IS NULL AND expires_at>$2
                 FOR UPDATE",
                &[&code_hash, &now],
            )
            .await
            .map_err(|_| internal())?
            .ok_or_else(unauthorized)?;
        Some(row.get(0))
    } else {
        None
    };
    if req.protocol_version != PROTOCOL_VERSION || !valid_name(&req.name) {
        return Err(bad());
    }
    let attempts = headers.get_all(ENROLLMENT_ATTEMPT_HEADER);
    let mut attempts = attempts.iter();
    let attempt = attempts
        .next()
        .map(|value| {
            value
                .to_str()
                .ok()
                .and_then(parse_enrollment_attempt)
                .ok_or_else(bad)
        })
        .transpose()?;
    if attempts.next().is_some() || (attempt.is_some() && req.installation_id.is_none()) {
        return Err(bad());
    }
    let id = if let Some(id) = req.installation_id {
        if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(bad());
        }
        id
    } else {
        random_hex(16)?
    };
    let token = random_hex(32)?;
    let row = tx
        .query_opt(
            "INSERT INTO devices(id,name,token_hash,enrollment_attempt)
             VALUES($1,$2,$3,COALESCE($4::bigint,0))
             ON CONFLICT(id) DO UPDATE SET name=EXCLUDED.name,token_hash=EXCLUDED.token_hash,
                 revoked=false,enrollment_attempt=COALESCE($4,devices.enrollment_attempt)
             WHERE $4 IS NULL OR devices.enrollment_attempt < $4
             RETURNING last_sync_at",
            &[&id, &req.name, &hash(token.as_bytes()), &attempt],
        )
        .await
        .map_err(|_| internal())?;
    let Some(row) = row else {
        let floor: i64 = tx
            .query_one("SELECT enrollment_attempt FROM devices WHERE id=$1", &[&id])
            .await
            .map_err(|_| internal())?
            .get(0);
        return Ok((
            StatusCode::CONFLICT,
            [(ENROLLMENT_FLOOR_HEADER, HeaderValue::from(floor))],
            Json(json!({"error":"stale enrollment attempt"})),
        )
            .into_response());
    };
    if let Some(code_id) = pairing_id {
        tx.execute(
            "UPDATE pairing_codes SET used_at=$2, used_device_id=$3 WHERE id=$1",
            &[&code_id, &now, &id],
        )
        .await
        .map_err(|_| internal())?;
    }
    bump_cursor(&tx).await?;
    tx.commit().await.map_err(|_| internal())?;
    Ok(Json(Enrollment {
        protocol_version: PROTOCOL_VERSION,
        device: DeviceInfo {
            id,
            name: req.name,
            last_sync_at: row.get(0),
            revoked: false,
        },
        token,
    })
    .into_response())
}

async fn push(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PushRequest>,
) -> ApiResult<Json<PushResponse>> {
    let token_hash = bearer(&headers)?;
    if req.protocol_version != PROTOCOL_VERSION
        || req.changes.len() > tokenwhor_sync::protocol::MAX_BATCH_SIZE
    {
        return Err(bad());
    }
    let mut seen = std::collections::HashSet::new();
    for c in &req.changes {
        if c.revision <= 0
            || !valid_snapshot_key(&c.key)
            || c.snapshot
                .as_ref()
                .is_some_and(|v| !valid_snapshot(v) || v.key != c.key)
            || !seen.insert(c.key.clone())
        {
            return Err(bad());
        }
    }
    let mut lease = s.acquire_db().await?;
    let tx = lease.transaction().await?;
    let mut cursor = lock_account(&tx).await?;
    let did = active_device_tx(&tx, &token_hash).await?;
    let mut acks = Vec::with_capacity(req.changes.len());
    if !req.changes.is_empty() {
        let all_keys: Vec<&str> = req.changes.iter().map(|c| c.key.as_str()).collect();
        let all_snaps: Vec<Option<PgJson<&UsageSnapshot>>> = req
            .changes
            .iter()
            .map(|c| c.snapshot.as_ref().map(PgJson))
            .collect();
        let existing_rows = tx
            .query(
                "SELECT s.key, s.revision, (s.snapshot IS NOT DISTINCT FROM i.snapshot)
                 FROM UNNEST($2::text[], $3::jsonb[]) AS i(key, snapshot)
                 JOIN session_state s ON s.device_id = $1 AND s.key = i.key",
                &[&did, &all_keys, &all_snaps],
            )
            .await
            .map_err(|_| internal())?;
        let mut existing = std::collections::HashMap::with_capacity(existing_rows.len());
        for row in existing_rows {
            existing.insert(
                row.get::<_, String>(0),
                (row.get::<_, i64>(1), row.get::<_, bool>(2)),
            );
        }

        let mut write_cursors = Vec::new();
        let mut write_keys: Vec<&str> = Vec::new();
        let mut write_revs = Vec::new();
        let mut write_snaps: Vec<Option<PgJson<&UsageSnapshot>>> = Vec::new();
        for change in &req.changes {
            match existing.get(&change.key).copied() {
                Some((rev, _)) if change.revision < rev => {}
                Some((rev, same_payload)) if change.revision == rev => {
                    if !same_payload {
                        return Err(conflict());
                    }
                }
                _ => {
                    cursor = cursor.checked_add(1).ok_or_else(internal)?;
                    write_cursors.push(cursor);
                    write_keys.push(change.key.as_str());
                    write_revs.push(change.revision);
                    write_snaps.push(change.snapshot.as_ref().map(PgJson));
                }
            }
            acks.push(ChangeAck {
                key: change.key.clone(),
                revision: change.revision,
            });
        }

        if !write_keys.is_empty() {
            tx.execute(
                "INSERT INTO session_state(device_id, key, revision, snapshot)
                 SELECT $1, k, r, s
                 FROM UNNEST($2::text[], $3::bigint[], $4::jsonb[]) AS t(k, r, s)
                 ON CONFLICT(device_id, key)
                 DO UPDATE SET revision = EXCLUDED.revision, snapshot = EXCLUDED.snapshot",
                &[&did, &write_keys, &write_revs, &write_snaps],
            )
            .await
            .map_err(|_| internal())?;
            tx.execute(
                "INSERT INTO change_log(cursor, device_id, key, revision, snapshot)
                 SELECT c, $1, k, r, s
                 FROM UNNEST($2::bigint[], $3::text[], $4::bigint[], $5::jsonb[]) AS t(c, k, r, s)",
                &[&did, &write_cursors, &write_keys, &write_revs, &write_snaps],
            )
            .await
            .map_err(|_| internal())?;
            tx.execute(
                "UPDATE account_state SET cursor = $1 WHERE id = true",
                &[&cursor],
            )
            .await
            .map_err(|_| internal())?;
        }
    }
    tx.execute(
        "UPDATE devices SET last_sync_at=$2 WHERE id=$1",
        &[&did, &now_ms()],
    )
    .await
    .map_err(|_| internal())?;
    tx.commit().await.map_err(|_| internal())?;
    Ok(Json(PushResponse {
        protocol_version: PROTOCOL_VERSION,
        acknowledged: acks,
    }))
}
async fn lock_account(tx: &Transaction<'_>) -> ApiResult<i64> {
    tx.query_one(
        "SELECT cursor FROM account_state WHERE id=true FOR UPDATE",
        &[],
    )
    .await
    .map(|r| r.get(0))
    .map_err(|_| internal())
}
async fn bump_cursor(tx: &Transaction<'_>) -> ApiResult<i64> {
    tx.query_one(
        "UPDATE account_state SET cursor=cursor+1 WHERE id=true RETURNING cursor",
        &[],
    )
    .await
    .map(|r| r.get(0))
    .map_err(|_| internal())
}

#[derive(Deserialize)]
struct PullQuery {
    cursor: i64,
    limit: Option<i64>,
}
async fn pull(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PullQuery>,
) -> ApiResult<Json<PullResponse>> {
    let token_hash = bearer(&headers)?;
    if q.cursor < 0 {
        return Err(bad());
    }
    let limit = q.limit.unwrap_or(PULL_LIMIT);
    if !(1..=PULL_LIMIT).contains(&limit) {
        return Err(bad());
    }
    let mut lease = s.acquire_db().await?;
    let tx = lease.transaction().await?;
    let global = lock_account(&tx).await?;
    let _did = active_device_tx(&tx, &token_hash).await?;
    let rows = tx.query("SELECT cursor,device_id,key,revision,snapshot FROM change_log WHERE cursor>$1 ORDER BY cursor LIMIT $2",&[&q.cursor,&(limit+1)]).await.map_err(|_|internal())?.into_iter().map(|r|(r.get::<_,i64>(0),r.get::<_,String>(1),r.get::<_,String>(2),r.get::<_,i64>(3),r.get::<_,Option<Value>>(4))).collect::<Vec<_>>();
    let has_more = rows.len() > limit as usize;
    let rows = rows.into_iter().take(limit as usize).collect::<Vec<_>>();
    let devices = tx
        .query(
            "SELECT id,name,last_sync_at,revoked FROM devices ORDER BY id",
            &[],
        )
        .await
        .map_err(|_| internal())?
        .into_iter()
        .map(|r| DeviceInfo {
            id: r.get(0),
            name: r.get(1),
            last_sync_at: r.get(2),
            revoked: r.get(3),
        })
        .collect();
    let mut changes = rows
        .iter()
        .map(|(cursor, device_id, key, revision, snapshot)| {
            let snapshot = snapshot
                .as_ref()
                .map(|v| serde_json::from_value::<UsageSnapshot>(v.clone()).map_err(|_| internal()))
                .transpose()?;
            Ok(RemoteChange {
                cursor: *cursor,
                device_id: device_id.clone(),
                change: SyncChange {
                    key: key.clone(),
                    revision: *revision,
                    snapshot,
                },
            })
        })
        .collect::<ApiResult<Vec<_>>>()?;
    let initial_count = changes.len();
    let mut bytes = serde_json::to_vec(&devices).map_err(|_| internal())?.len();
    let mut keep = 0;
    for change in &changes {
        let size = serde_json::to_vec(change).map_err(|_| internal())?.len();
        if bytes + size > 1536 * 1024 {
            break;
        }
        bytes += size;
        keep += 1;
    }
    if initial_count > 0 && keep == 0 {
        return Err(ApiError(
            StatusCode::PAYLOAD_TOO_LARGE,
            "device roster or snapshot exceeds pull size limit",
        ));
    }
    changes.truncate(keep);
    let has_more = has_more || keep < initial_count;
    let next = changes.last().map(|change| change.cursor).unwrap_or(global);
    tx.commit().await.map_err(|_| internal())?;
    Ok(Json(PullResponse {
        protocol_version: PROTOCOL_VERSION,
        cursor: next,
        has_more,
        devices,
        changes,
    }))
}

#[derive(Deserialize)]
struct DevicesQuery {
    status: Option<String>,
}

async fn devices(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<DevicesQuery>,
) -> ApiResult<Json<DevicesResponse>> {
    let token_hash = bearer(&headers)?;
    let revoked_filter = parse_device_status_filter(q.status.as_deref())?;
    let mut lease = s.acquire_db().await?;
    let tx = lease.transaction().await?;
    lock_account(&tx).await?;
    authorize_reader_tx(&tx, &token_hash, &s).await?;
    let rows = tx
        .query(
            "SELECT d.id, d.name, d.last_sync_at, d.revoked,
                    COUNT(s.key) FILTER (WHERE s.snapshot IS NOT NULL) AS session_count
             FROM devices d
             LEFT JOIN session_state s ON s.device_id = d.id
             WHERE ($1::boolean IS NULL OR d.revoked = $1)
             GROUP BY d.id, d.name, d.last_sync_at, d.revoked
             ORDER BY d.id",
            &[&revoked_filter],
        )
        .await
        .map_err(|_| internal())?;
    let response = Json(DevicesResponse {
        protocol_version: PROTOCOL_VERSION,
        devices: rows
            .into_iter()
            .map(|r| DeviceSummary {
                id: r.get(0),
                name: r.get(1),
                last_sync_at: r.get(2),
                revoked: r.get(3),
                session_count: Some(r.get(4)),
            })
            .collect(),
    });
    tx.commit().await.map_err(|_| internal())?;
    Ok(response)
}

async fn device_detail(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<DeviceDetailResponse>> {
    let token_hash = bearer(&headers)?;
    if id.is_empty() || id.len() > 64 {
        return Err(bad());
    }
    let mut lease = s.acquire_db().await?;
    let tx = lease.transaction().await?;
    lock_account(&tx).await?;
    authorize_reader_tx(&tx, &token_hash, &s).await?;
    let row = tx
        .query_opt(
            "SELECT d.id, d.name, d.last_sync_at, d.revoked,
                    COUNT(s.key) FILTER (WHERE s.snapshot IS NOT NULL) AS session_count
             FROM devices d
             LEFT JOIN session_state s ON s.device_id = d.id
             WHERE d.id = $1
             GROUP BY d.id, d.name, d.last_sync_at, d.revoked",
            &[&id],
        )
        .await
        .map_err(|_| internal())?
        .ok_or_else(not_found)?;
    tx.commit().await.map_err(|_| internal())?;
    Ok(Json(DeviceDetailResponse {
        protocol_version: PROTOCOL_VERSION,
        device: DeviceSummary {
            id: row.get(0),
            name: row.get(1),
            last_sync_at: row.get(2),
            revoked: row.get(3),
            session_count: Some(row.get(4)),
        },
    }))
}

async fn account_status(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<AccountStatusResponse>> {
    let token_hash = bearer(&headers)?;
    let mut lease = s.acquire_db().await?;
    let tx = lease.transaction().await?;
    let cursor = lock_account(&tx).await?;
    authorize_reader_tx(&tx, &token_hash, &s).await?;
    let row = tx
        .query_one(
            "SELECT
                 (SELECT COUNT(*) FROM devices WHERE NOT revoked),
                 (SELECT COUNT(*) FROM devices WHERE revoked),
                 (SELECT MAX(last_sync_at) FROM devices),
                 (SELECT COUNT(*) FROM session_state WHERE snapshot IS NOT NULL)",
            &[],
        )
        .await
        .map_err(|_| internal())?;
    tx.commit().await.map_err(|_| internal())?;
    Ok(Json(AccountStatusResponse {
        protocol_version: PROTOCOL_VERSION,
        active_devices: row.get(0),
        revoked_devices: row.get(1),
        total_sessions: row.get(3),
        last_sync_at: row.get(2),
        cursor,
    }))
}

async fn create_pairing_code(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<PairingCodeCreated>> {
    owner(&headers, &s)?;
    let req: CreatePairingCodeRequest = if body.is_empty() {
        CreatePairingCodeRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| bad())?
    };
    let ttl_seconds = parse_pairing_ttl(req.ttl_seconds)?;
    let id = random_hex(8)?;
    let code = random_pairing_code()?;
    let normalized = normalize_pairing_code(&code).ok_or_else(internal)?;
    let code_hash = hash(normalized.as_bytes());
    let mut lease = s.acquire_db().await?;
    let tx = lease.transaction().await?;
    lock_account(&tx).await?;
    let now = now_ms();
    let expires_at = now.saturating_add(ttl_seconds.saturating_mul(1000));
    tx.execute("DELETE FROM pairing_codes WHERE expires_at <= $1", &[&now])
        .await
        .map_err(|_| internal())?;
    let active_count: i64 = tx
        .query_one(
            "SELECT COUNT(*) FROM pairing_codes WHERE used_at IS NULL AND expires_at > $1",
            &[&now],
        )
        .await
        .map_err(|_| internal())?
        .get(0);
    if active_count >= MAX_ACTIVE_PAIRING_CODES {
        return Err(too_many_requests());
    }
    tx.execute(
        "INSERT INTO pairing_codes(id,code_hash,created_at,expires_at) VALUES($1,$2,$3,$4)",
        &[&id, &code_hash, &now, &expires_at],
    )
    .await
    .map_err(|_| internal())?;
    tx.commit().await.map_err(|_| internal())?;
    Ok(Json(PairingCodeCreated {
        protocol_version: PROTOCOL_VERSION,
        id,
        code,
        created_at: now,
        expires_at,
    }))
}

async fn list_pairing_codes(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<PairingCodesResponse>> {
    owner(&headers, &s)?;
    let mut lease = s.acquire_db().await?;
    let tx = lease.transaction().await?;
    lock_account(&tx).await?;
    let now = now_ms();
    let rows = tx
        .query(
            "SELECT id, created_at, expires_at FROM pairing_codes
             WHERE used_at IS NULL AND expires_at > $1
             ORDER BY created_at DESC, id ASC",
            &[&now],
        )
        .await
        .map_err(|_| internal())?;
    let codes = rows
        .into_iter()
        .map(|r| PairingCodeInfo {
            id: r.get(0),
            created_at: r.get(1),
            expires_at: r.get(2),
        })
        .collect();
    tx.commit().await.map_err(|_| internal())?;
    Ok(Json(PairingCodesResponse {
        protocol_version: PROTOCOL_VERSION,
        codes,
    }))
}

async fn revoke_pairing_code(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<RevokedPairingCodeResponse>> {
    owner(&headers, &s)?;
    if id.is_empty() || id.len() > 64 {
        return Err(bad());
    }
    let mut lease = s.acquire_db().await?;
    let tx = lease.transaction().await?;
    lock_account(&tx).await?;
    let row = tx
        .query_opt(
            "DELETE FROM pairing_codes WHERE id=$1 AND used_at IS NULL RETURNING id",
            &[&id],
        )
        .await
        .map_err(|_| internal())?
        .ok_or_else(not_found)?;
    tx.commit().await.map_err(|_| internal())?;
    Ok(Json(RevokedPairingCodeResponse {
        protocol_version: PROTOCOL_VERSION,
        id: row.get(0),
        revoked: true,
    }))
}

async fn rename_device(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<RenameRequest>,
) -> ApiResult<Json<DeviceInfo>> {
    owner(&headers, &s)?;
    if !valid_name(&req.name) || id.len() > 64 {
        return Err(bad());
    }
    let mut lease = s.acquire_db().await?;
    let tx = lease.transaction().await?;
    lock_account(&tx).await?;
    let row = tx
        .query_opt(
            "UPDATE devices SET name=$2 WHERE id=$1 RETURNING name,last_sync_at,revoked",
            &[&id, &req.name],
        )
        .await
        .map_err(|_| internal())?
        .ok_or_else(bad)?;
    bump_cursor(&tx).await?;
    tx.commit().await.map_err(|_| internal())?;
    Ok(Json(DeviceInfo {
        id,
        name: row.get(0),
        last_sync_at: row.get(1),
        revoked: row.get(2),
    }))
}
async fn revoke_device(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<DeviceInfo>> {
    owner(&headers, &s)?;
    let mut lease = s.acquire_db().await?;
    let tx = lease.transaction().await?;
    lock_account(&tx).await?;
    let row = tx
        .query_opt(
            "UPDATE devices SET revoked=true WHERE id=$1 RETURNING name,last_sync_at,revoked",
            &[&id],
        )
        .await
        .map_err(|_| internal())?
        .ok_or_else(bad)?;
    bump_cursor(&tx).await?;
    tx.commit().await.map_err(|_| internal())?;
    Ok(Json(DeviceInfo {
        id,
        name: row.get(0),
        last_sync_at: row.get(1),
        revoked: row.get(2),
    }))
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PublicStats {
    sessions: usize,
    devices_with_snapshots: usize,
    token_buckets: TokenBreakdown,
    sessions_by_harness: std::collections::BTreeMap<String, usize>,
    cost_usd_floor: f64,
    updated_at: i64,
    completeness_caveat: &'static str,
    cost_caveat: &'static str,
    day_basis_caveat: &'static str,
}
async fn public_data(s: &AppState, slug: &str) -> ApiResult<PublicStats> {
    if s.public_slug.as_deref() != Some(slug) {
        return Err(ApiError(StatusCode::NOT_FOUND, "not found"));
    }
    let mut cache = s.public_cache.lock().await;
    if let Some((at, data)) = cache.as_ref()
        && at.elapsed() < std::time::Duration::from_secs(60)
    {
        return Ok(data.clone());
    }
    let mut lease = s.acquire_db().await?;
    let tx = lease.transaction().await?;
    let rows = tx
        .query(
            "SELECT device_id,snapshot FROM session_state WHERE snapshot IS NOT NULL",
            &[],
        )
        .await
        .map_err(|_| internal())?
        .into_iter()
        .map(|r| (r.get::<_, String>(0), r.get::<_, Option<Value>>(1)))
        .collect::<Vec<_>>();
    let updated_at = tx
        .query_one("SELECT COALESCE(MAX(last_sync_at),0) FROM devices", &[])
        .await
        .map_err(|_| internal())?
        .get(0);
    tx.commit().await.map_err(|_| internal())?;
    drop(lease);
    let snapshots = rows
        .iter()
        .filter_map(|(_, v)| v.as_ref())
        .filter_map(|v| serde_json::from_value::<UsageSnapshot>(v.clone()).ok())
        .collect::<Vec<_>>();
    let token_buckets = snapshots
        .iter()
        .fold(TokenBreakdown::default(), |mut total, v| {
            total.input = total.input.saturating_add(v.tokens.input);
            total.output = total.output.saturating_add(v.tokens.output);
            total.cache_read = total.cache_read.saturating_add(v.tokens.cache_read);
            total.cache_write = total.cache_write.saturating_add(v.tokens.cache_write);
            total.reasoning = total.reasoning.saturating_add(v.tokens.reasoning);
            total
        });
    let mut sessions_by_harness = std::collections::BTreeMap::new();
    for snapshot in &snapshots {
        let id = snapshot.harness.as_str();
        let label = if tokenwhor_core::types::HARNESS_IDS.contains(&id) {
            id.to_string()
        } else {
            "other".to_string()
        };
        *sessions_by_harness.entry(label).or_insert(0) += 1;
    }
    let cost = snapshots
        .iter()
        .filter_map(|v| v.cost_usd)
        .fold(0.0f64, |total, value| (total + value).min(1.0e12));
    let devices = rows
        .iter()
        .map(|r| &r.0)
        .collect::<std::collections::HashSet<_>>()
        .len();
    let data = PublicStats {
        sessions: snapshots.len(),
        devices_with_snapshots: devices,
        token_buckets,
        sessions_by_harness,
        cost_usd_floor: (cost * 100.0).floor() / 100.0,
        updated_at,
        completeness_caveat: "Only synced session snapshots are represented. Data sources that cannot provide snapshots are omitted, so totals may be incomplete.",
        cost_caveat: "Known reported and estimated session costs only; unknown costs are excluded. Rounded down to cents and capped at $1 trillion.",
        day_basis_caveat: "No public daily totals are included; session day basis comes from source snapshots.",
    };
    *cache = Some((std::time::Instant::now(), data.clone()));
    Ok(data)
}
fn cache_headers(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=60, stale-while-revalidate=300"),
    );
    // Only opt-in public responses are readable by arbitrary website origins.
    // Private sync endpoints intentionally have no permissive CORS headers.
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}
async fn public_stats(State(s): State<AppState>, Path(slug): Path<String>) -> ApiResult<Response> {
    let data = public_data(&s, &slug).await?;
    Ok(cache_headers(Json(data).into_response()))
}
fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
async fn public_card(State(s): State<AppState>, Path(slug): Path<String>) -> ApiResult<Response> {
    let d = public_data(&s, &slug).await?;
    let tokens = d
        .token_buckets
        .input
        .saturating_add(d.token_buckets.output)
        .saturating_add(d.token_buckets.cache_read)
        .saturating_add(d.token_buckets.cache_write)
        .saturating_add(d.token_buckets.reasoning);
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"560\" height=\"190\" viewBox=\"0 0 560 190\"><rect width=\"560\" height=\"190\" rx=\"18\" fill=\"#171717\"/><text x=\"28\" y=\"42\" fill=\"#fafafa\" font-family=\"sans-serif\" font-size=\"20\">Tokenwhor shared usage</text><text x=\"28\" y=\"92\" fill=\"#f0c674\" font-family=\"sans-serif\" font-size=\"30\">{} tokens</text><text x=\"28\" y=\"130\" fill=\"#ddd\" font-family=\"sans-serif\" font-size=\"16\">{} sessions · {} devices with snapshots · known cost floor ${:.2}</text><text x=\"28\" y=\"165\" fill=\"#999\" font-family=\"sans-serif\" font-size=\"11\">{}</text></svg>",
        tokens,
        d.sessions,
        d.devices_with_snapshots,
        d.cost_usd_floor,
        xml("Synced session snapshots only; totals may be incomplete.")
    );
    let response = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "image/svg+xml; charset=utf-8")],
        Body::from(svg),
    )
        .into_response();
    Ok(cache_headers(response))
}

pub async fn serve_from_env() -> Result<(), String> {
    let database_url =
        env::var("DATABASE_URL").map_err(|_| "DATABASE_URL is required".to_string())?;
    let owner_token = env::var("OWNER_TOKEN").map_err(|_| "OWNER_TOKEN is required".to_string())?;
    let public_slug = if env::var("PUBLIC_SHARING").ok().as_deref() == Some("true") {
        Some(
            env::var("PUBLIC_SLUG")
                .map_err(|_| "PUBLIC_SLUG is required when PUBLIC_SHARING=true".to_string())?,
        )
    } else {
        None
    };
    let bind = env::var("BIND").unwrap_or_else(|_| "0.0.0.0".into());
    let port = env::var("PORT")
        .unwrap_or_else(|_| "8080".into())
        .parse::<u16>()
        .map_err(|_| "PORT must be a valid TCP port".to_string())?;
    let bind: IpAddr = bind
        .parse()
        .map_err(|_| "BIND must be a valid IPv4 or IPv6 address".to_string())?;
    let addr = SocketAddr::new(bind, port);
    let state = AppState::connect(&database_url, &owner_token, public_slug).await?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|_| "could not bind server listener".to_string())?;
    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|_| "HTTP server failed".to_string())?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_plaintext_checks_the_effective_tcp_address() {
        assert!(database_config("host=localhost hostaddr=192.0.2.1 sslmode=disable").is_err());
        assert!(database_config("hostaddr=127.0.0.1,192.0.2.1 sslmode=disable").is_err());
        assert_eq!(
            database_config("hostaddr=127.0.0.2,::1 sslmode=disable")
                .unwrap()
                .get_ssl_mode(),
            SslMode::Disable
        );
        assert_eq!(
            database_config("host=database.example sslmode=prefer")
                .unwrap()
                .get_ssl_mode(),
            SslMode::Require
        );
    }

    #[test]
    fn database_plaintext_pins_localhost_and_retains_connection_options() {
        let config = database_config(
            "host=localhost,127.0.0.2,::1 port=5511,5512,5513 sslmode=disable \
             user=example dbname=usage options='-c statement_timeout=1000' \
             target_session_attrs=read-write keepalives_idle=45",
        )
        .unwrap();
        let mut expected: Config = "host=::1,127.0.0.1,127.0.0.2,::1 port=5511,5511,5512,5513 \
             sslmode=disable user=example dbname=usage options='-c statement_timeout=1000' \
             target_session_attrs=read-write keepalives_idle=45"
            .parse()
            .unwrap();
        expected.connect_timeout(std::time::Duration::from_secs(10));
        assert_eq!(config, expected);
        assert!(database_config("host=localhost,database.example sslmode=disable").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn database_plaintext_preserves_unix_socket_fallback() {
        let config =
            database_config("host=/var/run/postgresql,localhost port=5433 sslmode=disable")
                .unwrap();
        assert_eq!(
            config.get_hosts(),
            [
                Host::Unix("/var/run/postgresql".into()),
                Host::Tcp("::1".into()),
                Host::Tcp("127.0.0.1".into())
            ]
        );
        assert_eq!(config.get_ports(), [5433, 5433, 5433]);
    }
    #[test]
    fn token_hash_is_stable_and_not_the_token() {
        let token = "a-long-test-token-that-is-not-a-secret";
        assert_eq!(hash(token.as_bytes()), hash(token.as_bytes()));
        assert_ne!(hash(token.as_bytes()), token.as_bytes());
    }

    #[test]
    fn random_pairing_code_has_expected_format_and_normalizes() {
        let code = random_pairing_code().unwrap();
        assert_eq!(code.len(), 14);
        assert_eq!(&code[4..5], "-");
        assert_eq!(&code[9..10], "-");
        let normalized = normalize_pairing_code(&code).expect("valid pairing code");
        assert_eq!(normalized.len(), PAIRING_CODE_LEN);
        assert_eq!(
            normalize_pairing_code(&code.to_lowercase()).as_deref(),
            Some(normalized.as_str())
        );
    }

    #[test]
    fn device_status_filter_and_pairing_ttl_validation() {
        assert_eq!(parse_device_status_filter(None).unwrap(), None);
        assert_eq!(parse_device_status_filter(Some("all")).unwrap(), None);
        assert_eq!(
            parse_device_status_filter(Some("active")).unwrap(),
            Some(false)
        );
        assert_eq!(
            parse_device_status_filter(Some("revoked")).unwrap(),
            Some(true)
        );
        assert!(parse_device_status_filter(Some("unknown")).is_err());

        assert_eq!(parse_pairing_ttl(None).unwrap(), DEFAULT_PAIRING_TTL_SECS);
        assert_eq!(parse_pairing_ttl(Some(60)).unwrap(), 60);
        assert_eq!(parse_pairing_ttl(Some(900)).unwrap(), 900);
        assert!(parse_pairing_ttl(Some(59)).is_err());
        assert!(parse_pairing_ttl(Some(901)).is_err());
    }

    #[test]
    fn names_and_svg_text_are_bounded_and_escaped() {
        assert!(valid_name("Laptop"));
        assert!(!valid_name("  "));
        assert!(!valid_name(&"x".repeat(MAX_NAME + 1)));
        assert_eq!(xml("<a & 'b'>\""), "&lt;a &amp; &apos;b&apos;&gt;&quot;");
    }
    #[test]
    fn rejects_invalid_numeric_snapshots() {
        let mut s = UsageSnapshot {
            key: "opaque".into(),
            harness: "codex".into(),
            model: "model".into(),
            model_basis: None,
            started_at: 1,
            last_active_at: 2,
            tokens: TokenBreakdown::default(),
            cost_usd: None,
            cost_source: tokenwhor_core::types::CostSource::Unknown,
            models: vec![],
            daily: None,
            day_basis: None,
        };
        assert!(valid_snapshot(&s));
        s.tokens.input = -1;
        assert!(!valid_snapshot(&s));
        s.tokens.input = 0;
        s.cost_usd = Some(f64::NAN);
        assert!(!valid_snapshot(&s));
    }
}
