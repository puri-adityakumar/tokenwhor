//! Import, backup, summary and migration behavior on temp dirs — the
//! `sync`-side half of the store. Ports the TS `commands/import.ts` flows
//! (`legacy history.sqlite` and backup `.json`, source kept untouched,
//! importing twice never lowers a count) plus `lib/backup.ts` (atomic write,
//! parse validation) and the `device_summaries` single-row equivalent.

mod common;

use common::TempDir;
use rusqlite::{Connection, params};
use tokenwhor_core::summary::summarize;
use tokenwhor_core::testing::{r, s};
use tokenwhor_core::types::{
    AccountRef, AccountSource, HarnessId, QuotaSnapshot, QuotaSource, QuotaUnit, SessionUsage,
};
use tokenwhor_store::{
    BackupFile, HistoryDb, ImportOutcome, StoreError, backup_path, data_dir, import_into,
    parse_backup, read_backup_file, write_backup,
};

fn acct(name: &str) -> AccountRef {
    AccountRef {
        id: format!("acct:{name}"),
        source: AccountSource::Recorded,
    }
}

fn quota_at(observed_at: i64, used: f64) -> QuotaSnapshot {
    QuotaSnapshot {
        harness: HarnessId::new("codex"),
        provider: Some("openai".to_string()),
        account: Some(acct("a")),
        scope: "weekly".to_string(),
        unit: QuotaUnit::Percent,
        used: Some(used),
        limit: Some(100.0),
        remaining: Some(100.0 - used),
        resets_at: Some(observed_at + 86_400_000),
        observed_at,
        source: QuotaSource::Recorded,
    }
}

/// A legacy `history.sqlite` exactly as the TS `lib/history.ts` schema wrote
/// it (`user_version = 1`, no version table).
fn legacy_db(path: &std::path::Path, rows: &[(&str, &str, SessionUsage, i64)]) -> Connection {
    let db = Connection::open(path).expect("legacy open");
    db.execute_batch(
        "create table sessions (
           harness TEXT NOT NULL, session_key TEXT NOT NULL, data TEXT NOT NULL,
           observed_at INTEGER NOT NULL, primary key (harness, session_key)
         );
         create table quotas (
           quota_key TEXT PRIMARY KEY, harness TEXT NOT NULL, data TEXT NOT NULL,
           observed_at INTEGER NOT NULL
         );
         pragma user_version = 1;",
    )
    .expect("legacy schema");
    for (harness, key, session, observed_at) in rows {
        db.execute(
            "insert into sessions values (?1, ?2, ?3, ?4)",
            params![
                harness,
                key,
                serde_json::to_string(session).unwrap(),
                observed_at
            ],
        )
        .expect("legacy session row");
    }
    db
}

fn total_input(outcome: &ImportOutcome) -> i64 {
    outcome
        .merged
        .iter()
        .flat_map(|h| h.sessions.iter())
        .map(|s| s.tokens.input)
        .sum()
}

#[test]
fn importing_a_legacy_sqlite_copies_every_harness_and_leaves_the_source_untouched() {
    let source_dir = TempDir::new("legacy-source");
    let source_path = source_dir.path().join("history.sqlite");
    let mut one = s(100);
    one.id = "one".to_string();
    let mut two = s(200);
    two.id = "two".to_string();
    two.account = Some(acct("a"));
    let mut other = s(300);
    other.id = "one".to_string();
    {
        let db = legacy_db(
            &source_path,
            &[
                ("codex", "k1", one.clone(), 1_111),
                ("codex", "k2", two.clone(), 1_111),
                ("amp", "k3", other.clone(), 2_222),
            ],
        );
        db.execute(
            "insert into quotas values (?1, ?2, ?3, ?4)",
            params![
                "[\"codex\",\"openai\",null,\"weekly\",\"percent\"]",
                "codex",
                serde_json::to_string(&quota_at(1_111, 10.0)).unwrap(),
                1_111
            ],
        )
        .expect("legacy quota row");
    }
    let source_bytes = std::fs::read(&source_path).expect("source exists");

    let store_dir = TempDir::new("legacy-target");
    let db = HistoryDb::open(&store_dir.path().join("history-v2.sqlite")).expect("open");
    let outcome = import_into(&db, &source_path).expect("import");
    assert_eq!(outcome.source_sessions, 3);
    assert_eq!(outcome.merged.len(), 2, "two harnesses: codex and amp");
    assert_eq!(total_input(&outcome), 600);

    let state = db.read_all_state().expect("state");
    assert_eq!(state.len(), 2);
    let codex = state.get("codex").expect("codex present");
    assert_eq!(codex.sessions.len(), 2);
    assert_eq!(
        codex.quotas.len(),
        1,
        "the quota row rode along with its harness"
    );

    // Own database only: the source file is byte-for-byte unchanged.
    assert_eq!(
        std::fs::read(&source_path).expect("source still there"),
        source_bytes,
        "the source database must never be modified"
    );
}

