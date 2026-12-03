//! Bounded cloud refresh for interactive viewers and explicit sync commands.
use std::time::{Duration, Instant};
use tokenwhor_store::BoundCloud;
use tokenwhor_sync::{
    client::{self, HttpClient},
    protocol::{PROTOCOL_VERSION, PushRequest},
};

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
pub const SYNC_BUSY: &str = "Another sync or enrollment is in progress.";
const STARTUP_BUDGET: Duration = Duration::from_secs(8);
const MAX_PUSH_BATCHES: usize = 4;
const MAX_PULL_PAGES: usize = 4;

/// Shared bounded push/pull operation used by enrollment, explicit sync and
/// viewer startup. Pending local changes remain queued after network errors.
pub fn sync_cloud(cloud: &BoundCloud<'_>) -> Result<(), String> {
    // A v1 page has no separate roster revision. Serialize the network refresh
    // for this installation so a late reply cannot overwrite newer device data.
    let _guard = client::try_lock_config(cloud.config_directory())?.ok_or(SYNC_BUSY)?;
    let deadline = Instant::now() + STARTUP_BUDGET;
    cloud.stage_sync().map_err(|e| e.to_string())?;
    for _ in 0..MAX_PUSH_BATCHES {
        if Instant::now() >= deadline {
            break;
        }
        let mut changes = cloud.pending_changes(200).map_err(|e| e.to_string())?;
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
            REQUEST_TIMEOUT.min(deadline.saturating_duration_since(Instant::now())),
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
    for _ in 0..MAX_PULL_PAGES {
        if Instant::now() >= deadline {
            break;
        }
        let client = HttpClient::new(
            cloud.config(),
            REQUEST_TIMEOUT.min(deadline.saturating_duration_since(Instant::now())),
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
        return Err("sync partially completed; remaining changes will continue on next use".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };
    use tokenwhor_core::types::{CostSource, HarnessId, TokenBreakdown};
    use tokenwhor_store::HistoryDb;
    use tokenwhor_sync::client::CloudConfig;
    use tokenwhor_sync::protocol::{
        DeviceInfo, PullResponse, RemoteChange, SyncChange, UsageSnapshot,
    };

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
        let status = status.to_string();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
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
        });
        (format!("http://{address}"), handle)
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
