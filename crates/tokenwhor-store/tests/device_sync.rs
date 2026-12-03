mod common;

use common::TempDir;
use rusqlite::Connection;
use tokenwhor_core::testing::{r, s};
use tokenwhor_core::types::TokenBreakdown;
use tokenwhor_store::HistoryDb;
use tokenwhor_sync::protocol::{
    ChangeAck, DeviceInfo, PROTOCOL_VERSION, PullResponse, RemoteChange, SyncChange,
};

fn response(cursor: i64, changes: Vec<RemoteChange>) -> PullResponse {
    PullResponse {
        protocol_version: PROTOCOL_VERSION,
        cursor,
        has_more: false,
        devices: vec![DeviceInfo {
            id: "device-b".into(),
            name: "B".into(),
            last_sync_at: Some(10),
            revoked: false,
        }],
        changes,
    }
}

fn remote(
    device: &str,
    cursor: i64,
    snapshot: Option<tokenwhor_sync::protocol::UsageSnapshot>,
    key: &str,
    revision: i64,
) -> RemoteChange {
    RemoteChange {
        cursor,
        device_id: device.into(),
        change: SyncChange {
            key: key.into(),
            revision,
            snapshot,
        },
    }
}

#[test]
fn v1_upgrade_identity_stability_and_reopen() {
    let dir = TempDir::new("v1-upgrade");
    let path = dir.path().join("history-v2.sqlite");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(include_str!("../migrations/001_init.sql"))
            .unwrap();
        let session = s(10_000_000);
        let data = serde_json::to_string(&session).unwrap();
        let key = tokenwhor_core::history_merge::session_key(&session);
        conn.execute(
            "insert into sessions (harness, session_key, data, observed_at) values (?1, ?2, ?3, 1)",
            rusqlite::params!["codex", key, data],
        )
        .unwrap();
    }
    let db = HistoryDb::open(&path).unwrap();
    let id = db.device_id().unwrap();
    assert!(!id.is_empty());
    assert_eq!(db.pending_changes(10).unwrap().len(), 0);
    db.stage_sync().unwrap(); // Existing v1 rows are backfilled without a scan.
    let queued = db.pending_changes(10).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(
        queued[0].snapshot.as_ref().unwrap().tokens.input,
        10_000_000
    );
    assert!(
        !serde_json::to_string(&queued)
            .unwrap()
            .contains("/private/project")
    );
    drop(db);
    let reopened = HistoryDb::open(&path).unwrap();
    assert_eq!(reopened.device_id().unwrap(), id);
    assert_eq!(reopened.pending_changes(10).unwrap(), queued);
}

#[test]
fn read_only_merge_does_not_stage_but_write_and_retry_are_revisioned() {
    let dir = TempDir::new("merge-sync");
    let db = HistoryDb::open(&dir.path().join("history.sqlite")).unwrap();
    db.merge(r(vec![s(100)], "codex"), false).unwrap();
    assert!(db.pending_changes(10).unwrap().is_empty());

    db.merge(r(vec![s(100)], "codex"), true).unwrap();
    let first = db.pending_changes(10).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].revision, 1);
    db.stage_sync().unwrap();
    assert_eq!(db.pending_changes(10).unwrap(), first);

    db.merge(r(vec![s(200)], "codex"), true).unwrap();
    let newer = db.pending_changes(10).unwrap();
    assert_eq!(newer[0].revision, 2);
    db.acknowledge(&[ChangeAck {
        key: first[0].key.clone(),
        revision: first[0].revision,
    }])
    .unwrap();
    assert_eq!(db.pending_changes(10).unwrap(), newer);
}

#[test]
fn cloud_reset_backfills_previously_acknowledged_history_without_resetting_revisions() {
    let db = HistoryDb::open_in_memory().unwrap();
    db.merge(r(vec![s(100)], "codex"), true).unwrap();
    let first = db.pending_changes(10).unwrap();
    db.acknowledge(&[ChangeAck {
        key: first[0].key.clone(),
        revision: first[0].revision,
    }])
    .unwrap();
    assert!(db.pending_changes(10).unwrap().is_empty());
    let identity = db.device_id().unwrap();
    db.reset_cloud_cache().unwrap();
    assert_eq!(db.pending_changes(10).unwrap(), first);
    assert_eq!(db.device_id().unwrap(), identity);
}

