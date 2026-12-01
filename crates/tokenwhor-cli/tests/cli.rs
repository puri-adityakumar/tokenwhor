//! Binary-level tests of the argument surface (P4): the TS error texts, exit
//! codes, and the `--json` document shape through the real `tokenwhor-rs`.

mod common;

use common::isolated_cli;

use serde_json::Value;

fn run(args: &[&str]) -> (i32, String, String) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let temp = std::env::temp_dir().join(format!(
        "tokenwhor-cli-viewer-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let home = temp.join("home");
    let data = temp.join("data");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let out = isolated_cli(&home)
        .args(args)
        .env("TOKENWHOR_DATA_DIR", &data)
        .env("TMPDIR", &temp)
        .env("TZ", "UTC")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(temp);
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn no_history_is_live_only_while_offline_keeps_local_history() {
    let temp = std::env::temp_dir().join(format!(
        "tokenwhor-cli-history-flags-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let home = temp.join("home");
    let data = temp.join("data");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let run = |flag: &str| {
        isolated_cli(&home)
            .args(["--json", flag, "--sources", ""])
            .env("TOKENWHOR_DATA_DIR", &data)
            .output()
            .unwrap()
    };
    let live = run("--no-history");
    assert_eq!(
        live.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&live.stderr)
    );
    assert!(
        !data.join("history-v2.sqlite").exists(),
        "live-only mode does not open retained history"
    );
    let offline = run("--offline");
    assert_eq!(
        offline.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&offline.stderr)
    );
    assert!(
        data.join("history-v2.sqlite").exists(),
        "offline use still retains local history"
    );
    let _ = std::fs::remove_dir_all(temp);
}

#[test]
fn a_failed_source_keeps_its_last_successful_scan_across_invocations() {
    let temp = std::env::temp_dir().join(format!("tokenwhor-scan-health-{}", std::process::id()));
    let codex = temp.join("codex");
    let sessions = codex.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let run = || {
        let out = isolated_cli(&temp)
            .args(["--json", "--offline", "--sources", "codex"])
            .env("TOKENWHOR_DATA_DIR", temp.join("data"))
            .env("CODEX_DATA_DIR", &codex)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["harnesses"][0].clone()
    };
    let clean = run();
    assert_eq!(clean["coverage"]["status"], "empty");
    let last_success = clean["lastSuccessfulScanAt"].as_i64().unwrap();
    assert_eq!(clean["coverage"]["scannedAt"], last_success);

    std::fs::write(sessions.join("broken.jsonl"), "invalid JSON\n").unwrap();
    let failed = run();
    assert_eq!(failed["coverage"]["status"], "error");
    assert_eq!(failed["lastSuccessfulScanAt"], last_success);
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("could not be read")
    );
    assert_eq!(failed["dataPath"], sessions.to_string_lossy().as_ref());
    std::fs::remove_dir_all(temp).unwrap();
}

const JSON_KEYS: [&str; 14] = [
    "schemaVersion",
    "generatedAt",
    "timezone",
    "range",
    "totals",
    "dayAccuracy",
    "harnesses",
    "daily",
    "models",
    "providers",
    "hierarchy",
    "hosted",
    "attribution",
    "projects",
];

#[test]
fn bad_numbers_report_the_ts_message_and_exit_2() {
    let (code, _, err) = run(&["--days", "x"]);
    assert_eq!(code, 2);
    assert_eq!(err, "tokenwhor: --days needs a positive integer\n");
    let (code, _, err) = run(&["--scan-timeout=0"]);
    assert_eq!(code, 2);
    assert!(err.contains("--scan-timeout needs a positive integer"));
}

#[test]
fn a_typoed_source_is_refused_with_the_known_list() {
    let (code, _, err) = run(&["--sources", "cdox"]);
    assert_eq!(code, 2);
    assert!(
        err.starts_with("tokenwhor: unknown harness: cdox\n"),
        "{err}"
    );
    assert!(err.contains("known: codex, opencode, hermes, claude, gemini, cline, commandcode, zcode, zed, pi, amp, crush, goose, qwen, kimi, droid, codebuff, grok\n"));
    // several typos pluralise exactly like the TS tool
    let (code, _, err) = run(&["--only=cdox,nopes"]);
    assert_eq!(code, 2);
    assert!(
        err.starts_with("tokenwhor: unknown harnesses: cdox, nopes\n"),
        "{err}"
    );
}

#[test]
fn help_exits_zero() {
    let (code, out, _) = run(&["--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("--json"));
    assert!(out.contains("sync"));
}

#[test]
fn an_empty_sources_list_scans_nothing_but_still_answers() {
    // `--sources ''` asks for an EMPTY scan (TS filter(Boolean) result), not
    // "no filter" — the document still carries every key, all zeroes
    let (code, out, err) = run(&["--json", "--offline", "--sources", ""]);
    assert_eq!(code, 0, "{err}");
    let doc: Value = serde_json::from_str(&out).expect("stdout is the JSON document");
    let keys: Vec<&str> = doc
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, JSON_KEYS, "the TS key set, in the TS order");
    assert_eq!(doc["harnesses"].as_array().unwrap().len(), 0);
    assert_eq!(doc["totals"]["tokens"]["total"], 0);
    assert_eq!(doc["hosted"]["state"], "off");
    assert_eq!(doc["hosted"]["devices"].as_array().unwrap().len(), 0);
    assert_eq!(doc["range"]["days"], Value::Null);
    assert!(doc["generatedAt"].as_str().unwrap().ends_with('Z'));
    #[cfg(unix)]
    assert_eq!(doc["timezone"], "UTC");
    #[cfg(not(unix))]
    assert!(!doc["timezone"].as_str().unwrap().is_empty());
}

#[test]
fn json_offline_with_one_source_produces_the_full_document() {
    // one harness through the whole pipeline: child collector, normalization,
    // aggregate, hierarchy — machine-dependent numbers, fixed structure
    let (code, out, err) = run(&["--json", "--offline", "--sources", "qwen"]);
    assert_eq!(code, 0, "{err}");
    let doc: Value = serde_json::from_str(&out).expect("stdout is the JSON document");
    let keys: Vec<&str> = doc
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, JSON_KEYS);
    let harnesses = doc["harnesses"].as_array().unwrap();
    assert_eq!(harnesses.len(), 1);
    assert_eq!(harnesses[0]["id"], "qwen");
    assert_eq!(harnesses[0]["name"], "Qwen Code");
    assert!(harnesses[0]["installed"].is_boolean());
    assert!(harnesses[0]["dataPath"].is_string());
    // the TS hierarchy nesting is present for every scanned harness
    let row = &doc["hierarchy"][0];
    assert_eq!(row["harness"], "qwen");
    assert!(row["quota"]["availability"].is_string());
    assert!(row["providers"].is_array());
}

#[test]
fn days_clips_the_document_range() {
    let (code, out, err) = run(&["--json", "--offline", "--sources", "qwen", "--days=7"]);
    assert_eq!(code, 0, "{err}");
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["range"]["days"], 7);
}

