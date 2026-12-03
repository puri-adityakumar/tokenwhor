//! Ported 1:1 from the TS repo's `packages/harnesses/src/sqlite.ts`
//! (`bun:sqlite` reader). All SQLite-backed harnesses go through here so the
//! read-only / consistent-snapshot rules hold by construction.

use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;
use rusqlite::{OpenFlags, OptionalExtension};

/// A WAL-mode database whose `-wal` and `-shm` files are gone (the app that
/// owns it exited cleanly) cannot be opened by a read-only connection: SQLite
/// wants to create the shared-memory file and a read-only handle may not.
/// Everything is in the main file in that state, so there is no WAL to
/// ignore. A *pending* (non-empty) `-wal` is the opposite case: it must never
/// be declared immutable, or its un-checkpointed frames are silently dropped.
fn has_pending_wal(path: &Path) -> bool {
    let wal = wal_path(path);
    std::fs::metadata(&wal)
        .map(|m| m.len() > 0)
        .unwrap_or(false)
}

fn wal_path(path: &Path) -> std::path::PathBuf {
    // TS: `${path}-wal` — string concatenation on the rendered path.
    let mut s = path.as_os_str().to_os_string();
    s.push("-wal");
    std::path::PathBuf::from(s)
}

fn shm_path(path: &Path) -> std::path::PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push("-shm");
    std::path::PathBuf::from(s)
}

/// SQLite header bytes 18-19 (write + read version): 2/2 means the database
/// is in WAL mode. A 20-byte peek that avoids opening a handle.
fn is_wal_database(path: &Path) -> bool {
    use std::io::Read;
    let mut header = [0u8; 20];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_ok_and(|_| header[18] == 2 && header[19] == 2)
}

const OPEN_FLAGS: OpenFlags =
    OpenFlags::SQLITE_OPEN_READ_ONLY.union(OpenFlags::SQLITE_OPEN_NO_MUTEX);

/// `readonly: true, create: false` + busy timeout + one shared deferred read
/// transaction, verified by a probe statement (TS `attempt`, sqlite.ts:16).
fn attempt(target: impl AsRef<Path>, flags: OpenFlags) -> rusqlite::Result<Connection> {
    let db = Connection::open_with_flags(target, flags)?;
    if let Err(err) = open_transaction(&db) {
        let _ = db.close();
        return Err(err);
    }
    Ok(db)
}

fn open_transaction(db: &Connection) -> rusqlite::Result<()> {
    db.busy_timeout(Duration::from_millis(500))?;
    // BEGIN DEFERRED: the snapshot is taken by the probe read below and held
    // until the connection closes — every query in one collector sees the
    // same snapshot, never a torn counter.
    db.execute_batch("BEGIN")?;
    // The handle opens lazily; it is the first query that actually touches
    // the file (and the one that fails on a database read-only SQLite cannot
    // map — that failure is what triggers the immutable retry).
    let mut stmt = db.prepare("SELECT name FROM sqlite_master LIMIT 1")?;
    stmt.query_row([], |_row| Ok(())).optional()?;
    Ok(())
}

/// The immutable retry never runs for an error it cannot fix, a path that
/// does not exist, or a database with a pending WAL (TS `openReadonly`
/// catch-guard, sqlite.ts:49).
fn should_retry_immutable(err: &rusqlite::Error, path: &Path) -> bool {
    err.to_string().to_lowercase().contains("unable to open")
        && path.exists()
        && !has_pending_wal(path)
}

/// SQLite uses file URIs to opt into immutable reads. Resolve relative paths
/// first so filenames with spaces, drive letters, or URI metacharacters work.
fn immutable_uri(path: &Path) -> Option<String> {
    let absolute = std::path::absolute(path).ok()?;
    let uri = url::Url::from_file_path(absolute).ok()?;
    // SQLite's default build rejects remote authorities. On Windows an empty
    // authority with two leading slashes in the path still names the UNC share.
    let mut target = match uri.host_str() {
        Some(host) => format!("file:////{host}{}", uri.path()),
        None => uri.into(),
    };
    target.push_str("?immutable=1");
    Some(target)
}

fn attempt_immutable(path: &Path) -> Option<rusqlite::Result<Connection>> {
    let target = immutable_uri(path)?;
    Some(attempt(target, OPEN_FLAGS | OpenFlags::SQLITE_OPEN_URI))
}

