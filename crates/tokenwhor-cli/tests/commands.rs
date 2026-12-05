//! Binary-level tests of the subcommands against the LOCAL store (P4):
//! `sync` on a machine with no harness data, `import` from a backup file,
//! `service` argument handling (never installing a real launchd agent).

mod common;

use common::isolated_cli;
use std::path::PathBuf;
use std::process::Command;

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "tokenwhor-cli-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tokenwhor-rs"))
}

/// A one-session qwen backup in the TS `BackupFile` shape.
fn backup_fixture(path: &std::path::Path) {
    let session = serde_json::json!({
        "id": "s1", "harness": "old-qwen-id", "name": "fixture", "project": "/work",
        "model": "gpt-5", "startedAt": 1_700_000_000_000i64, "lastActiveAt": 1_700_000_000_000i64,
        "tokens": { "input": 100, "output": 0, "cacheRead": 0, "cacheWrite": 0, "reasoning": 0 },
        "costUsd": null, "costSource": "unknown",
        "models": [{
            "model": "gpt-5", "provider": "gmi",
            "tokens": { "input": 100, "output": 0, "cacheRead": 0, "cacheWrite": 0, "reasoning": 0 },
            "costUsd": null, "costSource": "unknown"
        }]
    });
    let backup = serde_json::json!({
        "version": 1, "deviceId": "tw_test", "exportedAt": "2026-10-26T00:00:00.000Z",
        "harnesses": { "qwen": {
            "sessions": [["qwen|s1", { "session": session, "observedAt": 1 }]],
            "quotas": [["fixture-quota", {
                "quota": {"harness": "old-qwen-id", "scope": "session", "unit": "tokens", "limit": 200, "observedAt": 1, "source": "recorded"},
                "observedAt": 1
            }]]
        } }
    });
    std::fs::write(path, serde_json::to_string(&backup).unwrap()).unwrap();
}

#[test]
fn import_copies_a_backup_into_the_local_store() {
    let data = TempDir::new("import-data");
    let fixture = data.0.join("backup.json");
    backup_fixture(&fixture);
    let out = bin()
        .env("TOKENWHOR_DATA_DIR", &data.0)
        .arg("import")
        .arg(&fixture)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}{stderr}");
    assert!(
        stdout.starts_with("imported 1 sessions across 1 harnesses (100 tokens) into "),
        "{stdout}"
    );
    assert!(stdout.contains(&format!("source kept untouched: {}", fixture.display())));
    let db = tokenwhor_store::HistoryDb::open(&data.0.join("history-v2.sqlite")).unwrap();
    let saved = db.read_state("qwen").unwrap();
    assert_eq!(saved.sessions[0].session.harness.as_str(), "qwen");
    assert_eq!(saved.quotas[0].quota.harness.as_str(), "qwen");
    // the source is read-only to the import: byte-identical after
    let before = std::fs::read(&fixture).unwrap();
    let _ = bin()
        .env("TOKENWHOR_DATA_DIR", &data.0)
        .arg("import")
        .arg(&fixture)
        .output()
        .unwrap();
    assert_eq!(
        std::fs::read(&fixture).unwrap(),
        before,
        "import never touches the source"
    );
}

