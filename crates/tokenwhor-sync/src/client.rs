//! Synchronous, bounded HTTP client and private per-device configuration.
use crate::protocol::*;
use reqwest::{
    Method,
    blocking::{Client, ClientBuilder, Response},
};
use serde::{Deserialize, Serialize};
use std::{
    fmt, fs,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

const MAX_RESPONSE: u64 = 2 * 1024 * 1024;
const CONFIG_FILE: &str = "cloud-device.json";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloudConfig {
    pub url: String,
    pub device_id: String,
    pub token: String,
}
impl fmt::Debug for CloudConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudConfig")
            .field("url", &redact_url(&self.url))
            .field("device_id", &self.device_id)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

fn read_config_bytes(data_dir: &Path) -> Result<Option<Vec<u8>>, String> {
    let p = config_path(data_dir);
    match fs::symlink_metadata(&p) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("failed to inspect cloud configuration".into()),
    }
    ensure_private_directory(data_dir)?;
    ensure_private_file(&p)?;
    fs::read(&p)
        .map(Some)
        .map_err(|_| "failed to read cloud configuration".to_string())
}

/// Identifies the private bytes the user reviewed even when their JSON cannot be parsed.
pub fn config_fingerprint(data_dir: &Path) -> Result<Option<[u8; 32]>, String> {
    use sha2::{Digest, Sha256};
    Ok(read_config_bytes(data_dir)?.map(|bytes| Sha256::digest(&bytes).into()))
}

pub fn load_config(data_dir: &Path) -> Result<Option<CloudConfig>, String> {
    let Some(bytes) = read_config_bytes(data_dir)? else {
        return Ok(None);
    };
    let cfg: CloudConfig =
        serde_json::from_slice(&bytes).map_err(|_| "invalid cloud configuration".to_string())?;
    validate_url(&cfg.url)?;
    if cfg.device_id.is_empty() || cfg.token.is_empty() {
        return Err("invalid cloud configuration".into());
    }
    Ok(Some(cfg))
}
pub fn save_config(data_dir: &Path, config: &CloudConfig) -> Result<(), String> {
    validate_url(&config.url)?;
    if config.device_id.is_empty() || config.token.is_empty() {
        return Err("invalid cloud configuration".into());
    }
    fs::create_dir_all(data_dir)
        .map_err(|_| "failed to create cloud configuration directory".to_string())?;
    ensure_private_directory(data_dir)?;
    let path = config_path(data_dir);
    let bytes = serde_json::to_vec(config)
        .map_err(|_| "failed to encode cloud configuration".to_string())?;
    if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err("cloud configuration path must not be a symlink".into());
    }
    write_config_atomically(&path, &bytes)
}
pub fn remove_config(data_dir: &Path) -> Result<(), String> {
    match fs::remove_file(config_path(data_dir)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("failed to remove cloud configuration".into()),
    }
}
pub fn is_configured(dir: &Path) -> bool {
    config_path(dir).is_file()
}

fn config_path(p: &Path) -> PathBuf {
    p.join(CONFIG_FILE)
}

fn open_config_lock(data_dir: &Path) -> Result<fs::File, String> {
    ensure_private_directory(data_dir)?;
    let path = data_dir.join("cloud-device.lock");
    if fs::symlink_metadata(&path).is_ok() {
        ensure_private_file(&path)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(path)
        .map_err(|_| "could not open cloud config lock")?;
    Ok(file)
}

pub fn lock_config(data_dir: &Path) -> Result<fs::File, String> {
    let file = open_config_lock(data_dir)?;
    file.lock()
        .map_err(|_| "could not lock cloud configuration")?;
    Ok(file)
}

pub fn try_lock_config(data_dir: &Path) -> Result<Option<fs::File>, String> {
    let file = open_config_lock(data_dir)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(_)) => Err("could not lock cloud configuration".into()),
    }
}

#[cfg(unix)]
fn ensure_private_directory(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| "invalid cloud configuration directory".to_string())?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err("cloud configuration directory must be a real directory".into());
    }
    if metadata.mode() & 0o777 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|_| "failed to restrict cloud configuration directory".to_string())?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_private_directory(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| "invalid cloud configuration directory".to_string())?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err("cloud configuration directory must be a real directory".into());
    }
    Ok(())
}

