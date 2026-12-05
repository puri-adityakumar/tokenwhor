//! The retention-rule suite, ported from the TS repo's
//! `apps/cli/tests/history-store.test.ts` + `fixtures/scenarios.ts`: every
//! history store applies the SAME rules, so the SQLite store is checked
//! step-by-step against the in-memory reference (`MemoryHistory`) for every
//! scenario the TS repo has, plus the two rules this phase is named after:
//! a lower counter retains the previous observation, and a model switch
//! lands the between-scan delta on "unknown".

mod common;

use common::TempDir;
use rusqlite::Connection;
use tokenwhor_core::history_merge::{StoredState, empty_state};
use tokenwhor_core::summary::summarize;
use tokenwhor_core::testing::{r, r_with, s};
use tokenwhor_core::types::{
    AccountRef, AccountSource, CostSource, CoverageStatus, HarnessResult, ModelBasis, ModelUsage,
    QuotaSnapshot, QuotaSource, QuotaUnit, SessionUsage, TokenBreakdown,
};
use tokenwhor_store::{HistoryDb, MemoryHistory, StoreError, data_dir};

#[test]
fn last_successful_scans_survive_failure_and_reopen() {
    let dir = TempDir::new("scan-health");
    let path = dir.path().join("history.sqlite");
    let codex = "codex".into();
    let claude = "claude".into();
    let scan = |mut result: HarnessResult, status, scanned_at| {
        let coverage = result.coverage.as_mut().unwrap();
        coverage.status = status;
        coverage.scanned_at = scanned_at;
        result
    };
    {
        let db = HistoryDb::open(&path).unwrap();
        db.merge_all(
            vec![
                scan(r(vec![s(100)], "codex"), CoverageStatus::Ok, 1000),
                scan(r(vec![], "claude"), CoverageStatus::Empty, 1100),
            ],
            true,
        )
        .unwrap();
        for (status, at) in [
            (CoverageStatus::Missing, 1200),
            (CoverageStatus::Partial, 1300),
            (CoverageStatus::Error, 1400),
            (CoverageStatus::Timeout, 1500),
            (CoverageStatus::Empty, 900),
        ] {
            db.merge(scan(r(vec![], "codex"), status, at), true)
                .unwrap();
            assert_eq!(db.last_successful_scans().unwrap().get(&codex), Some(&1000));
        }
        db.merge(scan(r(vec![], "codex"), CoverageStatus::Empty, 1600), false)
            .unwrap();
    }
    let db = HistoryDb::open(&path).unwrap();
    let scans = db.last_successful_scans().unwrap();
    assert_eq!(scans.get(&codex), Some(&1000));
    assert_eq!(scans.get(&claude), Some(&1100));
    db.merge(scan(r(vec![], "codex"), CoverageStatus::Empty, 1700), true)
        .unwrap();
    assert_eq!(db.last_successful_scans().unwrap().get(&codex), Some(&1700));
}

// The TS `account()` fixture hashes the name through the harnesses crate's
// attribution; for retention semantics only IDENTITY (equality) matters, so
// the store suite uses a stable stand-in.
fn account(name: &str) -> AccountRef {
    AccountRef {
        id: format!("acct:{name}"),
        source: AccountSource::Recorded,
    }
}

fn t(input: i64) -> TokenBreakdown {
    TokenBreakdown {
        input,
        ..TokenBreakdown::default()
    }
}

/// `S(input, options)`: the core builder plus the TS option overrides.
fn sess(input: i64, tweak: impl FnOnce(&mut SessionUsage)) -> SessionUsage {
    let mut session = s(input);
    tweak(&mut session);
    session
}

fn part(n: i64, identity: &AccountRef) -> ModelUsage {
    ModelUsage {
        model: "m".to_string(),
        provider: Some("gmi".to_string()),
        account: Some(identity.clone()),
        tokens: t(n),
        cost_usd: None,
        cost_source: CostSource::Unknown,
        api_calls: None,
    }
}

fn bare_part(model: &str, provider: &str, n: i64) -> ModelUsage {
    ModelUsage {
        model: model.to_string(),
        provider: Some(provider.to_string()),
        account: None,
        tokens: t(n),
        cost_usd: None,
        cost_source: CostSource::Unknown,
        api_calls: None,
    }
}

