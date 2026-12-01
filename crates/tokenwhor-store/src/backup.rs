//! The JSON backup file (TS `apps/cli/src/lib/backup.ts`): a machine's stored
//! history as plain JSON, so a database mistake cannot be the only copy.
//! `write` is atomic (temp file + rename) with `0600` permissions.

use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use tokenwhor_core::history_merge::{StoredQuotaRow, StoredSessionRow};

use crate::{HistoryDb, Result, StoreError, data_dir};

/// What the local store calls itself in the backup envelope. There is no
/// device roster any more, but the field stays: `import` must read backups
/// written by the TS tool, whose `deviceId` values are real (`tw_…`).
pub const LOCAL_DEVICE_ID: &str = "local";

/// A history store's contents as plain JSON (TS `BackupFile`, backup.ts:9).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFile {
    pub version: u32,
    pub device_id: String,
    pub exported_at: String,
    pub harnesses: IndexMap<String, BackupHarnessState>,
}

/// One harness's rows: key/row pairs, so the store's grouping survives the
/// JSON round-trip (`Array<[string, StoredSessionRow]>` in TS).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BackupHarnessState {
    pub sessions: Vec<(String, StoredSessionRow)>,
    pub quotas: Vec<(String, StoredQuotaRow)>,
}

/// `<data dir>/backup/local.json` (TS `backupPath(deviceId)`, backup.ts:16).
pub fn backup_path() -> PathBuf {
    data_dir()
        .join("backup")
        .join(format!("{LOCAL_DEVICE_ID}.json"))
}

/// `new Date().toISOString()` — UTC, millisecond precision, `Z` suffix — for
/// the `exportedAt` envelope.
pub fn iso_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// The whole history as a backup document (TS `exportBackup`, backup.ts:18).
pub fn export_backup(db: &HistoryDb, exported_at: String) -> Result<BackupFile> {
    let mut harnesses: IndexMap<String, BackupHarnessState> = IndexMap::new();
    for (harness, state) in db.read_all_state()? {
        harnesses.insert(
            harness,
            BackupHarnessState {
                sessions: state.sessions.into_iter().collect(),
                quotas: state.quotas.into_iter().collect(),
            },
        );
    }
    Ok(BackupFile {
        version: 1,
        device_id: LOCAL_DEVICE_ID.to_string(),
        exported_at,
        harnesses,
    })
}

/// Write a backup atomically: `0600` temp file in a `0700` directory, then
/// rename over the target (TS `writeBackup`, backup.ts:26). Returns the
/// written path.
pub fn write_backup(backup: &BackupFile, path: &Path) -> Result<PathBuf> {
    let contents = serde_json::to_string(backup)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(parent)?;
    }
    let temp = temp_path(path);
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(contents.as_bytes())?;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    std::fs::write(&temp, contents)?;
    std::fs::rename(&temp, path)?;
    Ok(path.to_path_buf())
}

/// `${path}.${process.pid}.tmp` (TS backup.ts:28).
fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    PathBuf::from(name)
}

/// Validate and parse a backup document (TS `parseBackup`, backup.ts:35):
/// `version` must be exactly 1, `deviceId` a string, `harnesses` an object.
/// Malformed inner rows then fail loudly instead of storing wrong data.
pub fn parse_backup(raw: &str) -> Result<BackupFile> {
    let value: serde_json::Value = serde_json::from_str(raw)?;
    parse_backup_value(value)
}

pub(crate) fn parse_backup_value(value: serde_json::Value) -> Result<BackupFile> {
    let well_formed = value
        .get("version")
        .is_some_and(|v| *v == serde_json::json!(1))
        && value.get("deviceId").is_some_and(|v| v.is_string())
        && value.get("harnesses").is_some_and(|v| v.is_object());
    if !well_formed {
        return Err(StoreError::NotABackup);
    }
    Ok(serde_json::from_value(value)?)
}