#[test]
fn import_names_a_missing_source_and_exits_2() {
    let data = TempDir::new("import-missing");
    let out = bin()
        .env("TOKENWHOR_DATA_DIR", &data.0)
        .arg("import")
        .arg(data.0.join("nope.json"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("tokenwhor: nothing to import at "));
}

#[test]
fn import_rejects_unknown_options_and_extra_paths_without_opening_the_store() {
    let home = TempDir::new("import-arguments");
    let fixture = home.0.join("backup.json");
    backup_fixture(&fixture);
    for args in [
        vec!["--oops"],
        vec![fixture.to_str().unwrap(), "extra.json"],
    ] {
        let out = isolated_cli(&home.0)
            .env("TOKENWHOR_DATA_DIR", &home.0)
            .arg("import")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(!home.0.join("history-v2.sqlite").exists());
    }
}

#[test]
fn reports_use_saved_sources_unless_the_cli_overrides_them() {
    let home = TempDir::new("saved-sources");
    std::fs::write(
        home.0.join("profile.json"),
        r#"{"device":"Fixture","sources":[]}"#,
    )
    .unwrap();
    for (args, harness_count) in [(vec![], 0), (vec!["--sources", "qwen"], 1)] {
        let out = isolated_cli(&home.0)
            .env("TOKENWHOR_DATA_DIR", &home.0)
            .args(["--json", "--no-history"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(json["harnesses"].as_array().unwrap().len(), harness_count);
    }
}

#[test]
fn sync_scans_writes_the_summary_and_a_backup() {
    // A fake $HOME with no harness data at all: every collector answers
    // uninstalled, the merge is empty, and sync still publishes.
    let home = TempDir::new("sync-home");
    let data = TempDir::new("sync-data");
    let out = isolated_cli(&home.0)
        .env("TOKENWHOR_DATA_DIR", &data.0)
        .arg("sync")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}{stderr}");
    assert!(
        stdout.contains("synced 0 sessions, 0 harnesses, 0 tokens to "),
        "{stdout}"
    );
    assert!(stdout.contains("backup: "), "{stdout}");
    assert!(data.0.join("history-v2.sqlite").exists());
    assert!(data.0.join("backup/local.json").exists());
}

#[test]
fn sync_refuses_a_partial_sources_filter() {
    let out = bin().arg("sync").arg("--sources=qwen").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "tokenwhor: sync uses saved source settings and includes all retained history\n"
    );
}

#[test]
fn sync_scans_the_saved_sources_and_summarizes_history_from_disabled_agents() {
    let home = TempDir::new("sync-saved-sources");
    let data = TempDir::new("sync-saved-history");
    let fixture = data.0.join("import.json");
    backup_fixture(&fixture);
    let command = || {
        let mut command = isolated_cli(&home.0);
        command.env("TOKENWHOR_DATA_DIR", &data.0);
        command
    };
    assert!(
        command()
            .arg("import")
            .arg(&fixture)
            .output()
            .unwrap()
            .status
            .success()
    );

    let codex = home.0.join(".codex/sessions");
    std::fs::create_dir_all(&codex).unwrap();
    let logs: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/source-files.json")).unwrap();
    let lines = logs["jsonl"][".codex/sessions/s.jsonl"]
        .as_array()
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(codex.join("s.jsonl"), lines).unwrap();

    let db = tokenwhor_store::HistoryDb::open(&data.0.join("history-v2.sqlite")).unwrap();
    for (sources, expected) in [(vec![], 1), (vec!["codex"], 2), (vec![], 2)] {
        let profile = serde_json::json!({"device":"Fixture","sources":sources});
        std::fs::write(data.0.join("profile.json"), profile.to_string()).unwrap();
        let output = command().args(["sync", "--offline"]).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let saved = db.read_summary().unwrap().unwrap().summary;
        assert_eq!(saved.sessions, expected);
        assert_eq!(saved.tokens, i64::try_from(expected).unwrap() * 100);
        let backup = tokenwhor_store::read_backup_file(&data.0.join("backup/local.json")).unwrap();
        assert_eq!(
            backup
                .values()
                .map(|state| state.sessions.len())
                .sum::<usize>(),
            saved.sessions
        );
        assert_eq!(backup["qwen"].quotas.len(), 1);
    }
}

#[test]
fn cloud_enroll_keeps_the_previous_credentials_when_cache_reset_fails() {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        time::Duration,
    };

    let home = TempDir::new("failed-reset-home");
    let data = TempDir::new("failed-reset-data");
    let path = data.0.join("history-v2.sqlite");
    let db = tokenwhor_store::HistoryDb::open(&path).unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TABLE sync_devices")
        .unwrap();
    std::fs::write(
        data.0.join("profile.json"),
        r#"{"device":"Fixture","sources":[]}"#,
    )
    .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let old_config = tokenwhor_sync::client::CloudConfig {
        url: format!("http://{}", listener.local_addr().unwrap()),
        token: "old-test-token".into(),
        device_id: db.device_id().unwrap(),
    };
    tokenwhor_sync::client::save_config(&data.0, &old_config).unwrap();
    let response = serde_json::json!({
        "protocolVersion": 1,
        "device": {"id": old_config.device_id, "name": "Fixture", "revoked": false},
        "token": "new-test-token"
    })
    .to_string();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(&mut stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("POST /v1/enroll "));
        while line != "\r\n" {
            line.clear();
            assert!(reader.read_line(&mut line).unwrap() > 0);
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
            response.len()
        )
        .unwrap();
    });
    let result = isolated_cli(&home.0)
        .env("TOKENWHOR_DATA_DIR", &data.0)
        .env("TOKENWHOR_OWNER_TOKEN", "owner-test-token")
        .args([
            "cloud",
            "enroll",
            "--url",
            &old_config.url,
            "--name",
            "Fixture",
        ])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&result.stderr).contains("no such table: sync_devices"));
    assert!(result.status.code() == Some(1));
    assert_eq!(
        tokenwhor_sync::client::load_config(&data.0).unwrap(),
        Some(old_config)
    );
    server.join().unwrap();
}

