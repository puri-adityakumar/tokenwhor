//! SQLite persistence for local sync state and downloaded snapshots.
//!
//! The outbox is never hydrated from remote rows. Its source is the retained
//! local `sessions` table, so a pull cannot become an upload on the next stage.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};
use tokenwhor_core::types::{HarnessId, SessionUsage};
use tokenwhor_sync::protocol::{
    ChangeAck, DeviceInfo, MAX_BATCH_SIZE, PROTOCOL_VERSION, PullResponse, RemoteChange,
    SyncChange, UsageSnapshot,
};

use crate::{Result, StoreError};

pub(super) fn stage_sync(conn: &Connection) -> Result<()> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    match stage_sync_in_transaction(conn) {
        Ok(()) => {
            conn.execute_batch("COMMIT")?;
            Ok(())
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

pub(super) fn stage_sync_in_transaction(conn: &Connection) -> Result<()> {
    let mut desired: BTreeMap<String, UsageSnapshot> = BTreeMap::new();
    {
        let mut stmt =
            conn.prepare("select harness, data from sessions order by harness, session_key")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (harness, data) = row?;
            let mut session: SessionUsage = serde_json::from_str(&data)?;
            // The normalized row key is authoritative (legacy/imported rows
            // may carry an inconsistent embedded harness field).
            session.harness = HarnessId::new(&harness);
            let snapshot = tokenwhor_sync::snapshot::from_session(&session);
            let key = snapshot.key.clone();
            if let Some(previous) = desired.insert(key.clone(), snapshot.clone())
                && previous != snapshot
            {
                return Err(StoreError::InvalidSyncResponse(format!(
                    "multiple retained sessions map to snapshot key {key}"
                )));
            }
        }
    }

    let existing: BTreeMap<String, (i64, Option<String>)> = {
        let mut stmt = conn.prepare("select key, revision, snapshot from sync_local_state")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        let mut map = BTreeMap::new();
        for row in rows {
            let (key, revision, snapshot) = row?;
            map.insert(key, (revision, snapshot));
        }
        map
    };

    // Current snapshots produce replacements; previously known keys absent
    // from retained state produce versioned tombstones (including rekeys).
    let mut changes: BTreeMap<String, Option<String>> = BTreeMap::new();
    for (key, snapshot) in &desired {
        changes.insert(key.clone(), Some(serde_json::to_string(snapshot)?));
    }
    for key in existing.keys() {
        if !desired.contains_key(key) {
            changes.insert(key.clone(), None);
        }
    }

    let mut save_state = conn.prepare(
        "insert into sync_local_state (key, revision, snapshot) values (?1, ?2, ?3)
         on conflict (key) do update set revision = excluded.revision, snapshot = excluded.snapshot",
    )?;
    let mut save_outbox = conn.prepare(
        "insert into sync_outbox (key, revision, snapshot) values (?1, ?2, ?3)
         on conflict (key) do update set revision = excluded.revision, snapshot = excluded.snapshot",
    )?;
    for (key, snapshot_json) in changes {
        let unchanged = existing
            .get(&key)
            .is_some_and(|(_, prior)| prior.as_ref() == snapshot_json.as_ref());
        if unchanged {
            continue;
        }
        let revision = existing
            .get(&key)
            .map_or(1, |(revision, _)| revision.saturating_add(1));
        save_state.execute(params![key, revision, snapshot_json])?;
        save_outbox.execute(params![key, revision, snapshot_json])?;
    }
    Ok(())
}

pub(super) fn pending_changes(conn: &Connection, limit: usize) -> Result<Vec<SyncChange>> {
    let mut stmt =
        conn.prepare("select key, revision, snapshot from sync_outbox order by key limit ?1")?;
    let rows = stmt.query_map([limit.min(MAX_BATCH_SIZE) as i64], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut changes = Vec::new();
    for row in rows {
        let (key, revision, snapshot) = row?;
        changes.push(SyncChange {
            key,
            revision,
            snapshot: snapshot
                .map(|json| serde_json::from_str(&json))
                .transpose()?,
        });
    }
    Ok(changes)
}

pub(super) fn acknowledge(conn: &Connection, acks: &[ChangeAck]) -> Result<()> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let outcome = (|| -> Result<()> {
        let mut delete =
            conn.prepare("delete from sync_outbox where key = ?1 and revision = ?2")?;
        for ack in acks {
            delete.execute(params![ack.key, ack.revision])?;
        }
        Ok(())
    })();
    match outcome {
        Ok(()) => {
            conn.execute_batch("COMMIT")?;
            Ok(())
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

pub(super) fn pull_cursor(conn: &Connection) -> Result<i64> {
    let cursor: String = conn.query_row(
        "select value from sync_meta where key = 'pull_cursor'",
        [],
        |row| row.get(0),
    )?;
    cursor
        .parse::<i64>()
        .map_err(|_| StoreError::InvalidSyncResponse("stored pull cursor is malformed".into()))
}

fn validate_change(remote: &RemoteChange, max_cursor: i64) -> Result<()> {
    let change = &remote.change;
    if remote.cursor < 0 || remote.cursor > max_cursor || remote.device_id.trim().is_empty() {
        return Err(StoreError::InvalidSyncResponse(
            "invalid change cursor or device ID".into(),
        ));
    }
    if change.key.trim().is_empty() || change.revision <= 0 {
        return Err(StoreError::InvalidSyncResponse(
            "invalid change key or revision".into(),
        ));
    }
    if let Some(snapshot) = &change.snapshot {
        if snapshot.key != change.key || snapshot.harness.as_str().is_empty() {
            return Err(StoreError::InvalidSyncResponse(
                "snapshot key does not match change key".into(),
            ));
        }
        // Ensure it is representable in the local JSON cache before any write.
        serde_json::to_string(snapshot)?;
    }
    Ok(())
}

pub(super) fn apply_pull(conn: &Connection, response: &PullResponse) -> Result<()> {
    if response.protocol_version != PROTOCOL_VERSION {
        return Err(StoreError::InvalidSyncResponse(format!(
            "unsupported protocol version {}",
            response.protocol_version
        )));
    }
    let old_cursor = pull_cursor(conn)?;
    if response.cursor < old_cursor || response.cursor < 0 {
        return Err(StoreError::InvalidSyncResponse(
            "pull cursor moved backwards".into(),
        ));
    }
    for change in &response.changes {
        validate_change(change, response.cursor)?;
    }
    let mut device_ids = std::collections::HashSet::new();
    for device in &response.devices {
        if device.id.trim().is_empty() || !device_ids.insert(device.id.as_str()) {
            return Err(StoreError::InvalidSyncResponse(
                "invalid or duplicate device metadata".into(),
            ));
        }
    }

    conn.execute_batch("BEGIN IMMEDIATE")?;
    let outcome = (|| -> Result<()> {
        // Recheck cursor after taking the write lock to serialize concurrent
        // pulls against one database connection / other openers.
        let locked_cursor = pull_cursor(conn)?;
        if response.cursor < locked_cursor {
            return Err(StoreError::InvalidSyncResponse(
                "pull cursor moved backwards".into(),
            ));
        }
        for remote in &response.changes {
            let key = &remote.change.key;
            let existing: Option<(i64, Option<String>)> = conn.query_row(
                "select revision, snapshot from sync_remote_sessions where device_id = ?1 and key = ?2",
                params![remote.device_id, key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()?;
            let incoming_json = remote
                .change
                .snapshot
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            if let Some((revision, old_json)) = existing {
                if remote.change.revision < revision {
                    continue;
                }
                if remote.change.revision == revision {
                    if old_json != incoming_json {
                        return Err(StoreError::InvalidSyncResponse(format!(
                            "equal revision with different payload for key {key}"
                        )));
                    }
                    continue;
                }
            }
            conn.execute(
                "insert into sync_remote_sessions (device_id, key, revision, snapshot) values (?1, ?2, ?3, ?4)
                 on conflict (device_id, key) do update set revision = excluded.revision, snapshot = excluded.snapshot",
                params![remote.device_id, key, remote.change.revision, incoming_json],
            )?;
        }
        for device in &response.devices {
            conn.execute(
                "insert into sync_devices (id, name, last_sync_at, revoked) values (?1, ?2, ?3, ?4)
                 on conflict (id) do update set name = excluded.name, last_sync_at = excluded.last_sync_at, revoked = excluded.revoked",
                params![device.id, device.name, device.last_sync_at, device.revoked],
            )?;
        }
        conn.execute(
            "update sync_meta set value = ?1 where key = 'pull_cursor'",
            [response.cursor.to_string()],
        )?;
        Ok(())
    })();
    match outcome {
        Ok(()) => {
            conn.execute_batch("COMMIT")?;
            Ok(())
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

pub(super) fn remote_sessions(conn: &Connection) -> Result<Vec<(String, UsageSnapshot)>> {
    let mut stmt = conn.prepare("select device_id, snapshot from sync_remote_sessions where snapshot is not null order by device_id, key")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut sessions = Vec::new();
    for row in rows {
        let (device, data) = row?;
        sessions.push((device, serde_json::from_str(&data)?));
    }
    Ok(sessions)
}

pub(super) fn cached_devices(conn: &Connection) -> Result<Vec<DeviceInfo>> {
    let mut stmt =
        conn.prepare("select id, name, last_sync_at, revoked from sync_devices order by id")?;
    let rows = stmt.query_map([], |row| {
        Ok(DeviceInfo {
            id: row.get(0)?,
            name: row.get(1)?,
            last_sync_at: row.get(2)?,
            revoked: row.get(3)?,
        })
    })?;
    let mut devices = Vec::new();
    for row in rows {
        devices.push(row?);
    }
    Ok(devices)
}

pub(super) fn reset_cloud_cache(conn: &Connection) -> Result<()> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let outcome = (|| -> Result<()> {
        conn.execute("delete from sync_remote_sessions", [])?;
        conn.execute("delete from sync_devices", [])?;
        conn.execute(
            "delete from sync_meta where key in ('cloud_binding','last_cloud_sync')",
            [],
        )?;
        // Keep per-record revisions but enqueue every current state for the
        // next enrollment/server. Previously acknowledged rows need backfill.
        conn.execute(
            "insert into sync_outbox(key,revision,snapshot)
             select key,revision,snapshot from sync_local_state where true
             on conflict(key) do update set revision=excluded.revision,snapshot=excluded.snapshot",
            [],
        )?;
        conn.execute(
            "update sync_meta set value = '0' where key = 'pull_cursor'",
            [],
        )?;
        Ok(())
    })();
    match outcome {
        Ok(()) => {
            conn.execute_batch("COMMIT")?;
            Ok(())
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}