fn quota(used: f64, observed_at: i64, scope: &str) -> QuotaSnapshot {
    QuotaSnapshot {
        harness: tokenwhor_core::types::HarnessId::new("codex"),
        provider: Some("openai".to_string()),
        account: Some(account("a")),
        scope: scope.to_string(),
        unit: QuotaUnit::Percent,
        used: Some(used),
        limit: Some(100.0),
        remaining: Some(100.0 - used),
        resets_at: Some(observed_at + 86_400_000),
        observed_at,
        source: QuotaSource::Recorded,
    }
}

/// Every scenario in the TS `scenarios.ts`, in the same order, same shapes.
fn scenarios() -> Vec<(&'static str, Vec<HarnessResult>)> {
    let a = account("a");
    let b = account("b");
    let c = account("c");
    vec![
        (
            "rescan and growth",
            vec![
                r(vec![s(100)], "codex"),
                r(vec![s(100)], "codex"),
                r(vec![s(150)], "codex"),
            ],
        ),
        (
            "source removal retains",
            vec![
                r(vec![s(100)], "codex"),
                r_with(vec![], "codex", |h| h.installed = false),
            ],
        ),
        (
            "failed scan retains",
            vec![
                r(vec![s(100)], "codex"),
                r_with(vec![], "codex", |h| {
                    h.error = Some("Synthetic read failure".to_string())
                }),
            ],
        ),
        (
            "partial scan retains vanished sessions",
            vec![
                r(
                    vec![
                        sess(100, |x| x.id = "one".to_string()),
                        sess(200, |x| x.id = "two".to_string()),
                    ],
                    "codex",
                ),
                r_with(
                    vec![sess(110, |x| x.id = "one".to_string())],
                    "codex",
                    |h| h.error = Some("Partial read".to_string()),
                ),
            ],
        ),
        (
            "counter regression",
            vec![r(vec![s(100)], "codex"), r(vec![s(5)], "codex")],
        ),
        (
            "accounts and harnesses stay apart",
            vec![
                r(
                    vec![
                        sess(100, |x| x.account = Some(a.clone())),
                        sess(200, |x| x.account = Some(b.clone())),
                    ],
                    "codex",
                ),
                r(
                    vec![sess(300, |x| {
                        x.harness = tokenwhor_core::types::HarnessId::new("droid")
                    })],
                    "droid",
                ),
                r(vec![], "codex"),
                r(vec![], "droid"),
            ],
        ),
        (
            "unknown identity is enriched",
            vec![
                r(vec![s(100)], "codex"),
                r(vec![sess(100, |x| x.account = Some(a.clone()))], "codex"),
            ],
        ),
        (
            "duplicates in one scan",
            vec![r(vec![s(100), s(100)], "codex")],
        ),
        (
            "older duplicate file",
            vec![r(vec![s(100)], "codex"), r(vec![s(5), s(120)], "codex")],
        ),
        (
            "snapshot setting change",
            vec![
                r(
                    vec![sess(100, |x| x.model_basis = Some(ModelBasis::Snapshot))],
                    "codex",
                ),
                r(
                    vec![sess(150, |x| {
                        x.model_basis = Some(ModelBasis::Snapshot);
                        x.model = "different".to_string();
                        x.models = vec![bare_part("different", "openai", 150)];
                    })],
                    "codex",
                ),
            ],
        ),
        (
            "one account grows to two",
            vec![
                r(
                    vec![sess(100, |x| {
                        x.account = Some(a.clone());
                        x.models = vec![part(100, &a)];
                    })],
                    "codex",
                ),
                r(
                    vec![sess(150, |x| {
                        x.models = vec![part(100, &a), part(50, &b)];
                    })],
                    "codex",
                ),
                r(
                    vec![sess(150, |x| {
                        x.models = vec![part(100, &a), part(50, &b)];
                    })],
                    "codex",
                ),
                r(
                    vec![sess(120, |x| {
                        x.account = Some(a.clone());
                        x.models = vec![part(120, &a)];
                    })],
                    "codex",
                ),
            ],
        ),
        (
            "enrichment keeps account split",
            vec![
                r(
                    vec![sess(150, |x| {
                        x.models = vec![part(100, &a), part(50, &b)];
                    })],
                    "codex",
                ),
                r(
                    vec![sess(200, |x| {
                        x.account = Some(a.clone());
                        x.models = vec![part(200, &a)];
                    })],
                    "codex",
                ),
            ],
        ),
        (
            "account regression in a mixed log",
            vec![
                r(
                    vec![sess(100, |x| {
                        x.account = Some(a.clone());
                        x.models = vec![part(100, &a)];
                    })],
                    "codex",
                ),
                r(
                    vec![sess(150, |x| {
                        x.models = vec![part(80, &a), part(70, &b)];
                    })],
                    "codex",
                ),
            ],
        ),
        (
            "truncated log keeps missing parts",
            vec![
                r(
                    vec![sess(300, |x| {
                        x.models = vec![part(150, &a), part(100, &b), part(50, &c)];
                    })],
                    "codex",
                ),
                r(
                    vec![sess(350, |x| {
                        x.models = vec![part(150, &a), part(200, &b)];
                    })],
                    "codex",
                ),
            ],
        ),
        (
            "quotas keep the newest observation",
            vec![
                r_with(vec![s(100)], "codex", |h| {
                    h.quotas = Some(vec![quota(10.0, 1_000, "weekly")])
                }),
                r_with(vec![s(100)], "codex", |h| {
                    h.quotas = Some(vec![quota(5.0, 500, "weekly")])
                }),
                r_with(vec![s(100)], "codex", |h| {
                    h.quotas = Some(vec![
                        quota(40.0, 2_000, "weekly"),
                        quota(7.0, 2_000, "daily"),
                    ])
                }),
            ],
        ),
    ]
}

