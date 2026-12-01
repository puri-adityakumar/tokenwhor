//! End-to-end tests of the `--collect` subprocess hook against the real
//! `tokenwhor-rs` binary — the wiring the scan's self-exec isolation depends
//! on (TS collector.ts behind scan.ts's Bun.spawn).

use std::process::Command;

use tokenwhor_harnesses::providers::registry::Provider;
use tokenwhor_harnesses::scan::{CollectorCmd, collect_harness_with};

fn bin() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tokenwhor-rs"));
    command.env_clear().env(
        "HOME",
        std::env::temp_dir().join(format!(
            "tokenwhor-absent-collect-home-{}",
            std::process::id()
        )),
    );
    command
}

#[test]
fn unknown_harness_ids_report_an_error_envelope() {
    let out = bin()
        .arg("--collect")
        .arg("definitely-not-a-harness")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap(),
        serde_json::json!({ "error": "Unknown harness" })
    );
}

#[test]
fn a_registered_harness_answers_with_a_valid_envelope() {
    // All 18 harnesses are ported: each answers `{"result": …}` + exit 0
    // whether or not the machine has the database (`installed: false` is
    // still a result — a read failure would ride inside it as `error`), in
    // registry order.
    for id in [
        "codex",
        "opencode",
        "hermes",
        "claude",
        "gemini",
        "cline",
        "commandcode",
        "zcode",
        "zed",
        "pi",
        "amp",
        "crush",
        "goose",
        "qwen",
        "kimi",
        "droid",
        "codebuff",
        "grok",
    ] {
        let out = bin().arg("--collect").arg(id).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{id}");
        let envelope: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            envelope.get("result").is_some(),
            "{id} must carry a result, got {envelope}"
        );
        assert_eq!(envelope["result"]["id"], id);
    }
}

#[test]
#[ignore = "explicit live source test; fixture subprocess path is covered separately"]
fn the_scan_spawns_this_binary_as_the_collector_child() {
    // The production isolation path, driven against the actual binary the
    // way collect_harness does by default (current_exe --collect <id>).
    let provider = Provider::new("zcode", "ZCode", String::new());
    let result = collect_harness_with(
        &provider,
        10_000,
        CollectorCmd {
            program: env!("CARGO_BIN_EXE_tokenwhor-rs").to_string(),
            args: vec!["--collect".to_string(), "zcode".to_string()],
        },
    )
    .unwrap();
    assert_eq!(result.id.as_str(), "zcode");
    assert_eq!(result.name, "ZCode");
    // the ported collector exits 0 with a valid envelope, so the scan maps it
    // to a real result — machine state decides `installed`/sessions, but the
    // process-level failure mappings must never fire for it
    assert_ne!(
        result.error.as_deref(),
        Some("Harness collector process failed")
    );
    assert_ne!(
        result.error.as_deref(),
        Some("Invalid harness collector result")
    );
    assert!(result.coverage.is_some());
}