#[test]
fn server_binding_change_clears_other_server_cache_and_backfills() {
    let db = HistoryDb::open_in_memory().unwrap();
    db.merge(r(vec![s(100)], "codex"), true).unwrap();
    db.bind_cloud("https://one.example", "self").unwrap();
    let queued = db.pending_changes(10).unwrap();
    db.acknowledge(&[ChangeAck {
        key: queued[0].key.clone(),
        revision: queued[0].revision,
    }])
    .unwrap();
    db.apply_pull(&response(4, vec![])).unwrap();
    assert!(db.finish_cloud_sync().unwrap());
    assert!(db.last_cloud_sync().unwrap().is_some());
    db.bind_cloud("https://one.example/", "self").unwrap();
    assert_eq!(db.pull_cursor().unwrap(), 4);
    assert!(db.pending_changes(10).unwrap().is_empty());
    db.bind_cloud("https://two.example", "self").unwrap();
    assert_eq!(db.pull_cursor().unwrap(), 0);
    assert!(db.last_cloud_sync().unwrap().is_none());
    assert_eq!(db.pending_changes(10).unwrap(), queued);
}

#[test]
fn failed_rebind_preserves_roster_cursor_and_outbox() {
    let dir = TempDir::new("failed-rebind");
    let path = dir.path().join("history.sqlite");
    let db = HistoryDb::open(&path).unwrap();
    db.bind_cloud("https://one.example", "self").unwrap();
    db.apply_pull(&response(4, vec![])).unwrap();
    let roster = db.cached_devices().unwrap();
    db.merge(r(vec![s(100)], "codex"), true).unwrap();
    let queued = db.pending_changes(10).unwrap();
    db.acknowledge(&[ChangeAck {
        key: queued[0].key.clone(),
        revision: queued[0].revision,
    }])
    .unwrap();
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "create trigger fail_binding before insert on sync_meta
             when new.key = 'cloud_binding' begin select raise(abort, 'test failure'); end;",
        )
        .unwrap();

    assert!(db.bind_cloud("https://two.example", "self").is_err());
    db.bind_cloud("https://one.example", "self").unwrap();
    assert_eq!(db.pull_cursor().unwrap(), 4);
    assert_eq!(db.cached_devices().unwrap(), roster);
    assert!(db.pending_changes(10).unwrap().is_empty());
}

#[test]
fn malformed_usage_and_unordered_changes_leave_cache_cursor_untouched() {
    let db = HistoryDb::open_in_memory().unwrap();
    let mut snapshot = tokenwhor_sync::snapshot::from_session(&s(10));
    let key = snapshot.key.clone();
    snapshot.tokens.input = -1;
    assert!(
        db.apply_pull(&response(
            1,
            vec![remote("device-b", 1, Some(snapshot), &key, 1)]
        ))
        .is_err()
    );
    assert!(
        db.apply_pull(&response(
            2,
            vec![
                remote("device-b", 2, None, "first", 1),
                remote("device-b", 1, None, "second", 1),
            ]
        ))
        .is_err()
    );
    assert_eq!(db.pull_cursor().unwrap(), 0);
    assert!(db.cached_devices().unwrap().is_empty());
    assert!(db.remote_sessions().unwrap().is_empty());
}

#[test]
fn outbox_count_is_exact_and_a_pull_with_pending_uploads_leaves_last_sync_unchanged() {
    let db = HistoryDb::open_in_memory().unwrap();
    assert!(db.finish_cloud_sync().unwrap());
    let previous_sync = db.last_cloud_sync().unwrap();
    assert!(previous_sync.is_some());
    let sessions = (0..251)
        .map(|i| {
            let mut session = s(100);
            session.id = format!("session-{i}");
            session
        })
        .collect();
    db.merge(r(sessions, "codex"), true).unwrap();
    assert_eq!(db.pending_changes(200).unwrap().len(), 200);
    assert_eq!(db.pending_change_count().unwrap(), 251);
    db.apply_pull(&response(4, vec![])).unwrap();
    assert!(!db.finish_cloud_sync().unwrap());
    assert_eq!(db.last_cloud_sync().unwrap(), previous_sync);
}