/// The TS suite's "memory matches sqlite: <name>": scan by scan, the SQLite
/// store and the in-memory store must produce identical results — and when
/// the scenario ends, identical stored state per harness.
#[test]
fn sqlite_matches_memory_for_every_scenario() {
    for (name, scans) in scenarios() {
        let dir = TempDir::new("scenario");
        let db = HistoryDb::open(&dir.path().join("history-v2.sqlite")).expect("open");
        let mut memory = MemoryHistory::new();
        let mut harnesses: Vec<String> = Vec::new();
        for scan in scans {
            if !harnesses.contains(&scan.id.as_str().to_string()) {
                harnesses.push(scan.id.as_str().to_string());
            }
            let via_sqlite = db.merge(scan.clone(), true).expect("sqlite merge");
            let via_memory = memory.merge(scan, true);
            assert_eq!(via_sqlite, via_memory, "scenario '{name}' diverged");
        }
        for harness in &harnesses {
            assert_eq!(
                db.read_state(harness).expect("read"),
                memory.state(harness),
                "scenario '{name}' left different stored state for {harness}"
            );
        }
    }
}

/// Task P3, rule 1: a LOWER counter retains the previous observation. The
/// stored row is not rewritten (its observed_at stays), the merged view keeps
/// the higher tokens, and coverage degrades to `partial` with the regression
/// message.
#[test]
fn a_lower_counter_retains_the_previous_observation() {
    let dir = TempDir::new("regression");
    let db = HistoryDb::open(&dir.path().join("history-v2.sqlite")).expect("open");

    db.merge(r(vec![s(100)], "codex"), true)
        .expect("first merge");
    let after_first = db.read_state("codex").expect("state");
    let (key, row) = after_first
        .sessions
        .iter()
        .next()
        .map(|(k, r)| (k.clone(), r.clone()))
        .expect("one row");
    assert_eq!(row.session.tokens.input, 100);

    let merged = db
        .merge(r(vec![s(5)], "codex"), true)
        .expect("second merge");
    assert_eq!(merged.sessions.len(), 1, "the session is still shown");
    assert_eq!(
        merged.sessions[0].tokens.input, 100,
        "the lower reading must not shrink the total"
    );
    assert_eq!(
        merged.coverage.as_ref().expect("coverage").status,
        CoverageStatus::Partial
    );
    assert_eq!(
        merged.error.as_deref(),
        Some("Session counters regressed; retained last observed usage")
    );

    // The persisted row was left exactly as the first observation wrote it.
    let after_second = db.read_state("codex").expect("state");
    assert_eq!(
        after_second
            .sessions
            .get(key.as_str())
            .expect("row kept")
            .observed_at,
        row.observed_at,
        "a regressed reading must not rewrite the stored row"
    );
    assert_eq!(
        after_second
            .sessions
            .get(key.as_str())
            .expect("row kept")
            .session
            .tokens
            .input,
        100
    );
}