#[test]
fn collect_requires_an_id() {
    let out = bin().arg("--collect").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "tokenwhor-collect-test-{tag}-{}",
            std::process::id()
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

#[test]
fn collectors_and_json_report_match_the_fixture_contract() {
    let root = TempDir::new("fixture");
    std::fs::create_dir_all(root.0.join(".qwen")).unwrap();
    std::fs::write(
        root.0.join(".qwen/s.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "timestamp": "2026-10-25T12:00:00.000Z",
                "account_id": "a", "provider": "gmi", "model": "gpt-5",
                "usage": { "input_tokens": 100, "output_tokens": 0, "reasoning_output_tokens": 0, "cached_input_tokens": 0 },
            })
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.0.join(".kimi/s")).unwrap();
    std::fs::write(
        root.0.join(".kimi/s/wire.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "timestamp": "2026-10-25T12:00:00.000Z",
                "account_id": "a", "provider": "gmi", "model": "gpt-5",
                "token_usage": { "input_tokens": 100, "output_tokens": 0, "reasoning_output_tokens": 0, "cached_input_tokens": 0 },
            })
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.0.join(".gemini/tmp/fixture")).unwrap();
    std::fs::write(
        root.0.join(".gemini/tmp/fixture/session-s.json"),
        serde_json::json!({
            "sessionId": "s",
            "account_id": "a", "provider": "gmi",
            "messages": [
                { "timestamp": "2026-10-25T12:00:00.000Z", "model": "gpt-5", "tokens": { "input": 100, "output": 0 } },
            ],
        })
        .to_string(),
    )
    .unwrap();

    std::fs::create_dir_all(root.0.join(".cline/data/sessions/s")).unwrap();
    std::fs::write(
        root.0.join(".cline/data/sessions/s/s.json"),
        serde_json::json!({ "account_id": "a" }).to_string(),
    )
    .unwrap();
    std::fs::write(
        root.0.join(".cline/data/sessions/s/s.messages.json"),
        serde_json::json!([
            { "ts": 1_700_000_000_000i64, "modelInfo": { "id": "gpt-5", "provider": "gmi" }, "metrics": { "inputTokens": 100, "cost": 0 } },
        ])
        .to_string(),
    )
    .unwrap();

    std::fs::create_dir_all(root.0.join(".claude/projects/fixture")).unwrap();
    std::fs::write(
        root.0.join(".claude/projects/fixture/s.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "sessionId": "s",
                "timestamp": "2026-10-25T12:00:00.000Z",
                "account_id": "a", "provider": "gmi",
                "message": { "id": "request", "model": "gpt-5", "usage": { "input_tokens": 100, "output_tokens": 0, "reasoning_output_tokens": 0, "cached_input_tokens": 0 } },
            })
        ),
    )
    .unwrap();

    std::fs::create_dir_all(root.0.join(".config/amp/threads")).unwrap();
    std::fs::write(
        root.0.join(".config/amp/threads/s.json"),
        serde_json::json!({
            "id": "s",
            "account_id": "a", "provider": "gmi",
            "createdAt": "2026-10-25T12:00:00.000Z", "updatedAt": "2026-10-25T12:00:00.000Z",
            "usage_ledger": [
                { "model": "gpt-5", "timestamp": "2026-10-25T12:00:00.000Z", "tokens": { "input": 100 } },
            ],
        })
        .to_string(),
    )
    .unwrap();

    // the goose fixture from backend.test.ts:880-883, as real SQLite
    std::fs::create_dir_all(root.0.join(".config/goose/sessions")).unwrap();
    let goose_db =
        rusqlite::Connection::open(root.0.join(".config/goose/sessions/sessions.db")).unwrap();
    goose_db
        .execute_batch(
            "CREATE TABLE sessions(id TEXT,name TEXT,working_dir TEXT,provider_name TEXT,
                 total_tokens INTEGER,input_tokens INTEGER,output_tokens INTEGER,
                 created_at TEXT,updated_at TEXT,account_id TEXT);
             INSERT INTO sessions VALUES('s','fixture','','gmi',100,100,0,
                 '2026-10-25T12:00:00.000Z','2026-10-25T12:00:00.000Z','a');",
        )
        .unwrap();
    drop(goose_db);

    // the crush fixture from backend.test.ts:875-878, as real SQLite
    std::fs::create_dir_all(root.0.join(".local/share/crush")).unwrap();
    let crush_db = rusqlite::Connection::open(root.0.join(".local/share/crush/crush.db")).unwrap();
    crush_db
        .execute_batch(
            "CREATE TABLE sessions(id TEXT,title TEXT,parent_session_id TEXT,cost REAL,
                 prompt_tokens INTEGER,completion_tokens INTEGER,cache_read_tokens INTEGER,
                 cache_write_tokens INTEGER,created_at REAL,updated_at REAL,account_id TEXT);
             INSERT INTO sessions VALUES('s','fixture',NULL,0,100,0,0,0,
                 1700000000.0,1700000000.0,'a');",
        )
        .unwrap();
    drop(crush_db);

    // the pi fixture from backend.test.ts:870 — a JSONL log under the agent
    // root's sessions/ dir (the installedPath probe is the root itself)
    std::fs::create_dir_all(root.0.join(".pi/agent/sessions")).unwrap();
    std::fs::write(
        root.0.join(".pi/agent/sessions/s.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "timestamp": "2026-10-25T12:00:00.000Z",
                "account_id": "a", "provider": "gmi", "model": "gpt-5",
                "usage": { "input_tokens": 100, "output_tokens": 0, "reasoning_output_tokens": 0, "cached_input_tokens": 0 },
            })
        ),
    )
    .unwrap();

    // Complete the multi-source fixture with native JSON, JSONL and SQLite files.
    let files: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/source-files.json")).unwrap();
    for (format, entries) in files.as_object().unwrap() {
        for (name, data) in entries.as_object().unwrap() {
            let path = root.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            match format.as_str() {
                "sqlite" => {
                    let db = rusqlite::Connection::open(path).unwrap();
                    for sql in data.as_array().unwrap() {
                        db.execute_batch(sql.as_str().unwrap()).unwrap();
                    }
                }
                "jsonl" => {
                    let lines = data
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|row| format!("{row}\n"))
                        .collect::<String>();
                    std::fs::write(path, lines).unwrap();
                }
                "json" => std::fs::write(path, data.to_string()).unwrap(),
                _ => panic!("unknown fixture format {format}"),
            }
        }
    }
    let isolated = || {
        let mut command = bin();
        command
            .env_clear()
            .env("HOME", &root.0)
            .env("TZ", "UTC")
            .env("TOKENWHOR_DATA_DIR", root.0.join("state"))
            .env("XDG_DATA_HOME", root.0.join(".local/share"))
            .env("XDG_CONFIG_HOME", root.0.join(".config"));
        command
    };
    let output = isolated()
        .args(["--json", "--no-history", "--offline"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["totals"]["sessions"], 18);
    assert_eq!(report["totals"]["tokens"]["total"], 1800);
    assert_eq!(report["totals"]["tokens"]["input"], 1700);
    assert_eq!(report["totals"]["tokens"]["output"], 100);
    assert_eq!(report["totals"]["costHasUnknown"], true);
    assert!((report["totals"]["costUsd"].as_f64().unwrap() - 0.0016625).abs() < 1e-12);
    let rows = report["harnesses"].as_array().unwrap();
    assert_eq!(rows.len(), 18);
    for row in rows {
        assert_eq!(row["installed"], true, "{row}");
        assert_eq!(row["sessions"], 1, "{row}");
    }

    for (id, name) in [
        ("qwen", "Qwen Code"),
        ("kimi", "Kimi CLI"),
        ("gemini", "Gemini CLI"),
        ("cline", "Cline"),
        ("claude", "Claude Code"),
        ("amp", "Amp"),
        ("goose", "Goose"),
        ("crush", "Crush"),
        ("pi", "Pi"),
    ] {
        let out = isolated().arg("--collect").arg(id).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{id}");
        let envelope: serde_json::Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{id}: {e}"));
        let Some(result_json) = envelope.get("result") else {
            panic!("{id}: expected a result envelope, got {envelope}");
        };
        let raw: tokenwhor_core::types::HarnessResult =
            serde_json::from_value(result_json.clone()).unwrap_or_else(|e| panic!("{id}: {e}"));
        let provider = tokenwhor_harnesses::providers::registry::find_provider(id)
            .unwrap_or_else(|| panic!("{id} missing from the registry"));
        let result = tokenwhor_core::normalize::normalize_result(raw, &provider.info);
        assert_eq!(result.id.as_str(), id, "{id}");
        assert_eq!(result.name, name, "{id}");
        assert!(result.error.is_none(), "{id}: {:?}", result.error);
        let coverage = result.coverage.as_ref().unwrap();
        assert_eq!(
            coverage.status,
            tokenwhor_core::types::CoverageStatus::Ok,
            "{id}"
        );
        assert_eq!(result.sessions.len(), 1, "{id}");
        assert_eq!(
            tokenwhor_core::types::total_tokens(&result.sessions[0].tokens),
            100,
            "{id}"
        );
        assert_eq!(coverage.account_tokens, 100, "{id}");
        // crush rows carry no provider (crush.ts:78): its tokens land in the
        // 'Unknown provider' hierarchy row, so provider attribution coverage
        // is legitimately 0 there and 100 everywhere else
        assert_eq!(
            coverage.provider_tokens,
            if id == "crush" { 0 } else { 100 },
            "{id}"
        );
    }
}