#[test]
fn deletion_creates_tombstone_and_remote_cache_does_not_reenter_outbox() {
    let dir = TempDir::new("tombstone");
    let path = dir.path().join("history.sqlite");
    let db = HistoryDb::open(&path).unwrap();
    db.merge(r(vec![s(100)], "codex"), true).unwrap();
    let queued = db.pending_changes(10).unwrap();
    let key = queued[0].key.clone();
    // Simulate a local retention deletion using a separate connection to this
    // isolated fixture database.
    Connection::open(&path)
        .unwrap()
        .execute("delete from sessions", [])
        .unwrap();
    db.stage_sync().unwrap();
    let tombstones = db.pending_changes(10).unwrap();
    assert_eq!(tombstones.len(), 1);
    assert_eq!(tombstones[0].key, key);
    assert!(tombstones[0].snapshot.is_none());

    let mut session = s(500);
    session.id = "remote-session".into();
    let snapshot = tokenwhor_sync::snapshot::from_session(&session);
    db.apply_pull(&response(
        1,
        vec![remote("device-b", 1, Some(snapshot), "opaque-key", 1)],
    ))
    .unwrap_err();
    assert_eq!(db.pull_cursor().unwrap(), 0);
}

#[test]
fn device_scoped_history_is_additive_and_pull_rolls_back_malformed_pages() {
    let dir = TempDir::new("additive-pull");
    let db = HistoryDb::open(&dir.path().join("history.sqlite")).unwrap();
    let mut local = s(10_000_000);
    local.id = "shared-session-id".into();
    db.merge(r(vec![local.clone()], "codex"), true).unwrap();

    let mut remote_session = s(5_000_000);
    remote_session.id = local.id.clone();
    let snapshot = tokenwhor_sync::snapshot::from_session(&remote_session);
    let key = snapshot.key.clone();
    db.apply_pull(&response(
        1,
        vec![remote("device-b", 1, Some(snapshot.clone()), &key, 1)],
    ))
    .unwrap();
    let cached = db.remote_sessions().unwrap();
    assert_eq!(cached.len(), 1);
    let local_id = local.id;
    let remote_as_session = tokenwhor_sync::snapshot::to_session(&cached[0].0, &cached[0].1);
    assert_ne!(remote_as_session.id, local_id);
    assert_eq!(local.tokens.input + cached[0].1.tokens.input, 15_000_000);
    // Remote data is not enqueued as a local-origin change.
    assert_eq!(db.pending_changes(10).unwrap().len(), 1);

    let mut changed = snapshot;
    changed.tokens = TokenBreakdown {
        input: 1,
        ..TokenBreakdown::default()
    };
    let malformed = response(
        2,
        vec![
            remote("device-b", 2, Some(changed), &key, 2),
            remote("device-b", 2, None, &key, 2), // equal revision, different payload
        ],
    );
    assert!(db.apply_pull(&malformed).is_err());
    assert_eq!(db.pull_cursor().unwrap(), 1);
    assert_eq!(db.remote_sessions().unwrap()[0].1.tokens.input, 5_000_000);
    assert_eq!(db.cached_devices().unwrap()[0].id, "device-b");

    let identity = db.device_id().unwrap();
    db.reset_cloud_cache().unwrap();
    assert_eq!(db.pull_cursor().unwrap(), 0);
    assert!(db.remote_sessions().unwrap().is_empty());
    assert!(db.cached_devices().unwrap().is_empty());
    assert_eq!(db.device_id().unwrap(), identity);
    assert_eq!(db.pending_changes(10).unwrap().len(), 1);
    assert_eq!(db.read_state("codex").unwrap().sessions.len(), 1);
}

#[test]
fn v1_pull_cursor_tracks_change_pages_and_preserves_newer_rosters_on_retry() {
    let db = HistoryDb::open_in_memory().unwrap();
    let make_change = || remote("device-b", 1, None, " ", 1);
    assert!(db.apply_pull(&response(4, vec![make_change()])).is_err());
    let mut empty_more = response(4, vec![]);
    empty_more.has_more = true;
    assert!(db.apply_pull(&empty_more).is_err());
    assert_eq!(db.pull_cursor().unwrap(), 0);

    // Older v1 servers permitted a single space as an opaque key.
    let first = response(1, vec![make_change()]);
    db.apply_pull(&first).unwrap();
    let mut newer = response(1, vec![]);
    newer.devices[0].name = "Renamed".into();
    db.apply_pull(&newer).unwrap();
    db.apply_pull(&first).unwrap();
    assert_eq!(db.cached_devices().unwrap()[0].name, "Renamed");
    db.apply_pull(&response(4, vec![])).unwrap();
    assert_eq!(db.pull_cursor().unwrap(), 4);
}
