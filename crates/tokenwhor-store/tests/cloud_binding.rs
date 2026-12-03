mod common;

use common::TempDir;
use tokenwhor_core::testing::{r, s};
use tokenwhor_store::{HistoryDb, StoreError};
use tokenwhor_sync::{
    client::{CloudConfig, save_config},
    protocol::{ChangeAck, DeviceInfo, PROTOCOL_VERSION, PullResponse, RemoteChange, SyncChange},
    snapshot::from_session,
};

fn config(host: &str) -> CloudConfig {
    CloudConfig {
        url: format!("https://{host}.example"),
        device_id: "self".into(),
        token: "synthetic-test-token".into(),
    }
}

fn pull(cursor: i64, device: &str) -> PullResponse {
    let snapshot = from_session(&s(100));
    PullResponse {
        protocol_version: PROTOCOL_VERSION,
        cursor,
        has_more: false,
        devices: vec![DeviceInfo {
            id: device.into(),
            name: device.into(),
            last_sync_at: None,
            revoked: false,
        }],
        changes: vec![RemoteChange {
            cursor,
            device_id: device.into(),
            change: SyncChange {
                key: snapshot.key.clone(),
                revision: 1,
                snapshot: Some(snapshot),
            },
        }],
    }
}

#[test]
fn late_push_and_pull_cannot_mutate_a_different_or_replaced_enrollment() {
    let directory = TempDir::new("cloud-binding");
    let path = directory.path().join("history.sqlite");
    let writer = HistoryDb::open(&path).unwrap();
    writer.merge(r(vec![s(10)], "codex"), true).unwrap();
    let refresh = HistoryDb::open(&path).unwrap();
    for host in ["server-b", "server-a"] {
        writer
            .enroll_cloud(directory.path(), config("server-a"))
            .unwrap();
        let old = refresh.configured_cloud(directory.path()).unwrap().unwrap();
        let pending = old.pending_changes(10).unwrap();
        let ack = ChangeAck {
            key: pending[0].key.clone(),
            revision: pending[0].revision,
        };
        let current = writer.enroll_cloud(directory.path(), config(host)).unwrap();
        current.apply_pull(&pull(1, "current")).unwrap();
        assert!(matches!(
            old.acknowledge(std::slice::from_ref(&ack)),
            Err(StoreError::CloudBindingChanged)
        ));
        assert!(matches!(
            old.apply_pull(&pull(2, "stale")),
            Err(StoreError::CloudBindingChanged)
        ));
        assert!(matches!(
            old.finish_sync(),
            Err(StoreError::CloudBindingChanged)
        ));
        assert!(matches!(old.cache(), Err(StoreError::CloudBindingChanged)));
        assert_eq!(current.pull_cursor().unwrap(), 1);
        let cache = current.cache().unwrap();
        assert_eq!(cache.devices[0].id, "current");
        assert_eq!(cache.remote_sessions.len(), 1);
        assert_eq!(cache.remote_sessions[0].0, "current");
        assert_eq!(current.pending_changes(10).unwrap(), pending);
        current.acknowledge(&[ack]).unwrap();
        assert!(current.finish_sync().unwrap());
    }
}

#[test]
fn reset_and_config_file_replacement_invalidate_existing_handles() {
    let directory = TempDir::new("cloud-reset");
    let path = directory.path().join("history.sqlite");
    let writer = HistoryDb::open(&path).unwrap();
    let refresh = HistoryDb::open(&path).unwrap();
    let config = config("server-a");
    let old = writer
        .enroll_cloud(directory.path(), config.clone())
        .unwrap();
    refresh.reset_cloud_cache().unwrap();
    let current = refresh.configured_cloud(directory.path()).unwrap().unwrap();
    assert!(matches!(
        old.apply_pull(&pull(1, "stale")),
        Err(StoreError::CloudBindingChanged)
    ));
    current.apply_pull(&pull(1, "current")).unwrap();

    // Model a config file rename that persisted when SQLite did not commit.
    let rotated = CloudConfig {
        token: "rotated-synthetic-token".into(),
        ..config
    };
    save_config(directory.path(), &rotated).unwrap();
    assert!(matches!(
        current.apply_pull(&pull(2, "stale")),
        Err(StoreError::CloudBindingChanged)
    ));
    let reopened = writer.configured_cloud(directory.path()).unwrap().unwrap();
    assert_eq!(reopened.pull_cursor().unwrap(), 0);
    assert!(reopened.cache().unwrap().devices.is_empty());
    refresh.disable_cloud(directory.path()).unwrap();
    assert!(writer.configured_cloud(directory.path()).unwrap().is_none());
    assert!(matches!(
        reopened.apply_pull(&pull(1, "stale")),
        Err(StoreError::CloudBindingChanged)
    ));
}
