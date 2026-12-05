//! Bounded cloud refresh for interactive viewers and explicit sync commands.
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};
use tokenwhor_core::types::HarnessId;
use tokenwhor_store::{BoundCloud, HistoryDb};
use tokenwhor_sync::{
    client::{self, CloudConfig, EnrollmentAttempt, HttpClient},
    protocol::{DeviceInfo, MAX_BATCH_SIZE, PROTOCOL_VERSION, PushRequest},
};

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
pub const CLI_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub const SYNC_BUSY: &str = "Another sync or enrollment is in progress.";
const STARTUP_BUDGET: Duration = Duration::from_secs(15);
const CLI_SYNC_BUDGET: Duration = Duration::from_secs(120);
pub(crate) const SYNC_PENDING: &str = "Sync is in progress. Refresh to continue.";

/// The enrollment worker holds the installation lock through allocation,
/// HTTP, conflict recovery and credential publication. Cancellation is
/// checked before each request and again before publishing credentials.
pub fn enroll_cloud<'db>(
    db: &'db HistoryDb,
    data_dir: &Path,
    url: &str,
    name: &str,
    owner_token: &str,
    is_cancelled: impl Fn() -> bool,
) -> Result<(BoundCloud<'db>, DeviceInfo), String> {
    if is_cancelled() {
        return Err("enrollment cancelled".into());
    }
    let _guard = client::lock_config(data_dir)?;
    enroll_locked(data_dir, db, url, name, owner_token, is_cancelled)
}

/// The caller holds the installation lock until the reviewed changes are saved.
pub(crate) fn enroll_locked<'db>(
    data_dir: &Path,
    db: &'db HistoryDb,
    url: &str,
    name: &str,
    owner_token: &str,
    is_cancelled: impl Fn() -> bool,
) -> Result<(BoundCloud<'db>, DeviceInfo), String> {
    enroll_locked_with(
        data_dir,
        db,
        url,
        name,
        owner_token,
        REQUEST_TIMEOUT,
        is_cancelled,
    )
}

fn enroll_locked_with<'db>(
    data_dir: &Path,
    db: &'db HistoryDb,
    url: &str,
    name: &str,
    owner_token: &str,
    request_timeout: Duration,
    is_cancelled: impl Fn() -> bool,
) -> Result<(BoundCloud<'db>, DeviceInfo), String> {
    let check_cancelled = || {
        if is_cancelled() {
            Err("enrollment cancelled")
        } else {
            Ok(())
        }
    };
    check_cancelled()?;
    let id = db
        .device_id()
        .map_err(|error| format!("could not read installation identity: {error}"))?;
    let mut conflict_floor = None;
    let enrollment = loop {
        let attempt = db
            .reserve_enrollment_attempt(conflict_floor.unwrap_or(0))
            .map_err(|error| error.to_string())?;
        check_cancelled()?;
        let result = client::enroll_installation_ordered(
            url,
            owner_token,
            name,
            &id,
            attempt,
            request_timeout,
        );
        check_cancelled()?;
        match result.map_err(|error| format!("enrollment failed: {error}"))? {
            EnrollmentAttempt::Enrolled(enrollment) => break enrollment,
            EnrollmentAttempt::Stale { floor } if conflict_floor.is_none() => {
                conflict_floor = Some(floor);
            }
            EnrollmentAttempt::Stale { .. } => {
                return Err(
                    "enrollment failed: the server rejected the replacement attempt".into(),
                );
            }
        }
    };
    let config = CloudConfig {
        url: url.into(),
        device_id: enrollment.device.id.clone(),
        token: enrollment.token,
    };
    let cloud = db.enroll_cloud(data_dir, config).map_err(|error| {
        format!("device enrolled but local enrollment could not be saved: {error}")
    })?;
    Ok((cloud, enrollment.device))
}

/// Shared bounded push/pull operation used by viewer startup and background
/// refresh. Pending local changes remain queued after network errors.
pub fn sync_cloud(cloud: &BoundCloud<'_>) -> Result<(), String> {
    let _guard = client::try_lock_config(cloud.config_directory())?.ok_or(SYNC_BUSY)?;
    sync_locked_cloud_with(cloud, REQUEST_TIMEOUT, STARTUP_BUDGET)
}

/// Generously budgeted push/pull for explicit CLI `sync` runs, allowing full
/// initial uploads and cold serverless wakeups to complete in one command.
pub fn sync_cloud_cli(cloud: &BoundCloud<'_>) -> Result<(), String> {
    let _guard = client::try_lock_config(cloud.config_directory())?.ok_or(SYNC_BUSY)?;
    sync_locked_cloud_with(cloud, CLI_REQUEST_TIMEOUT, CLI_SYNC_BUDGET)
}