#[test]
fn importing_twice_never_lowers_or_inflates_a_count() {
    let source_dir = TempDir::new("legacy-twice");
    let source_path = source_dir.path().join("history.sqlite");
    let mut one = s(100);
    one.id = "one".to_string();
    let _ = legacy_db(&source_path, &[("codex", "k1", one.clone(), 1_111)]);

    let store_dir = TempDir::new("legacy-twice-target");
    let db = HistoryDb::open(&store_dir.path().join("history-v2.sqlite")).expect("open");
    let first = import_into(&db, &source_path).expect("first import");
    let second = import_into(&db, &source_path).expect("second import");

    assert_eq!(total_input(&first), 100);
    assert_eq!(
        total_input(&second),
        100,
        "re-importing the same file must not double-count"
    );
    assert_eq!(db.read_state("codex").expect("state").sessions.len(), 1);
}

#[test]
fn importing_older_history_over_newer_data_never_lowers_a_count() {
    let source_dir = TempDir::new("legacy-older");
    let source_path = source_dir.path().join("history.sqlite");
    let mut one = s(100);
    one.id = "one".to_string();
    let _ = legacy_db(&source_path, &[("codex", "k1", one.clone(), 1_111)]);

    let store_dir = TempDir::new("legacy-older-target");
    let db = HistoryDb::open(&store_dir.path().join("history-v2.sqlite")).expect("open");
    // A newer observation of the SAME session (same id, no account) already
    // at 200 tokens.
    let mut bigger = s(200);
    bigger.id = "one".to_string();
    let merged = db.merge(r(vec![bigger], "codex"), true).expect("seed");
    assert!(merged.coverage.as_ref().expect("coverage").scanned_at >= 1_111);

    let outcome = import_into(&db, &source_path).expect("import");
    assert_eq!(total_input(&outcome), 200, "the higher observation wins");
    let state = db.read_state("codex").expect("state");
    let row = state.sessions.values().next().expect("row");
    assert_eq!(row.session.tokens.input, 200);
}

#[test]
fn a_missing_source_is_reported_not_panicked() {
    let dir = TempDir::new("import-missing");
    let db = HistoryDb::open(&dir.path().join("history-v2.sqlite")).expect("open");
    let missing = dir.path().join("nope.sqlite");
    match import_into(&db, &missing) {
        Err(StoreError::MissingSource(path)) => assert_eq!(path, missing),
        other => panic!("expected MissingSource, got {other:?}"),
    }
    assert!(matches!(
        StoreError::MissingSource(missing.clone()).to_string(),
        message if message.contains("nothing to import at")
    ));
}

#[test]
fn a_source_that_holds_no_history_is_not_an_error() {
    let source_dir = TempDir::new("legacy-empty");
    let source_path = source_dir.path().join("history.sqlite");
    drop(legacy_db(&source_path, &[]));

    let store_dir = TempDir::new("legacy-empty-target");
    let db = HistoryDb::open(&store_dir.path().join("history-v2.sqlite")).expect("open");
    let outcome = import_into(&db, &source_path).expect("empty import is Ok");
    assert!(outcome.merged.is_empty());
    assert_eq!(outcome.source_sessions, 0);
}