#[test]
fn service_arguments_match_the_ts_messages() {
    // only argument handling — a real install would touch launchd
    let out = bin()
        .arg("service")
        .arg("install")
        .arg("--every=1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "tokenwhor: --every needs whole minutes, 5 or more\n"
    );
    let out = bin()
        .arg("service")
        .arg("install")
        .arg("--daily=25:00")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "tokenwhor: --daily needs a time like 12:00 (24-hour)\n"
    );
    let out = bin().arg("service").arg("bogus").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    #[cfg(target_os = "macos")]
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("usage: tokenwhor service"));
    #[cfg(all(unix, not(target_os = "macos")))]
    assert!(String::from_utf8_lossy(&out.stdout).contains("add to crontab:"));
    #[cfg(windows)]
    assert!(String::from_utf8_lossy(&out.stdout).contains("Windows Task Scheduler"));
    // Status is read-only and exits 0 for any existing launchd state.
    let home = TempDir::new("service-home");
    let out = isolated_cli(&home.0)
        .arg("service")
        .arg("status")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    #[cfg(target_os = "macos")]
    assert!(
        stdout.starts_with("running\n")
            || stdout.starts_with("installed but not loaded\n")
            || stdout.starts_with("not installed\n"),
        "{stdout}"
    );
    #[cfg(all(unix, not(target_os = "macos")))]
    for line in ["add to crontab:", "@reboot ", "0 12 * * * "] {
        assert!(stdout.contains(line), "{stdout}");
    }
    #[cfg(windows)]
    for line in [
        "Windows Task Scheduler",
        "Add arguments: sync",
        "Trigger: Daily at 12:00",
    ] {
        assert!(stdout.contains(line), "{stdout}");
    }
}

#[test]
fn cloud_commands_are_opt_in_and_reject_owner_tokens_in_argv() {
    let data = TempDir::new("cloud-command-data");
    let status = bin()
        .env("TOKENWHOR_DATA_DIR", &data.0)
        .arg("cloud")
        .arg("status")
        .output()
        .unwrap();
    assert_eq!(status.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&status.stdout), "Cloud: disabled\n");

    let attempted = bin()
        .env("TOKENWHOR_DATA_DIR", &data.0)
        .args([
            "cloud",
            "enroll",
            "--url",
            "https://example.invalid",
            "--token=synthetic-secret",
        ])
        .output()
        .unwrap();
    assert_eq!(attempted.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&attempted.stderr);
    assert!(stderr.contains("TOKENWHOR_OWNER_TOKEN or --owner-token-file"));
    assert!(!stderr.contains("synthetic-secret"));
    assert!(!data.0.join("cloud-device.json").exists());
}