/// Open a harness database for reading only (TS `openReadonly`, sqlite.ts:45).
///
/// Two things matter here:
///
///  - **Never write.** read-only + no-create means we cannot create a missing
///    file, migrate a schema, or otherwise touch a harness's data.
///
///  - **Consistent snapshot.** All queries in one collector share a read
///    transaction. Never declare a LIVE database immutable: that ignores WAL
///    writes and can produce stale or torn counters. A locked source fails
///    visibly; durable history retains the last successful observation. The
///    one exception is a WAL database whose app exited cleanly — no pending
///    `-wal` frames and no `-shm` coordinator — which cannot be torn and is
///    opened immutable straight away.
///
///    That last rule is the fix the TS repo planned for the side-file bug
///    (TS LOGS.md:73-84): SQLite ≥3.22 happily plain-opens a no-`-shm` WAL
///    database and then creates `-wal`/`-shm` beside the harness's own data.
///    Opening immutable avoids leaving files in another app's folder.
pub fn open_readonly(path: &Path) -> rusqlite::Result<Connection> {
    let cleanly_exited_wal = path.exists()
        && is_wal_database(path)
        && !has_pending_wal(path)
        && !shm_path(path).exists();
    if cleanly_exited_wal && let Some(Ok(db)) = attempt_immutable(path) {
        return Ok(db);
    }
    // fall through to the plain open so a weird failure surfaces as the
    // real SQLite error rather than the immutable one
    match attempt(path, OPEN_FLAGS) {
        Ok(db) => Ok(db),
        Err(err) => {
            if !should_retry_immutable(&err, path) {
                return Err(err);
            }
            attempt_immutable(path).unwrap_or(Err(err))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::fs;
    use std::path::PathBuf;

    /// Temp fixture dir, removed on drop.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "tokenwhor-sqlite-test-{}-{}",
                tag,
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn writer(path: &Path) -> Connection {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode = WAL; CREATE TABLE usage(value INTEGER); INSERT INTO usage VALUES (1)",
        )
        .unwrap();
        db
    }

    fn sum(db: &Connection) -> i64 {
        db.query_row("SELECT SUM(value) AS n FROM usage", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn source_reads_share_a_consistent_wal_snapshot_and_never_permit_writes() {
        // Ported from the TS backend test (backend.test.ts:127).
        let dir = TempDir::new("snapshot");
        let path = dir.path("source.sqlite");
        let w = writer(&path);
        let reader = open_readonly(&path).unwrap();
        assert_eq!(sum(&reader), 1);
        w.execute("INSERT INTO usage VALUES (2)", []).unwrap();
        assert_eq!(sum(&reader), 1, "reader must stay on its opening snapshot");
        assert!(
            reader.execute("DELETE FROM usage", []).is_err(),
            "a read-only handle must refuse writes"
        );
        drop(reader);
        drop(w);
        let later = open_readonly(&path).unwrap();
        assert_eq!(sum(&later), 3, "a pending WAL is never ignored");
    }

    #[test]
    fn a_wal_database_left_by_a_cleanly_exited_app_is_readable_and_stays_byte_identical() {
        // Ported from the TS backend test (backend.test.ts:142). Its -wal and
        // -shm are gone — the state bun:sqlite could not open read-only and
        // that motivated the immutable retry. The bundled SQLite (≥3.22) can
        // open this state directly, so the port keeps the retry for hosts
        // that cannot and asserts the observable contract either way: the
        // database reads, refuses writes, leaves the file byte-identical,
        // and never recreates the side files.
        let dir = TempDir::new("immutable");
        let path = dir.path("closed #%.sqlite");
        {
            // self-contained setup: exactly one row, value 7 (the TS test
            // creates the table and inserts 7 in the same batch)
            let w = Connection::open(&path).unwrap();
            w.execute_batch(
                "PRAGMA journal_mode = WAL; CREATE TABLE usage(value INTEGER); \
                 INSERT INTO usage VALUES (7); PRAGMA wal_checkpoint(TRUNCATE)",
            )
            .unwrap();
        }
        let _ = fs::remove_file(wal_path(&path));
        let _ = fs::remove_file(shm_path(&path));
        let before = fs::read(&path).unwrap();
        let reader = open_readonly(&path).unwrap();
        assert_eq!(sum(&reader), 7);
        assert!(
            reader.execute("DELETE FROM usage", []).is_err(),
            "immutable handles are read-only too"
        );
        drop(reader);
        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "the source file is untouched"
        );
        assert!(
            !wal_path(&path).exists(),
            "reading must not recreate the WAL"
        );
        assert!(
            !shm_path(&path).exists(),
            "reading must not create the shared-memory file"
        );
    }

    #[test]
    fn a_missing_or_foreign_file_fails_visibly_instead_of_being_retried_as_immutable() {
        // Ported from the TS backend test (backend.test.ts:170).
        let dir = TempDir::new("foreign");
        assert!(open_readonly(&dir.path("missing.sqlite")).is_err());
        let foreign = dir.path("foreign.sqlite");
        fs::write(&foreign, "this is not a database".repeat(20)).unwrap();
        let err = open_readonly(&foreign).unwrap_err();
        assert!(
            !err.to_string().to_lowercase().contains("unable to open"),
            "a foreign file must fail as not-a-database, not as unopenable: {err}"
        );
    }

    #[test]
    fn a_pending_wal_disables_the_immutable_retry_even_when_the_open_error_matches() {
        let dir = TempDir::new("pending-wal");
        let path = dir.path("live.sqlite");
        let writer = writer(&path);
        assert!(has_pending_wal(&path));
        let unopenable = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
            Some("unable to open database file".to_string()),
        );
        assert!(!should_retry_immutable(&unopenable, &path));
        // Closing the last writer checkpoints the WAL and makes the retry safe.
        writer.close().unwrap();
        assert!(!has_pending_wal(&path));
        assert!(should_retry_immutable(&unopenable, &path));
        // a non-open error never retries, whatever the WAL state
        let not_a_db = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_NOTADB),
            Some("file is not a database".to_string()),
        );
        assert!(!should_retry_immutable(&not_a_db, &path));
        // a missing path never retries
        assert!(!should_retry_immutable(
            &unopenable,
            &dir.path("nope.sqlite")
        ));
    }

    #[test]
    fn immutable_uri_preserves_platform_path_and_escapes_metacharacters() {
        #[cfg(windows)]
        let (path, expected) = (
            r"C:\Users\a b\harness #%.sqlite",
            "file:///C:/Users/a%20b/harness%20%23%25.sqlite?immutable=1",
        );
        #[cfg(not(windows))]
        let (path, expected) = (
            "/Users/a b/harness #%.sqlite",
            "file:///Users/a%20b/harness%20%23%25.sqlite?immutable=1",
        );
        assert_eq!(immutable_uri(Path::new(path)).as_deref(), Some(expected));
    }
}