fn sync_locked_cloud_with(
    cloud: &BoundCloud<'_>,
    request_timeout: Duration,
    budget: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + budget;
    cloud.stage_sync().map_err(|e| e.to_string())?;
    while Instant::now() < deadline {
        let mut changes = cloud
            .pending_changes(MAX_BATCH_SIZE)
            .map_err(|e| e.to_string())?;
        if changes.is_empty() {
            break;
        }
        while serde_json::to_vec(&PushRequest {
            protocol_version: PROTOCOL_VERSION,
            changes: changes.clone(),
        })
        .map_err(|_| "could not encode pending upload")?
        .len()
            > 1024 * 1024
        {
            if changes.len() <= 1 {
                return Err("one usage snapshot exceeds the upload size limit".into());
            }
            changes.truncate(changes.len() / 2);
        }
        let client = HttpClient::new(
            cloud.config(),
            request_timeout.min(deadline.saturating_duration_since(Instant::now())),
        )?;
        let response = client.push(&PushRequest {
            protocol_version: PROTOCOL_VERSION,
            changes,
        })?;
        cloud
            .acknowledge(&response.acknowledged)
            .map_err(|e| e.to_string())?;
    }
    let mut pull_finished = false;
    while Instant::now() < deadline {
        let client = HttpClient::new(
            cloud.config(),
            request_timeout.min(deadline.saturating_duration_since(Instant::now())),
        )?;
        let response = client.pull(cloud.pull_cursor().map_err(|e| e.to_string())?)?;
        let more = response.has_more;
        cloud.apply_pull(&response).map_err(|e| e.to_string())?;
        if !more {
            pull_finished = true;
            break;
        }
    }
    if !pull_finished || !cloud.finish_sync().map_err(|e| e.to_string())? {
        return Err(SYNC_PENDING.into());
    }
    Ok(())
}

pub enum Enrollment {
    Synced(String),
    Pending(String),
}

/// Enroll and retain the issued device credential before the first bounded sync.
pub fn enroll(
    url: String,
    name: &str,
    owner_token: &str,
    only: Option<&[HarnessId]>,
    paths: Option<&BTreeMap<String, String>>,
) -> Result<Enrollment, (i32, String)> {
    validate_enrollment(&url, name)?;
    let prefs = if only.is_none() || paths.is_none() {
        crate::onboarding::Preferences::load().map_err(|e| (1, e))?
    } else {
        None
    };
    let only = only.or_else(|| prefs.as_ref().map(|p| p.sources.as_slice()));
    let paths = paths.or_else(|| prefs.as_ref().map(|p| &p.paths));
    let scanned = crate::load::load_with_paths(only, None, paths).map_err(|e| (1, e))?;
    let db =
        HistoryDb::open(&tokenwhor_store::history_db_path()).map_err(|e| (1, e.to_string()))?;
    let data_dir = tokenwhor_store::data_dir();
    let _guard = client::lock_config(&data_dir).map_err(|e| (1, e))?;
    let (cloud, device) = enroll_locked_with(
        &data_dir,
        &db,
        &url,
        name,
        owner_token,
        CLI_REQUEST_TIMEOUT,
        || false,
    )
    .map_err(|e| (1, e))?;
    db.merge_all(scanned, true).map_err(|e| {
        (
            1,
            format!("enrolled, but local history was not retained: {e}"),
        )
    })?;
    Ok(finish_initial_sync_with(
        &cloud,
        &device.name,
        CLI_REQUEST_TIMEOUT,
        CLI_SYNC_BUDGET,
    ))
}

pub(crate) fn validate_enrollment(url: &str, name: &str) -> Result<(), (i32, String)> {
    if name.trim().is_empty() {
        return Err((2, "--name must not be empty".into()));
    }
    let validation = CloudConfig {
        url: url.into(),
        device_id: "validation".into(),
        token: "validation".into(),
    };
    HttpClient::new(&validation, REQUEST_TIMEOUT)
        .map(|_| ())
        .map_err(|e| (2, e))
}

pub(crate) fn finish_initial_sync(cloud: &BoundCloud<'_>, name: &str) -> Enrollment {
    finish_initial_sync_with(cloud, name, REQUEST_TIMEOUT, STARTUP_BUDGET)
}