#[cfg(unix)]
fn ensure_private_file(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let metadata =
        fs::symlink_metadata(path).map_err(|_| "invalid cloud configuration file".to_string())?;
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.mode() & 0o077 != 0 {
        return Err("cloud configuration file must be a private regular file".into());
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_private_file(path: &Path) -> Result<(), String> {
    let metadata =
        fs::symlink_metadata(path).map_err(|_| "invalid cloud configuration file".to_string())?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("cloud configuration file must be a regular file".into());
    }
    Ok(())
}

fn write_config_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::{
        io::Write,
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .ok_or_else(|| "invalid cloud configuration path".to_string())?;
    for _ in 0..32 {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(
            ".cloud-device-{}-{nonce}-{sequence}.tmp",
            std::process::id()
        ));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = match options.open(&temp) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("failed to create cloud configuration temp file".into()),
        };
        let result = (|| {
            let mut file = file;
            file.write_all(bytes)
                .map_err(|_| "failed to write cloud configuration".to_string())?;
            file.sync_all()
                .map_err(|_| "failed to sync cloud configuration".to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))
                    .map_err(|_| "failed to restrict cloud configuration temp file".to_string())?;
            }
            drop(file);
            fs::rename(&temp, path)
                .map_err(|_| "failed to install cloud configuration".to_string())?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        return result;
    }
    Err("could not allocate a unique cloud configuration temp file".into())
}

fn validate_url(raw: &str) -> Result<Url, String> {
    let u = Url::parse(raw).map_err(|_| "invalid cloud URL".to_string())?;
    let local = match u.host() {
        Some(url::Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if u.scheme() != "https" && !(u.scheme() == "http" && local) {
        return Err("cloud URL must use HTTPS (HTTP is allowed only for localhost)".into());
    }
    if !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return Err("cloud URL must not contain credentials, query, or fragment".into());
    }
    Ok(u)
}

fn client_builder(url: &Url, timeout: Duration) -> ClientBuilder {
    let mut builder = Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none());
    if url.scheme() == "http" {
        // Plaintext is limited to loopback. Do not send it through a system
        // proxy or let DNS send a localhost name to an external address.
        builder = builder.no_proxy();
        if let Some(url::Host::Domain(name)) = url.host() {
            use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
            builder = builder.resolve_to_addrs(
                name,
                &[
                    SocketAddr::from((Ipv6Addr::LOCALHOST, 0)),
                    SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                ],
            );
        }
    }
    builder
}

/// Probe readiness without transmitting owner or device credentials.
pub fn check_server(raw: &str, timeout: Duration) -> Result<(), String> {
    let url = validate_url(raw)?;
    let endpoint = format!(
        "{}{}/health",
        url.origin().ascii_serialization(),
        url.path().trim_end_matches('/')
    );
    let response = client_builder(&url, timeout)
        .build()
        .map_err(|_| "Could not initialize connection check.".to_string())?
        .get(endpoint)
        .send()
        .map_err(|_| "Server unreachable. Check the address or continue locally.".to_string())?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(format!(
            "Server health check returned {}.",
            response.status()
        ))
    }
}
fn redact_url(s: &str) -> String {
    validate_url(s)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_else(|_| "[INVALID URL]".into())
}

