//! tokenwhor-store — the local SQLite retained history (plan phase P3).
//!
//! Retained history lives in local SQLite and remains available offline.
//! Optional cloud sync stores privacy-reduced outbound snapshots and a
//! separate remote cache; it never mixes downloaded rows into local history.
//! `import` still reads the legacy `history.sqlite` and JSON backups.
//!
//! TS sources ported here:
//!
//! | Rust | TS |
//!|---|---|
//!| [`HistoryDb`] | `packages/store/src/history-pg.ts` (`PgHistory`) on the schema of `migrations/001_init.sql`, minus `device_id`/RLS |
//!| [`migrate`] | `packages/store/src/migrate.ts` (embedded migrations, `tw_migrations` version table) |
//!| [`backup`] | `apps/cli/src/lib/backup.ts` |
//!| [`legacy`] | `apps/cli/src/commands/import.ts` + `lib/history.ts` (legacy `history.sqlite`, read-only) |
//!
//! A write merge persists retained local history and sync outbox changes in
//! one transaction. Read-only merges do not touch either. Remote snapshots
//! are cached separately and never become upload candidates.

pub mod backup;
pub mod legacy;
pub mod migrate;
mod sync_store;

pub use backup::{
    BackupFile, BackupHarnessState, LOCAL_DEVICE_ID, backup_path, export_backup, parse_backup,
    write_backup,
};
pub use legacy::{ImportBucket, ImportOutcome, import_into, read_backup_file, read_legacy_sqlite};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use indexmap::IndexMap;
use rusqlite::{Connection, params};
use tokenwhor_core::history_merge::{
    HistoryChanges, StoredState, apply_changes, empty_state, merge_harness,
};
use tokenwhor_core::normalize::now_ms;
use tokenwhor_core::summary::DeviceSummary;
use tokenwhor_core::types::{
    CoverageStatus, HarnessId, HarnessResult, QuotaSnapshot, SessionUsage,
};
use tokenwhor_sync::protocol::{ChangeAck, DeviceInfo, PullResponse, SyncChange, UsageSnapshot};

/// Everything that can go wrong in the store. Display messages double as the
/// CLI's user-facing text (TS prints them after `tokenwhor:`).
#[derive(Debug)]
pub enum StoreError {
    Db(rusqlite::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
    /// The database carries a schema version newer than this build (the TS
    /// local store's "Unsupported usage history schema" guard, history.ts:24).
    UnsupportedSchema(i64),
    /// `Not a tokenwhor backup file` (TS `parseBackup`, backup.ts:35).
    NotABackup,
    /// `nothing to import at <path>` (TS import.ts:46).
    MissingSource(PathBuf),
    InvalidSyncResponse(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Db(err) => err.fmt(f),
            StoreError::Io(err) => err.fmt(f),
            StoreError::Json(err) => err.fmt(f),
            StoreError::UnsupportedSchema(version) => write!(
                f,
                "Unsupported usage history schema: version {version} is newer than this build"
            ),
            StoreError::NotABackup => f.write_str("Not a tokenwhor backup file"),
            StoreError::MissingSource(path) => {
                write!(f, "nothing to import at {}", path.display())
            }
            StoreError::InvalidSyncResponse(message) => {
                write!(f, "Invalid sync response: {message}")
            }
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Db(err) => Some(err),
            StoreError::Io(err) => Some(err),
            StoreError::Json(err) => Some(err),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(err: rusqlite::Error) -> Self {
        StoreError::Db(err)
    }
}

impl From<std::io::Error> for StoreError {
    fn from(err: std::io::Error) -> Self {
        StoreError::Io(err)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(err: serde_json::Error) -> Self {
        StoreError::Json(err)
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Where tokenwhor-rs keeps files it writes locally: the history database and
/// the backups directory (TS `dataDir`, paths.ts:5, kept for the env override)
/// — on the platform's application-data directory, not the TS `~/.local/share`
/// location: `~/Library/Application Support/tokenwhor-rs/` on macOS.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("TOKENWHOR_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let home = PathBuf::from(
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .unwrap_or_default(),
    );
    platform_data_dir(home)
}

fn platform_data_dir(home: PathBuf) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let mut dir = home;
        dir.extend(["Library", "Application Support", "tokenwhor-rs"]);
        dir
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // TS paths.ts: XDG_DATA_HOME ?? ~/.local/share — `??` keeps an
        // empty string, so an empty XDG_DATA_HOME yields a relative dir
        // exactly like the TS tool.
        match std::env::var_os("XDG_DATA_HOME") {
            Some(base) => PathBuf::from(base).join("tokenwhor-rs"),
            None => home.join(".local").join("share").join("tokenwhor-rs"),
        }
    }
    #[cfg(windows)]
    {
        match std::env::var_os("APPDATA") {
            Some(base) => PathBuf::from(base).join("tokenwhor-rs"),
            None => home.join("AppData").join("Roaming").join("tokenwhor-rs"),
        }
    }
}

/// The history database itself. Named `history-v2` so it never collides with
/// the legacy `history.sqlite` [`legacy_history_path`] reads, even when
/// `TOKENWHOR_DATA_DIR` points at the old tool's data directory.
pub fn history_db_path() -> PathBuf {
    data_dir().join("history-v2.sqlite")
}

/// The old local database; only `import` reads it now (TS `historyPath`,
/// history.ts:9).
pub fn legacy_history_path() -> PathBuf {
    let local = data_dir().join("history.sqlite");
    if local.is_file() || std::env::var_os("TOKENWHOR_DATA_DIR").is_some() {
        return local;
    }
    let old_base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|p| PathBuf::from(p).join(".local/share"))
        });
    old_base
        .map(|p| p.join("tokenwhor/history.sqlite"))
        .filter(|p| p.is_file())
        .unwrap_or(local)
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    // Best effort: a store that cannot be chmodded still works, the TS tool
    // ignored the chmod failure too (chmodSync throws there, but the open
    // had already succeeded — here we keep going with the looser file).
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) {}