#[test]
fn headless_enrollment_backfills_history_and_saves_only_the_device_token() {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        time::Duration,
    };

    let home = TempDir::new("enroll-home");
    let data = TempDir::new("enroll-data");
    let fixture = data.0.join("backup.json");
    backup_fixture(&fixture);
    let result = bin()
        .env("TOKENWHOR_DATA_DIR", &data.0)
        .arg("import")
        .arg(&fixture)
        .output()
        .unwrap();
    assert!(result.status.success());

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let owner_token = "synthetic-enroll-owner-token";
    let device_token = "synthetic-enroll-device-token";
    let device = serde_json::json!({
        "id": "enrolled-device", "name": "fixture-device", "lastSyncAt": null, "revoked": false
    });
    let server = std::thread::spawn(move || {
        for (path, bearer) in [
            ("POST /v1/enroll", owner_token),
            ("POST /v1/push", device_token),
            ("GET /v1/pull?", device_token),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with(path), "{line}");
            let mut content_length = 0;
            let mut authorized = false;
            let mut enrollment_attempt = None;
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                let (name, value) = line.split_once(':').unwrap();
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.trim().parse().unwrap();
                }
                if name.eq_ignore_ascii_case("authorization") {
                    authorized = value.trim() == format!("Bearer {bearer}");
                }
                if name.eq_ignore_ascii_case(tokenwhor_sync::protocol::ENROLLMENT_ATTEMPT_HEADER) {
                    enrollment_attempt = Some(value.trim().parse::<i64>().unwrap());
                }
            }
            assert!(authorized);
            let mut body = vec![0; content_length];
            reader.read_exact(&mut body).unwrap();
            let response = match path {
                "POST /v1/enroll" => {
                    assert_eq!(enrollment_attempt, Some(1));
                    let enroll: tokenwhor_sync::protocol::EnrollRequest =
                        serde_json::from_slice(&body).unwrap();
                    assert_eq!(enroll.name, "fixture-device");
                    assert!(enroll.installation_id.is_some_and(|id| !id.is_empty()));
                    serde_json::json!({"protocolVersion": 1, "device": device, "token": device_token})
                }
                "POST /v1/push" => {
                    let push: tokenwhor_sync::protocol::PushRequest =
                        serde_json::from_slice(&body).unwrap();
                    assert_eq!(push.changes.len(), 1);
                    let change = &push.changes[0];
                    let snapshot = change.snapshot.as_ref().unwrap();
                    assert_eq!(snapshot.tokens.input, 100);
                    assert_ne!(snapshot.key, "s1");
                    serde_json::json!({
                        "protocolVersion": 1,
                        "acknowledged": [{"key": change.key, "revision": change.revision}]
                    })
                }
                _ => serde_json::json!({
                    "protocolVersion": 1, "cursor": 1, "hasMore": false,
                    "devices": [device], "changes": []
                }),
            };
            let body = response.to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let enrolled = isolated_cli(&home.0)
        .env("TOKENWHOR_DATA_DIR", &data.0)
        .env("TOKENWHOR_OWNER_TOKEN", owner_token)
        .args(["cloud", "enroll", "--url", &url, "--name", "fixture-device"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&enrolled.stdout);
    let stderr = String::from_utf8_lossy(&enrolled.stderr);
    assert!(!stdout.contains(owner_token) && !stderr.contains(owner_token));
    assert!(enrolled.status.success(), "{stdout}{stderr}");
    assert!(stdout.contains("completed initial sync"));
    server.join().unwrap();

    let config = tokenwhor_sync::client::load_config(&data.0)
        .unwrap()
        .unwrap();
    assert_eq!(config.device_id, "enrolled-device");
    assert_eq!(config.token, device_token);
    let db = tokenwhor_store::HistoryDb::open(&data.0.join("history-v2.sqlite")).unwrap();
    assert_eq!(db.read_state("qwen").unwrap().sessions.len(), 1);
    assert!(db.pending_changes(1).unwrap().is_empty());
}