#[test]
fn setup_requires_an_interactive_terminal() {
    let (code, out, err) = run(&["--setup"]);
    assert_eq!(code, 2);
    assert!(out.is_empty());
    assert!(err.contains("needs an interactive terminal"), "{err}");
    assert!(err.contains("cloud enroll --url URL --owner-token-file PATH"));
}

#[test]
fn setup_flag_preserves_headless_output() {
    let (code, out, err) = run(&["--setup", "--json", "--no-history", "--sources="]);
    assert_eq!(code, 0, "{err}");
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["hosted"]["state"], "off");
    assert_eq!(doc["totals"]["tokens"]["total"], 0);
}

#[test]
fn no_flags_without_a_tty_refuses_instead_of_trashing_the_terminal() {
    let (code, _, err) = run(&[]);
    assert_eq!(code, 2);
    assert!(err.contains("tokenwhor-rs: needs an interactive terminal"));
    assert!(err.contains("For non-interactive use: tokenwhor-rs --json | jq ."));
}

#[test]
fn the_card_renders_to_a_pipe_without_tui_chrome() {
    // --card prints the shareable card to a non-TTY stdout and exits 0
    // (index.tsx:84); an empty --sources keeps the scan instant
    let (code, out, err) = run(&["--card", "--offline", "--sources", "", "--width", "80"]);
    assert_eq!(code, 0, "{err}");
    // the headline tiles and the closing caption are the card's spine
    assert!(out.contains("total tokens"), "{out}");
    assert!(out.contains("peak day"), "{out}");
    assert!(out.contains("streak"), "{out}");
    assert!(out.contains("API-equivalent"), "{out}");
    // NO tab bar, NO footer, NO sidebar: the card alone
    assert!(!out.contains("[q] quit"), "{out}");
    assert!(!out.contains("TOTAL TOKENS BURNED"), "{out}");
    assert!(!out.contains("PROVIDERS"), "{out}");
}

#[test]
fn the_card_honours_an_explicit_colour_opt_out() {
    // --mono must produce escape-free text even on the share path
    let (code, out, err) = run(&["--card", "--offline", "--sources", "", "--mono"]);
    assert_eq!(code, 0, "{err}");
    assert!(
        !out.contains('\u{1b}'),
        "mono card must have no ANSI escapes"
    );
    assert!(out.contains("total tokens"), "{out}");
}

#[test]
fn headless_reports_tolerate_a_closed_stdout_pipe() {
    use std::process::Stdio;

    let home = std::env::temp_dir().join(format!("tokenwhor-closed-pipe-{}", std::process::id()));
    for report in ["--json", "--html", "--card"] {
        let mut child = isolated_cli(&home)
            .args([report, "--no-history", "--offline", "--sources="])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{report}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