/// One machine's history in SQLite (TS `PgHistory`, history-pg.ts:65, on the
/// local schema). Retention itself lives in [`merge_harness`]; this type is
/// only the I/O around it, which is what lets SQLite, memory and Postgres
/// stores share one set of retention rules.
pub struct HistoryDb {
    conn: Connection,
    path: Option<PathBuf>,
}

/// Source scans with readable data, including readable sources with no usage.
pub fn successful_scan_at(result: &HarnessResult) -> Option<i64> {
    result.coverage.as_ref().and_then(|coverage| {
        (result.installed && matches!(coverage.status, CoverageStatus::Ok | CoverageStatus::Empty))
            .then_some(coverage.scanned_at)
    })
}

/// The totals row `sync` publishes (TS `device_summaries` minus the device
/// dimension: exactly one row, `id = 1`).
#[derive(Debug, Clone, PartialEq)]
pub struct StoredSummary {
    /// epoch ms, when `sync` last ran
    pub updated_at: i64,
    pub summary: DeviceSummary,
}

impl HistoryDb {
    /// Open (creating if needed) and migrate the history database. The parent
    /// directory is created `0700` and the database file restricted to `0600`
    /// — the file's permissions are the access control (TS history.ts:19-21).
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            create_private_dir(parent)?;
        }
        let conn = Connection::open(path)?;
        restrict_permissions(path);
        conn.busy_timeout(Duration::from_millis(2000))?;
        migrate::migrate(&conn)?;
        Ok(HistoryDb {
            conn,
            path: Some(path.to_owned()),
        })
    }

    /// An in-memory history, for tests (TS `new UsageHistory(':memory:')`).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.busy_timeout(Duration::from_millis(2000))?;
        migrate::migrate(&conn)?;
        Ok(HistoryDb { conn, path: None })
    }

    /// Directory shared by the on-disk database and its cloud configuration.
    pub fn parent_directory(&self) -> Option<&Path> {
        let parent = self.path.as_deref()?.parent()?;
        Some(if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        })
    }

    /// Stable random identity for this local SQLite history. Owner-authorized
    /// enrollment preserves it across server-side credential rotation.
    pub fn device_id(&self) -> Result<String> {
        Ok(self.conn.query_row(
            "select value from sync_meta where key = 'local_device_id'",
            [],
            |row| row.get(0),
        )?)
    }

    /// Rebind cached history/outbox when the configured server origin changes.
    /// Credentials are never stored here, only the non-secret association.
    pub fn bind_cloud(&self, url: &str, device_id: &str) -> Result<()> {
        sync_store::bind_cloud(&self.conn, url, device_id)
    }

    pub fn last_cloud_sync(&self) -> Result<Option<i64>> {
        use rusqlite::OptionalExtension;
        let value: Option<String> = self
            .conn
            .query_row(
                "select value from sync_meta where key='last_cloud_sync'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(value.and_then(|v| v.parse().ok()))
    }

    /// Queue privacy-reduced snapshots for every currently retained session.
    /// Repeated staging is idempotent for unchanged snapshots.
    pub fn stage_sync(&self) -> Result<()> {
        sync_store::stage_sync(&self.conn)
    }

    pub fn pending_changes(&self, limit: usize) -> Result<Vec<SyncChange>> {
        sync_store::pending_changes(&self.conn, limit)
    }

    /// Count all queued revisions, including tombstones and later batches.
    pub fn pending_change_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("select count(*) from sync_outbox", [], |row| row.get(0))?)
    }

    /// Mark a finished pull as a completed sync if all uploads were acknowledged.
    pub fn finish_cloud_sync(&self) -> Result<bool> {
        Ok(self.conn.execute(
            "insert into sync_meta(key, value)
             select 'last_cloud_sync', ?1 where not exists (select 1 from sync_outbox)
             on conflict(key) do update set value = max(cast(sync_meta.value as integer), cast(excluded.value as integer))",
            [now_ms().to_string()],
        )? > 0)
    }

    /// Remove acknowledged changes only when the queued revision still
    /// matches, so a newer edit cannot be lost to a late acknowledgement.
    pub fn acknowledge(&self, acknowledgements: &[ChangeAck]) -> Result<()> {
        sync_store::acknowledge(&self.conn, acknowledgements)
    }

    pub fn pull_cursor(&self) -> Result<i64> {
        sync_store::pull_cursor(&self.conn)
    }

    /// Apply a complete pull page atomically, including cache and roster.
    pub fn apply_pull(&self, response: &PullResponse) -> Result<()> {
        sync_store::apply_pull(&self.conn, response)
    }

    pub fn remote_sessions(&self) -> Result<Vec<(String, UsageSnapshot)>> {
        sync_store::remote_sessions(&self.conn)
    }

    pub fn cached_devices(&self) -> Result<Vec<DeviceInfo>> {
        sync_store::cached_devices(&self.conn)
    }

    /// Clear downloaded cache, cursor, and cached roster while preserving
    /// local identity and all retained local history/outbox state.
    pub fn reset_cloud_cache(&self) -> Result<()> {
        sync_store::reset_cloud_cache(&self.conn)
    }

    /// The merge-on-launch read path: `None` when no history exists yet, so
    /// a fresh machine is a live scan with no store (TS `loadWithHistory`
    /// unenrolled branch, hosted.ts:85).
    pub fn open_if_present(path: &Path) -> Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        Ok(Some(Self::open(path)?))
    }

    /// Stored agents with retained sessions, including agents excluded from live scans.
    pub fn retained_session_sources(&self) -> Result<Vec<HarnessId>> {
        let mut stmt = self
            .conn
            .prepare("select distinct harness from sessions order by harness")?;
        Ok(stmt
            .query_map([], |row| Ok(HarnessId::new(&row.get::<_, String>(0)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Everything this store holds, grouped by harness: two queries however
    /// many harnesses there are (TS `readAllState`, history-pg.ts:13). BINARY
    /// collation — SQLite's default and byte-wise, the same ordering as the
    /// TS `collate "C"` — keeps row order identical to the other stores.
    pub fn read_all_state(&self) -> Result<IndexMap<String, StoredState>> {
        let mut by_harness: IndexMap<String, StoredState> = IndexMap::new();
        {
            let mut stmt = self.conn.prepare(
                "select harness, session_key, data, observed_at from sessions order by session_key",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?;
            for row in rows {
                let (harness, key, data, observed_at) = row?;
                let session: SessionUsage = serde_json::from_str(&data)?;
                by_harness.entry(harness).or_default().sessions.insert(
                    key,
                    tokenwhor_core::history_merge::StoredSessionRow {
                        session,
                        observed_at,
                    },
                );
            }
        }
        let mut stmt = self.conn.prepare(
            "select harness, quota_key, data, observed_at from quotas order by quota_key",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?;
        for row in rows {
            let (harness, key, data, observed_at) = row?;
            let quota: QuotaSnapshot = serde_json::from_str(&data)?;
            by_harness.entry(harness).or_default().quotas.insert(
                key,
                tokenwhor_core::history_merge::StoredQuotaRow { quota, observed_at },
            );
        }
        Ok(by_harness)
    }

    /// Everything this store holds for one harness, in the shape
    /// [`merge_harness`] reads (TS `UsageHistory.read`, history.ts:41).
    pub fn read_state(&self, harness: &str) -> Result<StoredState> {
        Ok(self
            .read_all_state()?
            .shift_remove(harness)
            .unwrap_or_else(empty_state))
    }

    /// Merge scans into the history in one transaction. `write: false`
    /// returns what the merged view would be without saving it — how
    /// read-only views stay read-only (TS `mergeAll`, history-pg.ts:75).
    ///
    /// Two syncs of one machine must not interleave their read-merge-write
    /// (TS `pg_advisory_xact_lock`, history-pg.ts:79): `BEGIN IMMEDIATE`
    /// takes SQLite's reserved lock up front, so concurrent writers queue on
    /// the busy timeout instead of racing.
    pub fn merge_all(
        &self,
        results: Vec<HarnessResult>,
        write: bool,
    ) -> Result<Vec<HarnessResult>> {
        let begin = if write {
            "BEGIN IMMEDIATE"
        } else {
            "BEGIN DEFERRED"
        };
        self.conn.execute_batch(begin)?;
        match self.merge_all_in_transaction(results, write) {
            Ok(merged) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(merged)
            }
            Err(err) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(err)
            }
        }
    }

    fn merge_all_in_transaction(
        &self,
        results: Vec<HarnessResult>,
        write: bool,
    ) -> Result<Vec<HarnessResult>> {
        let stored = self.read_all_state()?;
        let mut merged: Vec<HarnessResult> = Vec::with_capacity(results.len());
        let mut pending: Vec<(HarnessId, HistoryChanges)> = Vec::with_capacity(results.len());
        let mut successful_scans = Vec::new();
        for result in results {
            let scanned = result.coverage.is_some();
            let state = stored
                .get(result.id.as_str())
                .cloned()
                .unwrap_or_else(empty_state);
            let (merged_result, changes) = merge_harness(result, &state);
            let id = merged_result.id.clone();
            if write
                && scanned
                && let Some(at) = successful_scan_at(&merged_result)
            {
                successful_scans.push((id.clone(), at));
            }
            merged.push(merged_result);
            pending.push((id, changes));
        }
        if write {
            self.write_all(&pending)?;
            let mut save_scan = self.conn.prepare(
                "insert into source_scan_health (harness, last_successful_scan_at) values (?1, ?2)
                 on conflict (harness) do update set last_successful_scan_at = excluded.last_successful_scan_at
                 where excluded.last_successful_scan_at > source_scan_health.last_successful_scan_at",
            )?;
            for (id, at) in successful_scans {
                save_scan.execute(params![id.as_str(), at])?;
            }
            sync_store::stage_sync_in_transaction(&self.conn)?;
        }
        Ok(merged)
    }

    pub fn last_successful_scans(&self) -> Result<BTreeMap<HarnessId, i64>> {
        let mut stmt = self
            .conn
            .prepare("select harness, last_successful_scan_at from source_scan_health")?;
        let scans = stmt.query_map([], |row| {
            Ok((HarnessId::new(&row.get::<_, String>(0)?), row.get(1)?))
        })?;
        Ok(scans.collect::<rusqlite::Result<_>>()?)
    }

    /// Merge one scan (TS `merge`, history-pg.ts:93).
    pub fn merge(&self, result: HarnessResult, write: bool) -> Result<HarnessResult> {
        Ok(self
            .merge_all(vec![result], write)?
            .into_iter()
            .next()
            .expect("one result in, one result out"))
    }

    /// At most three statements, however many harnesses and sessions changed
    /// (TS `writeAll`, history-pg.ts:30 — `jsonb_to_recordset` bulk moves
    /// become prepared-statement loops; the upsert shapes are identical).
    fn write_all(&self, pending: &[(HarnessId, HistoryChanges)]) -> Result<()> {
        let mut remove = self
            .conn
            .prepare("delete from sessions where harness = ?1 and session_key = ?2")?;
        let mut save = self.conn.prepare(
            "insert into sessions (harness, session_key, data, observed_at) values (?1, ?2, ?3, ?4)
             on conflict (harness, session_key) do update set
               data = excluded.data, observed_at = excluded.observed_at",
        )?;
        let mut quota_save = self.conn.prepare(
            "insert into quotas (quota_key, harness, data, observed_at) values (?1, ?2, ?3, ?4)
             on conflict (quota_key) do update set
               data = excluded.data, observed_at = excluded.observed_at
             where excluded.observed_at > quotas.observed_at",
        )?;
        for (harness, changes) in pending {
            for (key, row) in &changes.sessions {
                match row {
                    None => {
                        remove.execute(params![harness.as_str(), key])?;
                    }
                    Some(row) => {
                        let data = serde_json::to_string(&row.session)?;
                        save.execute(params![harness.as_str(), key, data, row.observed_at])?;
                    }
                }
            }
            for (key, row) in &changes.quotas {
                let data = serde_json::to_string(&row.quota)?;
                quota_save.execute(params![key, harness.as_str(), data, row.observed_at])?;
            }
        }
        Ok(())
    }

    /// Persist the totals summary `sync` publishes (TS `writeSummary`,
    /// devices.ts:12 — the local single-row equivalent).
    pub fn write_summary(&self, summary: &DeviceSummary) -> Result<()> {
        let data = serde_json::to_string(summary)?;
        self.conn.execute(
            "insert into summary (id, updated_at, data) values (1, ?1, ?2)
             on conflict (id) do update set updated_at = excluded.updated_at, data = excluded.data",
            params![now_ms(), data],
        )?;
        Ok(())
    }

    /// The last summary `sync` wrote, with its wall-clock time (the TS
    /// `syncedAt` from `device_summaries.updated_at`).
    pub fn read_summary(&self) -> Result<Option<StoredSummary>> {
        let found = self.conn.query_row(
            "select updated_at, data from summary where id = 1",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        );
        match found {
            Ok((updated_at, data)) => Ok(Some(StoredSummary {
                updated_at,
                summary: serde_json::from_str(&data)?,
            })),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    /// The whole history as a backup document (TS `exportBackup`,
    /// backup.ts:18 — `readAllState` plus the file envelope).
    pub fn export_backup(&self, exported_at: String) -> Result<BackupFile> {
        export_backup(self, exported_at)
    }

    /// Close the connection (TS `close`, history-pg.ts:97).
    pub fn close(self) -> Result<()> {
        self.conn.close().map_err(|(_, err)| StoreError::Db(err))?;
        Ok(())
    }
}

/// Non-persistent history with the same retention rules as every other
/// store — the TS `MemoryHistory` (history-memory.ts:5), used by the
/// scenario tests to prove the SQLite store applies identical rules.
pub struct MemoryHistory {
    state: std::collections::HashMap<String, StoredState>,
}

impl MemoryHistory {
    pub fn new() -> Self {
        MemoryHistory {
            state: std::collections::HashMap::new(),
        }
    }

    pub fn merge(&mut self, result: HarnessResult, write: bool) -> HarnessResult {
        let id = result.id.as_str().to_string();
        let stored = self.state.get(&id).cloned().unwrap_or_else(empty_state);
        let (merged, changes) = merge_harness(result, &stored);
        if write {
            self.state.insert(id, apply_changes(&stored, &changes));
        }
        merged
    }

    pub fn state(&self, harness: &str) -> StoredState {
        self.state.get(harness).cloned().unwrap_or_else(empty_state)
    }
}

impl Default for MemoryHistory {
    fn default() -> Self {
        Self::new()
    }
}