#[test]
fn a_not_a_backup_json_file_is_rejected() {
    let dir = TempDir::new("backup-bad");
    let db = HistoryDb::open(&dir.path().join("history-v2.sqlite")).expect("open");
    for bad in [
        r#"{"version":2,"deviceId":"tw_x","harnesses":{}}"#,
        r#"{"version":1,"harnesses":{}}"#,
        r#"{"version":1,"deviceId":"tw_x","harnesses":null}"#,
        r#"not json at all"#,
    ] {
        let path = dir.path().join("bad.json");
        std::fs::write(&path, bad).expect("write");
        assert!(
            matches!(
                import_into(&db, &path),
                Err(StoreError::NotABackup) | Err(StoreError::Json(_))
            ),
            "expected a parse rejection for {bad}"
        );
    }
}

fn seeded_backup(dir: &TempDir) -> (HistoryDb, BackupFile) {
    let db = HistoryDb::open(&dir.path().join("history-v2.sqlite")).expect("open");
    let mut one = s(100);
    one.id = "one".to_string();
    let mut two = s(50);
    two.id = "two".to_string();
    two.harness = HarnessId::new("amp");
    db.merge(r(vec![one], "codex"), true).expect("codex");
    db.merge(r(vec![two], "amp"), true).expect("amp");
    let backup = db
        .export_backup("2026-10-26T12:00:00.000Z".to_string())
        .expect("export");
    (db, backup)
}

#[test]
fn a_backup_round_trips_through_disk_into_a_fresh_store() {
    let dir = TempDir::new("backup-roundtrip");
    let (db, backup) = seeded_backup(&dir);

    let target = dir.path().join("backup").join("local.json");
    let mut previous_backup = backup.clone();
    previous_backup.exported_at = "2026-10-25T12:00:00.000Z".into();
    write_backup(&previous_backup, &target).expect("write an existing backup to replace");
    let written = write_backup(&backup, &target).expect("replace the backup");
    assert_eq!(written, target);
    assert!(target.exists(), "the rename landed");
    assert!(
        !dir.path().join("backup").read_dir().expect("dir").any(|e| {
            e.expect("entry")
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }),
        "no temp file left behind"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&target)
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "a backup is private");
    }

    // What went to disk parses back to the same document...
    let contents = std::fs::read_to_string(&target).expect("read");
    assert_eq!(parse_backup(&contents).expect("parse"), backup);

    // ...and re-imports into a FRESH store as exactly the stored state.
    let other_dir = TempDir::new("backup-restore");
    let fresh = HistoryDb::open(&other_dir.path().join("history-v2.sqlite")).expect("open");
    let outcome = import_into(&fresh, &target).expect("import");
    assert_eq!(outcome.source_sessions, 2);
    assert_eq!(
        fresh.read_all_state().expect("state"),
        db.read_all_state().expect("state"),
        "the backup restored every row"
    );
}

#[test]
fn a_ts_tool_backup_with_a_real_device_id_imports() {
    let dir = TempDir::new("backup-ts");
    let (_, backup) = seeded_backup(&dir);
    let mut ts_style = backup;
    ts_style.device_id = "tw_mbp".to_string();
    let path = dir.path().join("from-ts.json");
    std::fs::write(&path, serde_json::to_string(&ts_style).expect("json")).expect("write");

    let store_dir = TempDir::new("backup-ts-target");
    let db = HistoryDb::open(&store_dir.path().join("history-v2.sqlite")).expect("open");
    let outcome = import_into(&db, &path).expect("import");
    assert_eq!(outcome.source_sessions, 2);
    assert_eq!(total_input(&outcome), 150);
}

#[test]
fn backup_reader_takes_the_newest_observed_at_per_harness() {
    let dir = TempDir::new("backup-at");
    let (_, backup) = seeded_backup(&dir);
    let path = dir.path().join("b.json");
    std::fs::write(&path, serde_json::to_string(&backup).expect("json")).expect("write");
    let rows = read_backup_file(&path).expect("read");
    let codex = rows.get("codex").expect("codex");
    assert!(codex.at > 0, "observedAt from the session rows");
    assert_eq!(codex.sessions.len(), 1);
    assert_eq!(codex.quotas.len(), 0);
}