fn finish_initial_sync_with(
    cloud: &BoundCloud<'_>,
    name: &str,
    request_timeout: Duration,
    budget: Duration,
) -> Enrollment {
    match sync_locked_cloud_with(cloud, request_timeout, budget) {
        Ok(()) => Enrollment::Synced(format!("Enrolled {name} and completed initial sync.")),
        Err(e) => Enrollment::Pending(format!("enrolled; initial sync is pending: {e}")),
    }
}

pub fn disconnect() -> Result<(), String> {
    let db = HistoryDb::open(&tokenwhor_store::history_db_path()).map_err(|e| e.to_string())?;
    let data_dir = tokenwhor_store::data_dir();
    let _guard = client::lock_config(&data_dir)?;
    disconnect_locked(&data_dir, &db)
}

pub(crate) fn disconnect_locked(dir: &Path, db: &HistoryDb) -> Result<(), String> {
    db.disable_cloud(dir).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{TcpListener, TcpStream},
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
    };
    use tokenwhor_core::types::{CostSource, HarnessId, TokenBreakdown};
    use tokenwhor_sync::protocol::{
        ENROLLMENT_ATTEMPT_HEADER, ENROLLMENT_FLOOR_HEADER, Enrollment, PullResponse, RemoteChange,
        SyncChange, UsageSnapshot,
    };

    fn enrollment_fixture() -> (TcpListener, String, PathBuf) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "tokenwhor-mock-enrollment-{}-{}",
            std::process::id(),
            address.port()
        ));
        (listener, format!("http://{address}"), dir)
    }

    fn read_enrollment(listener: &TcpListener, dir: &Path, attempt: i64) -> TcpStream {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(REQUEST_TIMEOUT)).unwrap();
        let mut reader = BufReader::new(&mut stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("POST /v1/enroll "));
        let mut received = None;
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            if name.eq_ignore_ascii_case(ENROLLMENT_ATTEMPT_HEADER) {
                received = Some(value.trim().parse::<i64>().unwrap());
            }
        }
        assert_eq!(received, Some(attempt));
        assert!(client::try_lock_config(dir).unwrap().is_none());
        stream
    }

    fn write_enrollment_conflict(mut stream: TcpStream, floor: i64) {
        write!(
            stream,
            "HTTP/1.1 409 Conflict\r\n{ENROLLMENT_FLOOR_HEADER}: {floor}\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
    }

    #[test]
    fn restored_enrollment_counter_retries_above_floor_and_survives_disable() {
        let (listener, url, dir) = enrollment_fixture();
        let db_path = dir.join("history.sqlite");
        let db = HistoryDb::open(&db_path).unwrap();
        let id = db.device_id().unwrap();
        let server_dir = dir.clone();
        let server = thread::spawn(move || {
            write_enrollment_conflict(read_enrollment(&listener, &server_dir, 1), 40);
            let mut stream = read_enrollment(&listener, &server_dir, 41);
            let body = serde_json::to_string(&Enrollment {
                protocol_version: PROTOCOL_VERSION,
                device: DeviceInfo {
                    id,
                    name: "fixture".into(),
                    last_sync_at: None,
                    revoked: false,
                },
                token: "replacement-token".into(),
            })
            .unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        enroll_cloud(&db, &dir, &url, "fixture", "synthetic-owner", || false).unwrap();
        server.join().unwrap();
        let saved = client::load_config(&dir).unwrap().unwrap();
        assert_eq!(saved.token, "replacement-token");
        db.disable_cloud(&dir).unwrap();
        drop(db);
        let reopened = HistoryDb::open(&db_path).unwrap();
        assert_eq!(reopened.device_id().unwrap(), saved.device_id);
        assert_eq!(reopened.reserve_enrollment_attempt(0).unwrap(), 42);
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cancelled_enrollment_does_not_retry_a_conflict() {
        let (listener, url, dir) = enrollment_fixture();
        let db = HistoryDb::open(&dir.join("history.sqlite")).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let server_cancelled = cancelled.clone();
        let server_dir = dir.clone();
        let server = thread::spawn(move || {
            let stream = read_enrollment(&listener, &server_dir, 1);
            server_cancelled.store(true, Ordering::Release);
            write_enrollment_conflict(stream, 40);
            listener
        });
        let result = enroll_cloud(&db, &dir, &url, "fixture", "synthetic-owner", || {
            cancelled.load(Ordering::Acquire)
        });
        assert_eq!(result.err().as_deref(), Some("enrollment cancelled"));
        let listener = server.join().unwrap();
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert!(client::load_config(&dir).unwrap().is_none());
        assert!(client::try_lock_config(&dir).unwrap().is_some());
        assert_eq!(db.reserve_enrollment_attempt(0).unwrap(), 2);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn run_mock_sync(db: &HistoryDb, config: CloudConfig) -> Result<(), String> {
        let root = std::env::temp_dir().join(format!(
            "tokenwhor-mock-sync-{}-{}",
            std::process::id(),
            config.url.rsplit(':').next().unwrap()
        ));
        let cloud = db.enroll_cloud(&root, config).unwrap();
        let result = sync_cloud(&cloud);
        std::fs::remove_dir_all(root).unwrap();
        result
    }

    #[test]
    fn busy_enrollment_defers_refresh_before_reading_or_sending_changes() {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let dir =
            std::env::temp_dir().join(format!("tokenwhor-sync-busy-{}-{port}", std::process::id()));
        let db = HistoryDb::open_in_memory().unwrap();
        let cloud = db
            .enroll_cloud(
                &dir,
                CloudConfig {
                    url: format!("http://127.0.0.1:{port}"),
                    device_id: "local".into(),
                    token: "fixture".into(),
                },
            )
            .unwrap();
        let guard = client::lock_config(&dir).unwrap();
        assert_eq!(sync_cloud(&cloud).unwrap_err(), SYNC_BUSY);
        socket.set_nonblocking(true).unwrap();
        assert_eq!(
            socket.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(guard);
        assert!(client::try_lock_config(&dir).unwrap().is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn mock_response(body: Vec<u8>, status: &str) -> (String, thread::JoinHandle<()>) {
        mock_responses(vec![body], status)
    }

    fn mock_responses(bodies: Vec<Vec<u8>>, status: &str) -> (String, thread::JoinHandle<()>) {
        let status = status.to_string();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            for body in bodies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buf = [0u8; 512];
                loop {
                    let n = stream.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    request.extend_from_slice(&buf[..n]);
                    if request.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        (format!("http://{address}"), handle)
    }

    #[test]
    fn a_published_token_rotation_has_already_cleared_the_previous_cache() {
        let dir = tempfile::tempdir().unwrap();
        let db = HistoryDb::open(&dir.path().join("history.sqlite")).unwrap();
        let device = DeviceInfo {
            id: "same-device-id".into(),
            name: "Local fixture".into(),
            last_sync_at: None,
            revoked: false,
        };
        let response = tokenwhor_sync::protocol::Enrollment {
            protocol_version: PROTOCOL_VERSION,
            device: device.clone(),
            token: "new-test-token".into(),
        };
        let (url, server) = mock_response(serde_json::to_vec(&response).unwrap(), "200 OK");
        let original = CloudConfig {
            url: url.clone(),
            device_id: device.id.clone(),
            token: "old-test-token".into(),
        };
        let _guard = client::lock_config(dir.path()).unwrap();
        client::save_config(dir.path(), &original).unwrap();
        db.bind_cloud(&url, &original.device_id).unwrap();
        db.apply_pull(&PullResponse {
            protocol_version: PROTOCOL_VERSION,
            cursor: 5,
            has_more: false,
            devices: vec![DeviceInfo {
                id: "old-remote".into(),
                ..device
            }],
            changes: vec![],
        })
        .unwrap();
        assert!(db.finish_cloud_sync().unwrap());

        let (saved, _) = enroll_locked(
            dir.path(),
            &db,
            &url,
            "Local fixture",
            "owner-test-token",
            || false,
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(
            client::load_config(dir.path()).unwrap(),
            Some(saved.config().clone())
        );
        assert_ne!(saved.config().token, original.token);
        assert_eq!(saved.config().device_id, original.device_id);
        assert_eq!(saved.config().url, original.url);
        assert_eq!(db.pull_cursor().unwrap(), 0);
        assert_eq!(db.last_cloud_sync().unwrap(), None);
        assert!(db.cached_devices().unwrap().is_empty());
    }

    #[test]
    fn coordinator_pulls_into_cache_using_local_mock_http() {
        let snap = UsageSnapshot {
            key: "opaque-key".into(),
            harness: HarnessId::new("codex"),
            model: "m".into(),
            model_basis: None,
            started_at: 1,
            last_active_at: 2,
            tokens: TokenBreakdown::default(),
            cost_usd: None,
            cost_source: CostSource::Unknown,
            models: vec![],
            daily: None,
            day_basis: None,
        };
        let pull = PullResponse {
            protocol_version: PROTOCOL_VERSION,
            cursor: 1,
            has_more: false,
            devices: vec![DeviceInfo {
                id: "remote-1".into(),
                name: "Other".into(),
                last_sync_at: Some(10),
                revoked: false,
            }],
            changes: vec![RemoteChange {
                cursor: 1,
                device_id: "remote-1".into(),
                change: SyncChange {
                    key: snap.key.clone(),
                    revision: 1,
                    snapshot: Some(snap),
                },
            }],
        };
        let (url, server) = mock_response(serde_json::to_vec(&pull).unwrap(), "200 OK");
        let db = HistoryDb::open_in_memory().unwrap();
        let config = CloudConfig {
            url,
            device_id: "local-cloud-id".into(),
            token: "test-only-token".into(),
        };
        run_mock_sync(&db, config).unwrap();
        server.join().unwrap();
        assert_eq!(db.pull_cursor().unwrap(), 1);
        assert_eq!(db.remote_sessions().unwrap().len(), 1);
        assert_eq!(db.cached_devices().unwrap()[0].id, "remote-1");
        assert!(db.last_cloud_sync().unwrap().is_some());
    }

    #[test]
    fn first_sync_drains_more_than_four_pages_within_its_budget() {
        let pages = (1..=6)
            .map(|cursor| {
                serde_json::to_vec(&PullResponse {
                    protocol_version: PROTOCOL_VERSION,
                    cursor,
                    has_more: cursor < 6,
                    devices: vec![],
                    changes: vec![RemoteChange {
                        cursor,
                        device_id: "other".into(),
                        change: SyncChange {
                            key: format!("key-{cursor}"),
                            revision: 1,
                            snapshot: None,
                        },
                    }],
                })
                .unwrap()
            })
            .collect();
        let (url, server) = mock_responses(pages, "200 OK");
        let db = HistoryDb::open_in_memory().unwrap();
        let config = CloudConfig {
            url,
            device_id: "local".into(),
            token: "synthetic-token".into(),
        };
        run_mock_sync(&db, config).unwrap();
        assert_eq!(db.pull_cursor().unwrap(), 6);
        server.join().unwrap();
    }

    #[test]
    fn failed_mock_http_leaves_pull_cursor_unchanged() {
        let (url, server) = mock_response(Vec::new(), "503 Service Unavailable");
        let db = HistoryDb::open_in_memory().unwrap();
        let config = CloudConfig {
            url,
            device_id: "local-cloud-id".into(),
            token: "test-only-token".into(),
        };
        assert!(run_mock_sync(&db, config).is_err());
        server.join().unwrap();
        assert_eq!(db.pull_cursor().unwrap(), 0);
        assert!(db.remote_sessions().unwrap().is_empty());
        assert_eq!(db.last_cloud_sync().unwrap(), None);
    }

    #[test]
    fn a_stale_config_cannot_rebind_the_cache_or_contact_the_previous_server() {
        let dir = tempfile::tempdir().unwrap();
        let db = HistoryDb::open(&dir.path().join("history.sqlite")).unwrap();
        let previous_server = TcpListener::bind("127.0.0.1:0").unwrap();
        previous_server.set_nonblocking(true).unwrap();
        let previous = CloudConfig {
            url: format!("http://{}", previous_server.local_addr().unwrap()),
            device_id: "local".into(),
            token: "previous-test-token".into(),
        };
        let current = CloudConfig {
            url: "https://current.example".into(),
            device_id: "local".into(),
            token: "current-test-token".into(),
        };
        let stale = db.enroll_cloud(dir.path(), previous).unwrap();
        let _current = db.enroll_cloud(dir.path(), current).unwrap();
        db.apply_pull(&PullResponse {
            protocol_version: PROTOCOL_VERSION,
            cursor: 5,
            has_more: false,
            devices: vec![],
            changes: vec![],
        })
        .unwrap();

        assert_eq!(
            sync_cloud(&stale).unwrap_err(),
            "cloud enrollment changed during sync"
        );
        assert_eq!(db.pull_cursor().unwrap(), 5);
        assert_eq!(
            previous_server.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn malformed_ack_cannot_clear_queued_local_changes() {
        let db = HistoryDb::open_in_memory().unwrap();
        db.merge(
            tokenwhor_core::testing::r(vec![tokenwhor_core::testing::s(100)], "codex"),
            true,
        )
        .unwrap();
        let pending = db.pending_changes(200).unwrap();
        let (url, server) = mock_response(
            serde_json::to_vec(&serde_json::json!({"protocolVersion":999,"acknowledged":[]}))
                .unwrap(),
            "200 OK",
        );
        let config = CloudConfig {
            url,
            device_id: "self".into(),
            token: "synthetic-token".into(),
        };
        assert!(run_mock_sync(&db, config).is_err());
        server.join().unwrap();
        assert_eq!(db.pending_changes(200).unwrap(), pending);
    }
}