#[derive(Clone)]
pub struct HttpClient {
    config: CloudConfig,
    client: Client,
}
impl HttpClient {
    pub fn new(config: &CloudConfig, timeout: Duration) -> Result<Self, String> {
        if config.device_id.is_empty() || config.token.is_empty() {
            return Err("invalid cloud configuration".into());
        }
        let u = validate_url(&config.url)?;
        let mut base = u;
        if !base.path().ends_with('/') {
            let p = format!("{}/", base.path());
            base.set_path(&p)
        }
        let client = client_builder(&base, timeout)
            .build()
            .map_err(|_| "failed to initialize HTTP client".to_string())?;
        Ok(Self {
            config: CloudConfig {
                url: base.to_string(),
                device_id: config.device_id.clone(),
                token: config.token.clone(),
            },
            client,
        })
    }
    fn request<T: for<'de> Deserialize<'de>>(
        &self,
        method: Method,
        path: &str,
        query: Option<&[(&str, String)]>,
        body: Option<&impl Serialize>,
    ) -> Result<T, String> {
        let mut u = validate_url(&self.config.url)?;
        let prefix = u.path().trim_end_matches('/');
        u.set_path(&format!("{prefix}{path}"));
        let mut req = self
            .client
            .request(method, u)
            .bearer_auth(&self.config.token);
        if let Some(q) = query {
            req = req.query(q)
        }
        if let Some(b) = body {
            req = req.json(b)
        }
        let response = req
            .send()
            .map_err(|_| "cloud request failed or timed out".to_string())?;
        decode(response)
    }
    pub fn push(&self, request: &PushRequest) -> Result<PushResponse, String> {
        if request.protocol_version != PROTOCOL_VERSION {
            return Err("unsupported protocol version".into());
        }
        if request.changes.len() > MAX_BATCH_SIZE
            || serde_json::to_vec(request)
                .map_err(|_| "failed to encode cloud request".to_string())?
                .len() as u64
                > MAX_RESPONSE
        {
            return Err("cloud request exceeded size limit".into());
        }
        let response: PushResponse = self.request(Method::POST, "/v1/push", None, Some(request))?;
        if response.protocol_version != PROTOCOL_VERSION {
            return Err("unsupported cloud protocol version".into());
        }
        let mut acknowledged = std::collections::HashSet::new();
        for ack in &response.acknowledged {
            if !acknowledged.insert(ack.key.as_str())
                || !request
                    .changes
                    .iter()
                    .any(|change| change.key == ack.key && change.revision == ack.revision)
            {
                return Err("invalid cloud acknowledgement".into());
            }
        }
        if acknowledged.len() != request.changes.len() {
            return Err("incomplete cloud acknowledgement".into());
        }
        Ok(response)
    }
    pub fn pull(&self, cursor: i64) -> Result<PullResponse, String> {
        let response: PullResponse = self.request(
            Method::GET,
            "/v1/pull",
            Some(&[("cursor", cursor.to_string()), ("limit", "200".into())]),
            None::<&PushRequest>,
        )?;
        if response.protocol_version != PROTOCOL_VERSION
            || response.cursor < cursor
            || response.changes.len() > MAX_BATCH_SIZE
            || response
                .changes
                .first()
                .is_some_and(|change| change.cursor <= cursor)
            || response.has_more
                && response.changes.last().map(|change| change.cursor) != Some(response.cursor)
        {
            return Err("invalid cloud pull response".into());
        }
        Ok(response)
    }
    pub fn devices(&self) -> Result<DevicesResponse, String> {
        self.devices_with_status(None)
    }
    pub fn devices_with_status(&self, status: Option<&str>) -> Result<DevicesResponse, String> {
        let query = status.map(|s| [("status", s.to_string())]);
        self.request(
            Method::GET,
            "/v1/devices",
            query.as_ref().map(|q| q.as_slice()),
            None::<&PushRequest>,
        )
    }
    pub fn device(&self, id: &str) -> Result<DeviceDetailResponse, String> {
        let id = percent_encode(id);
        self.request(
            Method::GET,
            &format!("/v1/devices/{id}"),
            None,
            None::<&PushRequest>,
        )
    }
    pub fn status(&self) -> Result<AccountStatusResponse, String> {
        self.request(Method::GET, "/v1/status", None, None::<&PushRequest>)
    }
}
fn decode<T: for<'de> Deserialize<'de>>(r: Response) -> Result<T, String> {
    if r.content_length().is_some_and(|n| n > MAX_RESPONSE) {
        return Err("cloud response exceeded size limit".into());
    }
    let status = r.status();
    let mut bytes = Vec::new();
    r.take(MAX_RESPONSE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "failed to read cloud response".to_string())?;
    if bytes.len() as u64 > MAX_RESPONSE {
        return Err("cloud response exceeded size limit".into());
    }
    if !status.is_success() {
        return Err(format!("cloud request returned HTTP {}", status.as_u16()));
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid cloud response".into())
}

pub fn enroll(
    url: &str,
    owner_token: &str,
    name: &str,
    timeout: Duration,
) -> Result<Enrollment, String> {
    enroll_installation(url, owner_token, name, None, timeout)
}

pub fn enroll_installation(
    url: &str,
    owner_token: &str,
    name: &str,
    installation_id: Option<&str>,
    timeout: Duration,
) -> Result<Enrollment, String> {
    decode_enrollment(send_enrollment(
        url,
        owner_token,
        name,
        installation_id,
        None,
        timeout,
    )?)
}

pub enum EnrollmentAttempt {
    Enrolled(Enrollment),
    Stale { floor: i64 },
}

/// Send one numbered enrollment. The caller owns attempt allocation and retries.
pub fn enroll_installation_ordered(
    url: &str,
    owner_token: &str,
    name: &str,
    installation_id: &str,
    attempt: i64,
    timeout: Duration,
) -> Result<EnrollmentAttempt, String> {
    let response = send_enrollment(
        url,
        owner_token,
        name,
        Some(installation_id),
        Some(attempt),
        timeout,
    )?;
    if response.status() == reqwest::StatusCode::CONFLICT
        && let Some(value) = response.headers().get(ENROLLMENT_FLOOR_HEADER)
    {
        let floor = value
            .to_str()
            .ok()
            .and_then(parse_enrollment_attempt)
            .filter(|floor| *floor >= attempt)
            .ok_or("invalid enrollment conflict floor")?;
        return Ok(EnrollmentAttempt::Stale { floor });
    }
    decode_enrollment(response).map(EnrollmentAttempt::Enrolled)
}

fn decode_enrollment(response: Response) -> Result<Enrollment, String> {
    let enrollment = decode(response)?;
    validate_enrollment(&enrollment)?;
    Ok(enrollment)
}

fn validate_enrollment(enrollment: &Enrollment) -> Result<(), String> {
    if enrollment.protocol_version != PROTOCOL_VERSION
        || enrollment.device.revoked
        || enrollment.device.id.trim().is_empty()
        || enrollment.token.is_empty()
        || !enrollment.token.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err("invalid cloud enrollment response".into());
    }
    Ok(())
}