/// Task P3, rule 2: unknown attribution on model switch. Observing a changed
/// SNAPSHOT setting must not rewrite previously observed attribution — the
/// between-scan delta lands on an "unknown" part and the session is flagged
/// `modelBasis: unknown`.
#[test]
fn a_model_switch_lands_the_delta_on_unknown_attribution() {
    let dir = TempDir::new("model-switch");
    let db = HistoryDb::open(&dir.path().join("history-v2.sqlite")).expect("open");

    db.merge(
        r(
            vec![sess(100, |x| x.model_basis = Some(ModelBasis::Snapshot))],
            "codex",
        ),
        true,
    )
    .expect("first merge");

    let merged = db
        .merge(
            r(
                vec![sess(150, |x| {
                    x.model_basis = Some(ModelBasis::Snapshot);
                    x.model = "different".to_string();
                    x.models = vec![bare_part("different", "openai", 150)];
                })],
                "codex",
            ),
            true,
        )
        .expect("second merge");

    let session = &merged.sessions[0];
    assert_eq!(
        session.model, "m",
        "the previously observed model stays primary"
    );
    assert_eq!(session.model_basis, Some(ModelBasis::Unknown));
    assert_eq!(session.models.len(), 2);
    assert_eq!(session.models[0].model, "m");
    assert_eq!(session.models[0].tokens.input, 100);
    assert_eq!(
        session.models[1].model, "unknown",
        "the delta lands on unknown"
    );
    assert_eq!(session.models[1].tokens.input, 50);
    assert_eq!(session.cost_source, CostSource::Unknown);

    // ...and that attribution is what gets persisted.
    let state = db.read_state("codex").expect("state");
    let row = state.sessions.values().next().expect("row");
    assert_eq!(row.session.models.len(), 2);
    assert_eq!(row.session.models[1].model, "unknown");
}

/// `write: false` returns the merged view without saving it — how read-only
/// surfaces stay read-only (TS `mergeAll` options).
#[test]
fn a_read_only_merge_returns_the_view_without_persisting() {
    let dir = TempDir::new("readonly");
    let db = HistoryDb::open(&dir.path().join("history-v2.sqlite")).expect("open");

    db.merge(r(vec![s(100)], "codex"), true).expect("seed");
    let before = db.read_state("codex").expect("state");

    let view = db.merge(r(vec![s(150)], "codex"), false).expect("view");
    assert_eq!(
        view.sessions[0].tokens.input, 150,
        "the view shows the growth"
    );

    let after = db.read_state("codex").expect("state");
    assert_eq!(
        before
            .sessions
            .values()
            .next()
            .expect("row")
            .session
            .tokens
            .input,
        after
            .sessions
            .values()
            .next()
            .expect("row")
            .session
            .tokens
            .input,
        "nothing was persisted"
    );
    assert_eq!(
        before.sessions.values().next().expect("row").observed_at,
        after.sessions.values().next().expect("row").observed_at
    );
}

/// An unknown harness reads as an empty state, not an error (TS
/// `stored.get(r.id) ?? emptyState()`).
#[test]
fn a_harness_with_no_history_reads_empty() {
    let dir = TempDir::new("empty-read");
    let db = HistoryDb::open(&dir.path().join("history-v2.sqlite")).expect("open");
    assert_eq!(db.read_state("codex").expect("read"), empty_state());
    assert!(db.read_all_state().expect("all").is_empty());
}

/// Rows round-trip through the database as JSON, exactly like the TS stores
/// (`JSON.parse(JSON.stringify(x))`); a fresh merge then sees the same
/// session it stored.
#[test]
fn stored_rows_round_trip_through_the_database() {
    let dir = TempDir::new("roundtrip");
    let db = HistoryDb::open(&dir.path().join("history-v2.sqlite")).expect("open");
    db.merge(r(vec![s(100)], "codex"), true).expect("merge");
    let state: StoredState = db.read_state("codex").expect("state");
    let row = state.sessions.values().next().expect("row");
    // The persisted whitelist: no titles, no project paths.
    assert_eq!(row.session.name, "Retained session");
    assert_eq!(row.session.project, "");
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
        tokenwhor_store::history_db_path().starts_with(&dir),
        "the history db lives under the data dir"
    );
}