#[test]
fn the_totals_summary_round_trips() {
    let dir = TempDir::new("summary");
    let db = HistoryDb::open(&dir.path().join("history-v2.sqlite")).expect("open");
    assert_eq!(db.read_summary().expect("read"), None, "no summary yet");

    let results = vec![r(vec![s(100), s(50)], "codex")];
    let summary = summarize(&results, 1_780_000_000_000);
    db.write_summary(&summary).expect("write");
    let stored = db.read_summary().expect("read").expect("present");
    assert_eq!(stored.summary, summary);
    assert!(stored.updated_at > 0, "sync time recorded");

    // A second write replaces, not duplicates (single row, id = 1).
    db.write_summary(&summary).expect("write again");
    assert_eq!(
        db.read_summary().expect("read").expect("present").summary,
        summary
    );
}

#[test]
fn opening_creates_a_private_database_and_applying_migrations_twice_does_nothing() {
    let dir = TempDir::new("open");
    let nested = dir.path().join("deep").join("tokenwhor-rs");
    let path = nested.join("history-v2.sqlite");

    let db = HistoryDb::open(&path).expect("open");
    db.merge(r(vec![s(100)], "codex"), true).expect("merge");
    db.close().expect("close");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = std::fs::metadata(&nested)
            .expect("dir")
            .permissions()
            .mode();
        assert_eq!(dir_mode & 0o777, 0o700, "the data directory is private");
        let file_mode = std::fs::metadata(&path).expect("file").permissions().mode();
        assert_eq!(file_mode & 0o777, 0o600, "the database is private");
    }

    // Reopening applies nothing new and keeps the data.
    let conn = Connection::open(&path).expect("raw open");
    assert!(
        tokenwhor_store::migrate::migrate(&conn)
            .expect("migrate")
            .is_empty()
    );
    drop(conn);
    let again = HistoryDb::open(&path).expect("reopen");
    assert_eq!(again.read_state("codex").expect("state").sessions.len(), 1);
}

#[test]
fn open_if_present_distinguishes_missing_from_existing() {
    let dir = TempDir::new("if-present");
    let path = dir.path().join("history-v2.sqlite");
    assert!(HistoryDb::open_if_present(&path).expect("check").is_none());

    drop(HistoryDb::open(&path).expect("create"));
    assert!(HistoryDb::open_if_present(&path).expect("check").is_some());
}

#[test]
fn a_database_from_a_newer_build_refuses_to_open() {
    let dir = TempDir::new("future");
    let path = dir.path().join("history-v2.sqlite");
    let conn = Connection::open(&path).expect("open");
    conn.execute_batch(
        "create table tw_migrations (version integer primary key, applied_at integer not null default 0);
         insert into tw_migrations (version) values (99);",
    )
    .expect("seed");
    drop(conn);

    match HistoryDb::open(&path) {
        Err(StoreError::UnsupportedSchema(99)) => {}
        Err(other) => panic!("expected UnsupportedSchema(99), got {other}"),
        Ok(_) => panic!("a newer database must refuse to open"),
    }
}

/// The plan's data dir: `~/Library/Application Support/tokenwhor-rs` on
/// macOS. Skipped when the env override is set (a developer machine).
#[test]
fn the_data_dir_is_the_platform_application_support_dir() {
    if std::env::var_os("TOKENWHOR_DATA_DIR").is_some() {
        return;
    }
    let dir = data_dir();
    #[cfg(target_os = "macos")]
    assert!(dir.ends_with(std::path::Path::new(
        "Library/Application Support/tokenwhor-rs"
    )));
    #[cfg(not(target_os = "macos"))]
    assert!(dir.ends_with(std::path::Path::new("tokenwhor-rs")));
    assert!(
        backup_path().starts_with(&dir),
        "the backup lives under the data dir"
    );
    assert!(
        tokenwhor_store::history_db_path().starts_with(&dir),
        "the history db lives under the data dir"
    );
    assert!(
        tokenwhor_store::legacy_history_path()
            .file_name()
            .is_some_and(|n| n == "history.sqlite"),
        "the legacy import default keeps the TS file name"
    );
}