fn send_enrollment(
    url: &str,
    owner_token: &str,
    name: &str,
    installation_id: Option<&str>,
    attempt: Option<i64>,
    timeout: Duration,
) -> Result<Response, String> {
    let secret = owner_token.trim();
    if secret.is_empty() {
        return Err("owner token is required".into());
    }
    let u = validate_url(url)?;
    let client = client_builder(&u, timeout)
        .build()
        .map_err(|_| "failed to initialize HTTP client".to_string())?;
    let mut request = client
        .post(format!(
            "{}{}/v1/enroll",
            u.origin().ascii_serialization(),
            u.path().trim_end_matches('/')
        ))
        .bearer_auth(secret)
        .json(&EnrollRequest {
            protocol_version: PROTOCOL_VERSION,
            name: name.into(),
            installation_id: installation_id.map(str::to_owned),
        });
    if let Some(attempt) = attempt {
        request = request.header(ENROLLMENT_ATTEMPT_HEADER, attempt);
    }
    request
        .send()
        .map_err(|_| "enrollment request failed or timed out".to_string())
}

pub fn list_devices(
    url: &str,
    token: &str,
    status: Option<&str>,
    timeout: Duration,
) -> Result<DevicesResponse, String> {
    let query = status.map(|s| [("status", s.to_string())]);
    bearer_request::<(), DevicesResponse>(
        url,
        token,
        Method::GET,
        "/v1/devices",
        query.as_ref().map(|q| q.as_slice()),
        None,
        timeout,
    )
}
pub fn get_device(
    url: &str,
    token: &str,
    id: &str,
    timeout: Duration,
) -> Result<DeviceDetailResponse, String> {
    let id = percent_encode(id);
    bearer_request::<(), DeviceDetailResponse>(
        url,
        token,
        Method::GET,
        &format!("/v1/devices/{id}"),
        None,
        None,
        timeout,
    )
}
pub fn account_status(
    url: &str,
    token: &str,
    timeout: Duration,
) -> Result<AccountStatusResponse, String> {
    bearer_request::<(), AccountStatusResponse>(
        url,
        token,
        Method::GET,
        "/v1/status",
        None,
        None,
        timeout,
    )
}
pub fn create_pairing_code(
    url: &str,
    owner_token: &str,
    ttl_seconds: Option<i64>,
    timeout: Duration,
) -> Result<PairingCodeCreated, String> {
    bearer_request(
        url,
        owner_token,
        Method::POST,
        "/v1/pairing-codes",
        None,
        Some(&CreatePairingCodeRequest { ttl_seconds }),
        timeout,
    )
}
pub fn list_pairing_codes(
    url: &str,
    owner_token: &str,
    timeout: Duration,
) -> Result<PairingCodesResponse, String> {
    bearer_request::<(), PairingCodesResponse>(
        url,
        owner_token,
        Method::GET,
        "/v1/pairing-codes",
        None,
        None,
        timeout,
    )
}
pub fn revoke_pairing_code(
    url: &str,
    owner_token: &str,
    id: &str,
    timeout: Duration,
) -> Result<RevokedPairingCodeResponse, String> {
    let id = percent_encode(id);
    bearer_request::<(), RevokedPairingCodeResponse>(
        url,
        owner_token,
        Method::DELETE,
        &format!("/v1/pairing-codes/{id}"),
        None,
        None,
        timeout,
    )
}
pub fn rename_device(
    url: &str,
    owner_token: &str,
    id: &str,
    name: &str,
    timeout: Duration,
) -> Result<DeviceInfo, String> {
    let id = percent_encode(id);
    bearer_request(
        url,
        owner_token,
        Method::PATCH,
        &format!("/v1/devices/{id}"),
        None,
        Some(&RenameRequest { name: name.into() }),
        timeout,
    )
}
pub fn revoke_device(
    url: &str,
    owner_token: &str,
    id: &str,
    timeout: Duration,
) -> Result<DeviceInfo, String> {
    let id = percent_encode(id);
    bearer_request::<(), DeviceInfo>(
        url,
        owner_token,
        Method::DELETE,
        &format!("/v1/devices/{id}"),
        None,
        None,
        timeout,
    )
}
fn bearer_request<B: Serialize, T: for<'de> Deserialize<'de>>(
    url: &str,
    token: &str,
    method: Method,
    path: &str,
    query: Option<&[(&str, String)]>,
    body: Option<&B>,
    timeout: Duration,
) -> Result<T, String> {
    let token = token.trim();
    if token.is_empty() {
        return Err("authorization token is required".into());
    }
    let mut u = validate_url(url)?;
    let prefix = u.path().trim_end_matches('/');
    u.set_path(&format!("{prefix}{path}"));
    let client = client_builder(&u, timeout)
        .build()
        .map_err(|_| "failed to initialize HTTP client".to_string())?;
    let mut req = client.request(method, u).bearer_auth(token);
    if let Some(q) = query {
        req = req.query(q);
    }
    if let Some(b) = body {
        req = req.json(b);
    }
    decode(
        req.send()
            .map_err(|_| "cloud request failed or timed out".to_string())?,
    )
}
fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    fn unique_test_dir() -> PathBuf {
        use std::{
            sync::atomic::{AtomicU64, Ordering},
            time::{SystemTime, UNIX_EPOCH},
        };
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        loop {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!(
                "tokenwhor-sync-{}-{nonce}-{sequence}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return path,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create unique test directory: {error}"),
            }
        }
    }
    #[test]
    fn url_rules_and_redacted_debug() {
        assert!(validate_url("https://example.com").is_ok());
        assert!(validate_url("http://127.0.0.1:8080").is_ok());
        assert!(validate_url("http://127.0.0.2:8080").is_ok());
        assert!(validate_url("http://[::1]:8080").is_ok());
        for s in [
            "http://example.com",
            "https://u:p@example.com",
            "https://example.com/?token=abc",
            "https://example.com/#x",
        ] {
            assert!(validate_url(s).is_err())
        }
        let c = CloudConfig {
            url: "https://example.com".into(),
            device_id: "d".into(),
            token: "super-secret".into(),
        };
        assert!(!format!("{c:?}").contains("super-secret"));
    }

    #[test]
    fn enrollment_accepts_server_assigned_device_ids_and_opaque_tokens() {
        let mut enrollment = Enrollment {
            protocol_version: PROTOCOL_VERSION,
            device: DeviceInfo {
                id: "installation-a".into(),
                name: "Laptop".into(),
                last_sync_at: None,
                revoked: false,
            },
            token: "synthetic-enrollment-token".into(),
        };
        assert!(validate_enrollment(&enrollment).is_ok());
        enrollment.protocol_version += 1;
        assert!(validate_enrollment(&enrollment).is_err());
        enrollment.protocol_version = PROTOCOL_VERSION;
        enrollment.token.push('\n');
        assert!(validate_enrollment(&enrollment).is_err());
    }
    #[test]
    fn config_is_roundtripped_in_tempdir() {
        let d = unique_test_dir();
        let c = CloudConfig {
            url: "http://localhost:8899".into(),
            device_id: "dev".into(),
            token: "secret".into(),
        };
        save_config(&d, &c).unwrap();
        assert_eq!(load_config(&d).unwrap().unwrap().token, "secret");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(config_path(&d)).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&d).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        remove_config(&d).unwrap();
        let _ = fs::remove_dir(d);
    }

    #[cfg(unix)]
    #[test]
    fn config_symlink_is_rejected_without_touching_target() {
        use std::os::unix::fs::symlink;
        let d = unique_test_dir();
        let target = d.join("target.json");
        fs::write(&target, b"sensitive target").unwrap();
        symlink(&target, config_path(&d)).unwrap();
        assert!(load_config(&d).is_err());
        assert_eq!(fs::read(target).unwrap(), b"sensitive target");
        fs::remove_file(config_path(&d)).unwrap();
        fs::remove_file(d.join("target.json")).unwrap();
        fs::remove_dir(d).unwrap();
    }

    #[test]
    fn push_sends_bearer_and_json_to_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let len = headers
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= end + 4 + len {
                        break;
                    }
                }
            }
            let request = String::from_utf8_lossy(&request).to_string();
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("authorization: bearer test-device-token")
            );
            assert!(request.contains("\"protocolVersion\":1"));
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 39\r\nConnection: close\r\n\r\n{\"protocolVersion\":1,\"acknowledged\":[]}").unwrap();
        });
        let config = CloudConfig {
            url: format!("http://synthetic-tokenwhor.localhost:{}", addr.port()),
            device_id: "device".into(),
            token: "test-device-token".into(),
        };
        let client = HttpClient::new(&config, Duration::from_secs(2)).unwrap();
        let result = client
            .push(&PushRequest {
                protocol_version: PROTOCOL_VERSION,
                changes: vec![],
            })
            .unwrap();
        assert_eq!(result.protocol_version, PROTOCOL_VERSION);
        server.join().unwrap();
    }

    #[test]
    fn mock_server_timeout_is_bounded() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(150));
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 34\r\nConnection: close\r\n\r\n{\"protocolVersion\":1,\"devices\":[]}");
        });
        let config = CloudConfig {
            url: format!("http://{addr}"),
            device_id: "device".into(),
            token: "test-token".into(),
        };
        let client = HttpClient::new(&config, Duration::from_millis(20)).unwrap();
        assert!(client.devices().is_err());
        server.join().unwrap();
    }

    #[test]
    fn pairing_codes_status_and_filtered_devices_hit_expected_routes() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let cases = [
                (
                    "POST /v1/pairing-codes ",
                    r#"{"protocolVersion":1,"id":"pc1","code":"K7M9-P2QX-4R8V","createdAt":100,"expiresAt":400}"#,
                ),
                (
                    "GET /v1/pairing-codes ",
                    r#"{"protocolVersion":1,"codes":[{"id":"pc1","createdAt":100,"expiresAt":400}]}"#,
                ),
                (
                    "DELETE /v1/pairing-codes/pc1 ",
                    r#"{"protocolVersion":1,"id":"pc1","revoked":true}"#,
                ),
                (
                    "GET /v1/devices?status=active ",
                    r#"{"protocolVersion":1,"devices":[{"id":"d1","name":"Laptop","lastSyncAt":200,"revoked":false,"sessionCount":5}]}"#,
                ),
                (
                    "GET /v1/status ",
                    r#"{"protocolVersion":1,"activeDevices":1,"revokedDevices":0,"totalSessions":5,"lastSyncAt":200,"cursor":9}"#,
                ),
            ];
            for (expected_line, body) in cases {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 1024];
                loop {
                    let n = stream.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    if let Some(end) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&req[..end]).to_ascii_lowercase();
                        let len = headers
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length: "))
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(0);
                        if req.len() >= end + 4 + len {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&req);
                assert!(
                    text.starts_with(expected_line),
                    "unexpected request: {text}"
                );
                assert!(
                    text.to_ascii_lowercase()
                        .contains("authorization: bearer owner-secret")
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });
        let url = format!("http://{addr}");
        let created =
            create_pairing_code(&url, "owner-secret", Some(300), Duration::from_secs(2)).unwrap();
        assert_eq!(created.code, "K7M9-P2QX-4R8V");
        let listed = list_pairing_codes(&url, "owner-secret", Duration::from_secs(2)).unwrap();
        assert_eq!(listed.codes.len(), 1);
        let revoked =
            revoke_pairing_code(&url, "owner-secret", "pc1", Duration::from_secs(2)).unwrap();
        assert!(revoked.revoked);
        let devs =
            list_devices(&url, "owner-secret", Some("active"), Duration::from_secs(2)).unwrap();
        assert_eq!(devs.devices[0].session_count, Some(5));
        let st = account_status(&url, "owner-secret", Duration::from_secs(2)).unwrap();
        assert_eq!(st.active_devices, 1);
        assert_eq!(st.total_sessions, 5);
        server.join().unwrap();
    }
}
