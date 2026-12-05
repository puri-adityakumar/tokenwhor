//! End-to-end tests of the `--collect` subprocess hook against the real
//! `tokenwhor-rs` binary — the wiring the scan's self-exec isolation depends
//! on (TS collector.ts behind scan.ts's Bun.spawn).

mod common;

use std::process::Command;

use common::isolated_cli;

fn bin() -> Command {
    let home = std::env::temp_dir().join(format!(
        "tokenwhor-absent-collect-home-{}",
        std::process::id()
    ));
    isolated_cli(&home)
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

    // Use the current locations of each platform. Legacy paths are checked below.
    let roaming = root.0.join("test-roaming");
    let local = root.0.join("test-local");
    let xdg_data = root.0.join("test-xdg-data");
    let xdg_config = root.0.join("test-xdg-config");
    let mut goose_dir = if cfg!(windows) {
        roaming.join("Block/goose/data")
    } else if cfg!(target_os = "macos") {
        root.0.join("Library/Application Support/Block.block.goose")
    } else {
        xdg_data.join("goose")
    };
    goose_dir.push("sessions");
    std::fs::create_dir_all(&goose_dir).unwrap();
    let goose_db = rusqlite::Connection::open(goose_dir.join("sessions.db")).unwrap();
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
    let crush_dir = if cfg!(windows) { &local } else { &xdg_data }.join("crush");
    std::fs::create_dir_all(&crush_dir).unwrap();
    let project = root.0.join("a Crush project");
    let project_data = project.join("custom-data");
    std::fs::create_dir_all(&project_data).unwrap();
    std::fs::write(
        crush_dir.join("projects.json"),
        serde_json::json!({
            "projects": [
                { "path": project, "data_dir": "custom-data" },
                { "path": project, "data_dir": project_data },
                { "path": root.0.join("deleted-project"), "data_dir": ".crush" }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let crush_db = rusqlite::Connection::open(project_data.join("crush.db")).unwrap();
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
            let path = match name.as_str() {
                "Library/Application Support/Command Code/app-state.json" if cfg!(windows) => {
                    roaming.join("Command Code/app-state.json")
                }
                "Library/Application Support/Command Code/app-state.json"
                    if !cfg!(target_os = "macos") =>
                {
                    xdg_config.join("Command Code/app-state.json")
                }
                "Library/Application Support/Zed/threads/threads.db" if cfg!(windows) => {
                    local.join("Zed/threads/threads.db")
                }
                "Library/Application Support/Zed/threads/threads.db"
                    if !cfg!(target_os = "macos") =>
                {
                    xdg_data.join("zed/threads/threads.db")
                }
                ".hermes/state.db" if cfg!(windows) => local.join("hermes/state.db"),
                ".local/share/opencode/opencode.db" if !cfg!(windows) => {
                    xdg_data.join("opencode/opencode.db")
                }
                _ => root.0.join(name),
            };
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
        let mut command = isolated_cli(&root.0);
        command
            .env("TOKENWHOR_DATA_DIR", root.0.join("state"))
            .env("XDG_CONFIG_HOME", &xdg_config);
        if cfg!(windows) {
            command.env("APPDATA", &roaming).env("LOCALAPPDATA", &local);
        } else {
            command.env("XDG_DATA_HOME", &xdg_data);
        }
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
        let provider = tokenwhor_core::types::ProviderInfo::new(id, name, &raw.data_path);
        let result = tokenwhor_core::normalize::normalize_result(raw, &provider);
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
        if id == "crush" {
            assert_eq!(std::path::Path::new(&result.sessions[0].project), project);
        }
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

#[test]
fn collector_paths_keep_legacy_locations_and_explicit_overrides() {
    let root = TempDir::new("path-overrides");
    let probe = |id: &str, command: &mut Command| {
        let output = command.args(["--collect", id]).output().unwrap();
        assert!(output.status.success(), "{id}: {:?}", output.stderr);
        let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let result = &envelope["result"];
        assert_eq!(result["id"], id);
        std::path::PathBuf::from(result["dataPath"].as_str().unwrap())
    };

    let codex_home = root.0.join("codex-native");
    let codex_override = root.0.join("codex-override");
    assert_eq!(
        probe(
            "codex",
            isolated_cli(&root.0).env("CODEX_HOME", &codex_home)
        ),
        codex_home.join("sessions")
    );
    assert_eq!(
        probe(
            "codex",
            isolated_cli(&root.0)
                .env("CODEX_HOME", &codex_home)
                .env("CODEX_DATA_DIR", &codex_override)
        ),
        codex_override.join("sessions")
    );

    let legacy_zed = root
        .0
        .join("Library/Application Support/Zed/threads/threads.db");
    std::fs::create_dir_all(legacy_zed.parent().unwrap()).unwrap();
    rusqlite::Connection::open(&legacy_zed).unwrap();
    assert_eq!(probe("zed", &mut isolated_cli(&root.0)), legacy_zed);

    let legacy_goose = root.0.join(".config/goose/sessions/sessions.db");
    std::fs::create_dir_all(legacy_goose.parent().unwrap()).unwrap();
    rusqlite::Connection::open(&legacy_goose).unwrap();
    assert_eq!(probe("goose", &mut isolated_cli(&root.0)), legacy_goose);

    let goose_root = root.0.join("goose-override");
    assert_eq!(
        probe(
            "goose",
            isolated_cli(&root.0).env("GOOSE_PATH_ROOT", &goose_root)
        ),
        goose_root.join("data/sessions/sessions.db")
    );
}

#[test]
fn saved_custom_codex_directory_reaches_the_isolated_collector() {
    let home = TempDir::new("onboarding");
    let folder = home.0.join("my-usage");
    std::fs::create_dir(&folder).unwrap();
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/source-files.json")).unwrap();
    let lines = fixture["jsonl"][".codex/sessions/s.jsonl"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(folder.join("session.jsonl"), lines).unwrap();
    let profile = serde_json::json!({"device":"Fixture","username":"","photo":"","sources":["codex"],"paths":{"codex":folder}});
    std::fs::write(home.0.join("profile.json"), profile.to_string()).unwrap();
    let output = isolated_cli(&home.0)
        .env("TOKENWHOR_DATA_DIR", &home.0)
        .args(["--json", "--sources", "codex", "--no-history", "--offline"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["totals"]["tokens"]["total"], 100);
}
