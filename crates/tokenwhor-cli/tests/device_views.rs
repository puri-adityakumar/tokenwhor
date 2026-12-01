//! Device-separated totals through the real binary, using synthetic cached data.
use std::{net::TcpListener, process::Command};
use tokenwhor_core::testing::{r, s};
use tokenwhor_store::HistoryDb;
use tokenwhor_sync::{
    client::{CloudConfig, save_config},
    protocol::*,
};

#[test]
fn offline_binary_filters_devices_and_sources_without_duplicate_self_cache() {
    let root = std::env::temp_dir().join(format!(
        "tokenwhor-device-views-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(root.join("home")).unwrap();
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let db = HistoryDb::open(&data.join("history-v2.sqlite")).unwrap();
    let mut local = s(10_000_000);
    local.id = "same-session".into();
    db.merge(r(vec![local.clone()], "codex"), true).unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let config = CloudConfig {
        url: format!("http://{}", server.local_addr().unwrap()),
        device_id: db.device_id().unwrap(),
        token: "synthetic-token-not-for-production-0000".into(),
    };
    save_config(&data, &config).unwrap();
    db.bind_cloud(&config.url, &config.device_id).unwrap();
    let mut other = local.clone();
    other.tokens.input = 5_000_000;
    let first = tokenwhor_sync::snapshot::from_session(&local);
    let second = tokenwhor_sync::snapshot::from_session(&other);
    let mut unrelated = s(1_000_000);
    unrelated.harness = "zcode".into();
    let third = tokenwhor_sync::snapshot::from_session(&unrelated);
    let devices = vec![
        DeviceInfo {
            id: config.device_id.clone(),
            name: "Desktop 1".into(),
            last_sync_at: Some(1),
            revoked: false,
        },
        DeviceInfo {
            id: "desktop-2".into(),
            name: "Desktop 2".into(),
            last_sync_at: Some(1),
            revoked: false,
        },
    ];
    let changes = vec![
        (config.device_id.clone(), first),
        ("desktop-2".into(), second),
        ("desktop-2".into(), third),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (device_id, snapshot))| RemoteChange {
        cursor: i as i64 + 1,
        device_id,
        change: SyncChange {
            key: snapshot.key.clone(),
            revision: 1,
            snapshot: Some(snapshot),
        },
    })
    .collect();
    db.apply_pull(&PullResponse {
        protocol_version: PROTOCOL_VERSION,
        cursor: 3,
        has_more: false,
        devices,
        changes,
    })
    .unwrap();
    let initial = db.pending_changes(1).unwrap();
    db.acknowledge(&[ChangeAck {
        key: initial[0].key.clone(),
        revision: initial[0].revision,
    }])
    .unwrap();
    assert!(db.finish_cloud_sync().unwrap());
    let last_sync = db.last_cloud_sync().unwrap().unwrap();
    let queued_sessions = (0..251)
        .map(|index| {
            let mut session = s(1);
            session.id = format!("queued-{index}");
            session
        })
        .collect();
    db.merge(r(queued_sessions, "claude"), true).unwrap();
    let query = |selector: &str, sources: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_tokenwhor-rs"))
            .args([
                "--json",
                "--offline",
                "--sources",
                sources,
                "--device",
                selector,
            ])
            .env_clear()
            .env("HOME", root.join("home"))
            .env("TOKENWHOR_DATA_DIR", &data)
            .env("TZ", "UTC")
            .env("TMPDIR", &root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    assert_eq!(
        query("all", "codex")["totals"]["tokens"]["total"],
        15_000_000
    );
    assert_eq!(
        query("this", "codex")["totals"]["tokens"]["total"],
        10_000_000
    );
    assert_eq!(
        query(&config.device_id, "codex")["totals"]["tokens"]["total"],
        10_000_000
    );
    let remote = query("desktop-2", "codex");
    assert_eq!(remote["totals"]["tokens"]["total"], 5_000_000);
    assert_eq!(remote["hosted"]["selectedDevice"], "desktop-2");
    assert_eq!(remote["hosted"]["state"], "offline");
    assert_eq!(remote["hosted"]["syncedAt"], last_sync);
    assert_eq!(remote["hosted"]["pendingChanges"], 251);
    assert_eq!(query("all", "")["totals"]["tokens"]["total"], 0);
    assert_eq!(
        db.pending_change_count().unwrap(),
        251,
        "remote snapshots never upload"
    );
    let status = Command::new(env!("CARGO_BIN_EXE_tokenwhor-rs"))
        .args(["cloud", "status"])
        .env_clear()
        .env("HOME", root.join("home"))
        .env("TOKENWHOR_DATA_DIR", &data)
        .output()
        .unwrap();
    assert!(status.status.success(), "{:?}", status.stderr);
    let status = String::from_utf8(status.stdout).unwrap();
    assert!(status.contains("Pending changes: 251"), "{status}");
    assert!(
        status.contains(&format!("Last sync (epoch ms): {last_sync}")),
        "{status}"
    );
    assert_eq!(
        server.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}
