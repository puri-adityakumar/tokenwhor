//! Embedded schema migrations (TS `packages/store/src/migrate.ts`).
//!
//! The SQL is embedded via `include_str!`, so a compiled binary carries its
//! own schema. A new file in `../migrations` must be added to [`MIGRATIONS`]
//! too.

use rusqlite::Connection;

use crate::{Result, StoreError};

/// One schema step (TS `MIGRATIONS`, migrate.ts:10).
pub struct Migration {
    pub version: i64,
    pub sql: &'static str,
}

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: include_str!("../migrations/001_init.sql"),
    },
    Migration {
        version: 2,
        sql: include_str!("../migrations/002_device_sync.sql"),
    },
    Migration {
        version: 3,
        sql: include_str!("../migrations/003_scan_health.sql"),
    },
];

/// The newest schema this build knows.
pub fn latest_version() -> i64 {
    MIGRATIONS.last().map(|m| m.version).unwrap_or(0)
}

fn table_exists(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn.query_row(
        "select exists(select 1 from sqlite_master where type = 'table' and name = ?1)",
        [name],
        |row| row.get(0),
    )?)
}

/// Apply any migration newer than what the database has. Returns the versions
/// applied (TS `migrate`, migrate.ts:16 — `to_regclass` becomes an
/// `sqlite_master` probe, `timestamptz` defaults live inside the SQL files).
///
/// One deliberate difference from the TS Postgres store: a database whose
/// version is NEWER than this build refuses to open instead of being written
/// by code that does not know its schema — the same guard the TS repo's own
/// local `history.ts` had for `user_version`.
pub fn migrate(conn: &Connection) -> Result<Vec<i64>> {
    let mut applied = Vec::new();
    for migration in MIGRATIONS {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let outcome = (|| -> Result<bool> {
            // Recheck after obtaining the writer lock: another opener may
            // have completed this migration while we waited.
            let current = if table_exists(conn, "tw_migrations")? {
                conn.query_row(
                    "select coalesce(max(version), 0) from tw_migrations",
                    [],
                    |row| row.get(0),
                )?
            } else {
                0
            };
            if current > latest_version() {
                return Err(StoreError::UnsupportedSchema(current));
            }
            if current >= migration.version {
                return Ok(false);
            }
            conn.execute_batch(migration.sql)?;
            Ok(true)
        })();
        match outcome {
            Ok(did_apply) => {
                conn.execute_batch("COMMIT")?;
                if did_apply {
                    applied.push(migration.version);
                }
            }
            Err(err) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(err);
            }
        }
    }
    Ok(applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_database_lands_on_the_latest_version() {
        let conn = Connection::open_in_memory().expect("open");
        assert_eq!(migrate(&conn).unwrap(), vec![1, 2, 3]);
        let version: i64 = conn
            .query_row("select max(version) from tw_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 3);
        for table in [
            "sessions",
            "quotas",
            "summary",
            "sync_meta",
            "sync_outbox",
            "sync_remote_sessions",
            "source_scan_health",
        ] {
            assert!(table_exists(&conn, table).unwrap(), "{table} missing");
        }
    }

    #[test]
    fn migrating_again_applies_nothing() {
        let conn = Connection::open_in_memory().expect("open");
        migrate(&conn).unwrap();
        assert!(migrate(&conn).unwrap().is_empty());
    }

    #[test]
    fn upgrading_v2_preserves_sync_state_without_claiming_a_source_was_scanned() {
        let conn = Connection::open_in_memory().unwrap();
        for migration in &MIGRATIONS[..2] {
            conn.execute_batch(migration.sql).unwrap();
        }
        conn.execute_batch(
            "insert into sync_meta (key, value) values ('last_cloud_sync', '123');
             insert into sync_outbox (key, revision, snapshot) values ('key', 2, null);",
        )
        .unwrap();
        assert_eq!(migrate(&conn).unwrap(), vec![3]);
        let db = crate::HistoryDb { conn, path: None };
        assert_eq!(db.last_cloud_sync().unwrap(), Some(123));
        assert_eq!(db.pending_change_count().unwrap(), 1);
        assert!(db.last_successful_scans().unwrap().is_empty());
    }

    #[test]
    fn a_database_from_a_newer_build_is_refused() {
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch(
            "create table tw_migrations (version integer primary key, applied_at integer not null default 0);
             insert into tw_migrations (version) values (99);",
        )
        .expect("seed");
        match migrate(&conn) {
            Err(StoreError::UnsupportedSchema(99)) => {}
            other => panic!("expected UnsupportedSchema(99), got {other:?}"),
        }
    }

    #[test]
    fn concurrent_openers_recheck_each_migration_after_taking_the_writer_lock() {
        use std::sync::{Arc, Barrier};
        use std::time::Duration;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "tokenwhor-migration-race-{}-{nonce}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let barrier = Arc::new(Barrier::new(2));
        let mut joins = Vec::new();
        for _ in 0..2 {
            let path = path.clone();
            let barrier = barrier.clone();
            joins.push(std::thread::spawn(move || {
                let conn = Connection::open(&path).unwrap();
                conn.busy_timeout(Duration::from_secs(2)).unwrap();
                barrier.wait();
                migrate(&conn).unwrap()
            }));
        }
        let results: Vec<Vec<i64>> = joins.into_iter().map(|j| j.join().unwrap()).collect();
        let conn = Connection::open(&path).unwrap();
        let versions: Vec<i64> = {
            let mut stmt = conn
                .prepare("select version from tw_migrations order by version")
                .unwrap();
            stmt.query_map([], |row| row.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        assert_eq!(versions, vec![1, 2, 3]);
        assert_eq!(
            results.iter().flatten().copied().collect::<Vec<_>>().len(),
            3
        );
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}