#[test]
fn pairing_code_admin_status_and_filtered_device_commands_work() {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        time::Duration,
    };

    let data = TempDir::new("cloud-admin-data");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let owner_token = "synthetic-owner-token-0123456789abcdef";

    let server = std::thread::spawn(move || {
        let responses = [
            (
                "POST /v1/pairing-codes ",
                r#"{"protocolVersion":1,"id":"code1","code":"K7M9-P2QX-4R8V","createdAt":100,"expiresAt":400}"#,
            ),
            (
                "GET /v1/pairing-codes ",
                r#"{"protocolVersion":1,"codes":[{"id":"code1","createdAt":100,"expiresAt":400}]}"#,
            ),
            (
                "DELETE /v1/pairing-codes/code1 ",
                r#"{"protocolVersion":1,"id":"code1","revoked":true}"#,
            ),
            (
                "GET /v1/status ",
                r#"{"protocolVersion":1,"activeDevices":2,"revokedDevices":1,"totalSessions":15,"lastSyncAt":999,"cursor":42}"#,
            ),
            (
                "GET /v1/devices?status=active ",
                r#"{"protocolVersion":1,"devices":[{"id":"d1","name":"Mac","lastSyncAt":999,"revoked":false,"sessionCount":15}]}"#,
            ),
            (
                "GET /v1/devices/d1 ",
                r#"{"protocolVersion":1,"device":{"id":"d1","name":"Mac","lastSyncAt":999,"revoked":false,"sessionCount":15}}"#,
            ),
        ];
        for (expected_line, body) in responses {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with(expected_line), "unexpected: {line}");
            let mut content_length = 0usize;
            let mut authorized = false;
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                let (name, value) = line.split_once(':').unwrap();
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.trim().parse().unwrap();
                }
                if name.eq_ignore_ascii_case("authorization") {
                    authorized = value.trim() == format!("Bearer {owner_token}");
                }
            }
            assert!(authorized);
            let mut req_body = vec![0u8; content_length];
            reader.read_exact(&mut req_body).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });

    let run = |args: &[&str]| {
        bin()
            .env("TOKENWHOR_DATA_DIR", &data.0)
            .env("TOKENWHOR_OWNER_TOKEN", owner_token)
            .args(args)
            .output()
            .unwrap()
    };

    let created = run(&[
        "cloud",
        "pair-code",
        "create",
        "--url",
        &url,
        "--ttl",
        "300",
    ]);
    let out = String::from_utf8_lossy(&created.stdout);
    assert!(
        created.status.success(),
        "{out}{}",
        String::from_utf8_lossy(&created.stderr)
    );
    assert!(out.contains("Pairing code: K7M9-P2QX-4R8V"), "{out}");
    assert!(!out.contains(owner_token));

    let listed = run(&["cloud", "pair-code", "list", "--url", &url]);
    assert!(listed.status.success());
    assert_eq!(String::from_utf8_lossy(&listed.stdout), "code1\t100\t400\n");

    let revoked = run(&["cloud", "pair-code", "revoke", "code1", "--url", &url]);
    assert!(revoked.status.success());
    assert!(String::from_utf8_lossy(&revoked.stdout).contains("Revoked pairing code code1."));

    let status = run(&["cloud", "status", "--remote", "--url", &url]);
    let status_out = String::from_utf8_lossy(&status.stdout);
    assert!(status.status.success(), "{status_out}");
    assert!(status_out.contains("Active devices: 2"), "{status_out}");
    assert!(status_out.contains("Synced sessions: 15"), "{status_out}");

    let devs = run(&["device", "list", "--status", "active", "--url", &url]);
    assert!(devs.status.success());
    assert_eq!(
        String::from_utf8_lossy(&devs.stdout),
        "d1\tMac\tactive\t15\n"
    );

    let detail = run(&["device", "show", "d1", "--url", &url]);
    let detail_out = String::from_utf8_lossy(&detail.stdout);
    assert!(detail.status.success(), "{detail_out}");
    assert!(detail_out.contains("Sessions: 15"), "{detail_out}");

    // Rejects pairing code passed on argv.
    let bad = bin()
        .env("TOKENWHOR_DATA_DIR", &data.0)
        .args([
            "cloud",
            "enroll",
            "--url",
            &url,
            "--pairing-code=K7M9-P2QX-4R8V",
        ])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("TOKENWHOR_PAIRING_CODE"));

    server.join().unwrap();
}

#[test]
fn enroll_accepts_pairing_code_via_env_without_leaking_it() {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        time::Duration,
    };

    let home = TempDir::new("pair-enroll-home");
    let data = TempDir::new("pair-enroll-data");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let pairing_code = "K7M9-P2QX-4R8V";
    let device_token = "synthetic-paired-device-token-0123456789";
    let device = serde_json::json!({
        "id": "paired-device-id", "name": "paired-laptop", "lastSyncAt": null, "revoked": false
    });

    let server = std::thread::spawn(move || {
        for (path, bearer) in [
            ("POST /v1/enroll", pairing_code),
            ("GET /v1/pull?", device_token),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with(path), "{line}");
            let mut content_length = 0usize;
            let mut authorized = false;
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                let (name, value) = line.split_once(':').unwrap();
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.trim().parse().unwrap();
                }
                if name.eq_ignore_ascii_case("authorization") {
                    authorized = value.trim() == format!("Bearer {bearer}");
                }
            }
            assert!(authorized, "unexpected bearer for {path}");
            let mut body = vec![0; content_length];
            reader.read_exact(&mut body).unwrap();
            let response = if path == "POST /v1/enroll" {
                serde_json::json!({"protocolVersion": 1, "device": device, "token": device_token})
            } else {
                serde_json::json!({"protocolVersion": 1, "cursor": 1, "hasMore": false, "devices": [device], "changes": []})
            };
            let body = response.to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });

    let enrolled = isolated_cli(&home.0)
        .env("TOKENWHOR_DATA_DIR", &data.0)
        .env("TOKENWHOR_PAIRING_CODE", pairing_code)
        .args(["cloud", "enroll", "--url", &url, "--name", "paired-laptop"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&enrolled.stdout);
    let stderr = String::from_utf8_lossy(&enrolled.stderr);
    assert!(enrolled.status.success(), "{stdout}{stderr}");
    assert!(!stdout.contains(pairing_code) && !stderr.contains(pairing_code));
    server.join().unwrap();

    let cfg = tokenwhor_sync::client::load_config(&data.0)
        .unwrap()
        .unwrap();
    assert_eq!(cfg.device_id, "paired-device-id");
    assert_eq!(cfg.token, device_token);
}
