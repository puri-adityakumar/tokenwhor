//! The web report is safe to share and agrees with the TUI — ported from
//! `apps/cli/tests/invariants.test.ts` ("the web report is safe to share and
//! agrees with the TUI") and `apps/cli/tests/backend.test.ts` (web projection
//! / home-directory redaction).
//!
//! The live-data tests drive the real `tokenwhor-rs --html` the way the TS
//! repo's `audit:web` regenerates the report, because the scan's subprocess
//! isolation self-execs `current_exe()` — which under `cargo test` is the
//! test binary, not the CLI. The deterministic tests build payloads in
//! process from the S/T/R fixtures.

use std::process::Command;

use serde_json::Value;
use tokenwhor_cli::stats::compute_stats;
use tokenwhor_cli::web::payload::build_web_payload;
use tokenwhor_cli::web::scrub::{redact_path, scrub_text};
use tokenwhor_core::aggregate::aggregate;
use tokenwhor_core::testing::{r, s};
use tokenwhor_harnesses::attribution::account_from_metadata;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tokenwhor-rs"))
}

// ---------------------------------------------------------------------------
// redactPath / scrubText (invariants.test.ts:1266, backend.test.ts:789)
// ---------------------------------------------------------------------------

#[test]
fn project_paths_are_reduced_to_base_names() {
    assert_eq!(
        redact_path("/Users/ada/Projects/moonbase-bakery"),
        "moonbase-bakery"
    );
    assert_eq!(redact_path("~/code/dragon-ledger"), "dragon-ledger");
    // redactPath(null) is ''
    assert_eq!(redact_path(""), "");
}

#[test]
fn free_text_is_scrubbed_of_paths_and_urls() {
    // Free-text titles can contain home paths and local endpoints.
    let s = scrub_text(
        "Explore the repo at /Users/ada/OSS/teapot-cli and see http://localhost:13107/signup",
    );
    assert!(!s.contains("/Users/"), "{s}");
    assert!(!s.contains("localhost"), "{s}");
    assert!(s.contains("teapot-cli"), "{s}");
}

#[test]
fn home_directory_names_and_bare_local_endpoints_are_redacted() {
    assert_eq!(redact_path("/Users/private-user"), "~");
    assert_eq!(redact_path("/home/private-user/"), "~");
    assert!(
        !scrub_text("inspect /Users/private-user").contains("private-user"),
        "the home-directory name survives: {}",
        scrub_text("inspect /Users/private-user")
    );
    let s = scrub_text("Test localhost:3000/status and 127.0.0.1");
    assert!(!s.contains("localhost"), "{s}");
    assert!(!s.contains("127.0.0.1"), "{s}");
}

// ---------------------------------------------------------------------------
// Leak-pattern helpers (the TS suite used regexes; these are hand scanners
// over the same shapes: /\/Users\//, /\/home\//, /localhost/,
// /sess_[0-9a-f]{8}/, and the UUID pattern).
// ---------------------------------------------------------------------------

fn hex_at(s: &[char], i: usize, n: usize) -> bool {
    i + n <= s.len() && s[i..i + n].iter().all(|c| c.is_ascii_hexdigit())
}

fn leaks_session_id(json: &str) -> bool {
    // /sess_[0-9a-f]{8}/i
    let c: Vec<char> = json.chars().collect();
    for i in 0..c.len() {
        let rest: String = c[i..].iter().take(5).collect();
        if rest.eq_ignore_ascii_case("sess_") && hex_at(&c, i + 5, 8) {
            return true;
        }
    }
    false
}

fn leaks_uuid(json: &str) -> bool {
    // /\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/i
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let c: Vec<char> = json.chars().collect();
    for i in 0..c.len() {
        if i > 0 && is_word(c[i - 1]) {
            continue;
        }
        let mut p = i;
        let mut ok = true;
        for (seg, len) in [8usize, 4, 4, 4, 12].into_iter().enumerate() {
            if seg > 0 {
                if p < c.len() && c[p] == '-' {
                    p += 1;
                } else {
                    ok = false;
                    break;
                }
            }
            if !hex_at(&c, p, len) {
                ok = false;
                break;
            }
            p += len;
        }
        if ok && (p >= c.len() || !is_word(c[p])) {
            return true;
        }
    }
    false
}

fn assert_no_leaks(json: &str, label: &str) {
    for (pat, hit) in [
        ("/Users/", json.contains("/Users/")),
        ("/home/", json.contains("/home/")),
        ("localhost", json.contains("localhost")),
        ("sess_[0-9a-f]{8}", leaks_session_id(json)),
        ("uuid", leaks_uuid(json)),
    ] {
        assert!(!hit, "{label} leaked {pat}");
    }
    // whoever runs the suite: their username must not appear either
    let me = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_default()
        .to_lowercase();
    if me.len() >= 3 {
        assert!(
            !json.to_lowercase().contains(&me),
            "{label} leaked the username {me}"
        );
    }
}

// ---------------------------------------------------------------------------
// The deterministic projection tests (backend.test.ts:776 + the invariants
// leak patterns, on fixtures so they do not depend on this machine's data).
// ---------------------------------------------------------------------------

/// One session with an account, a path-y title carrying an identifier-shaped
/// tail, and a realistic model name — the title/project redaction rules all
/// have something to bite on. Model names are NOT scrubbed (they are product
/// identifiers in the TS payload too, payload.ts:365), so the fixture uses a
/// real-shaped one.
fn leaky_fixture() -> (Value, String) {
    let now = 1_769_000_000_000i64;
    let account = account_from_metadata(
        "codex",
        &serde_json::json!({ "account_id": "private-user" }),
    )
    .expect("account builds");
    let mut session = s(100);
    session.id = "sess_ad27f430".to_string();
    session.account = Some(account.clone());
    session.name = "Work in /Users/example/private-repo — from this session continue sess_ad27f430-1234-abcd-ef01-0123456789ab".to_string();
    session.project = "/Users/example/private-repo".to_string();
    session.started_at = now - 3_600_000;
    session.last_active_at = now;
    let mut model = session.models[0].clone();
    model.account = Some(account.clone());
    model.model = "glm-5.3-flash".to_string();
    session.models = vec![model];
    let sessions = vec![session];
    let agg = aggregate(&sessions);
    let harnesses = vec![r(sessions.clone(), "codex")];
    let payload = build_web_payload(
        &agg,
        &harnesses,
        &sessions,
        &compute_stats(&agg, &sessions, now),
        "2026-01-01T00:00:00.000Z",
    );
    let json = serde_json::to_string(&payload).expect("serializable");
    (serde_json::from_str(&json).expect("valid json"), json)
}

#[test]
fn web_projection_excludes_account_identities_and_scrubs_longest_session_text() {
    let (payload, json) = leaky_fixture();
    // scrubbed longest-session text
    let name = payload["stats"]["longestSession"]["name"].as_str().unwrap();
    assert!(!name.contains("/Users/"), "{name}");
    // the account id (a hash) and the raw account name never ship
    assert!(!json.contains("private-user"));
    assert!(
        !json.contains(
            &account_from_metadata(
                "codex",
                &serde_json::json!({ "account_id": "private-user" })
            )
            .unwrap()
            .id
        )
    );
    // the raw session id never ships either
    assert!(!json.contains("sess_ad27f430"));
    assert_no_leaks(&json, "fixture payload");
}

#[test]
fn web_totals_equal_the_aggregate_exactly() {
    let (payload, _) = leaky_fixture();
    assert_eq!(payload["totals"]["tokens"], 100);
    assert_eq!(payload["totals"]["sessions"], 1);
    // the token mix chips must sum to the whole, with reasoning disjoint
    let mix: i64 = ["input", "output", "cacheRead", "cacheWrite", "reasoning"]
        .into_iter()
        .map(|k| payload["totals"][k].as_i64().unwrap())
        .sum();
    assert_eq!(mix, 100, "mix == grandTotal");
    // shares must reconcile
    let hs: i64 = payload["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["tokens"].as_i64().unwrap())
        .sum();
    assert_eq!(hs, 100, "harness tokens sum == grandTotal");
    let ms: i64 = payload["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["total"].as_i64().unwrap())
        .sum();
    assert_eq!(ms, 100, "model tokens sum == grandTotal");
}

#[test]
fn colours_in_the_payload_are_indices_not_hex() {
    let (payload, json) = leaky_fixture();
    assert_eq!(payload["theme"]["rampSteps"], 6);
    assert_eq!(payload["theme"]["shareSteps"], 5);
    for h in payload["harnesses"].as_array().unwrap() {
        let color = h["color"].as_str().unwrap();
        assert!(
            color.starts_with("var(--share-") && color.ends_with(')'),
            "harness colour must be a CSS var reference, got {color}"
        );
    }
    for m in payload["models"].as_array().unwrap() {
        assert!(m["color"].as_str().unwrap().starts_with("var(--share-"));
    }
    for p in payload["providers"].as_array().unwrap() {
        assert!(p["color"].as_str().unwrap().starts_with("var(--share-"));
    }
    // no hex colour anywhere in the data half of the document
    assert!(
        !json.contains("\"#") && !json.contains(":#"),
        "payload carries a hex colour"
    );
}

#[test]
fn a_null_cost_stays_null_and_numbers_stay_exact() {
    // deterministic stand-in for the TS live-data test (invariants.test.ts
    // 'a null cost stays null'): a model with no price must be null, never
    // 0 — $0.00 reads as "free".
    let (payload, json) = leaky_fixture();
    assert_eq!(payload["models"][0]["costUsd"], Value::Null);
    assert!(json.contains("\"costUsd\":null"));
    // every shown number is the exact figure, unprefixed and unrounded
    assert_eq!(payload["harnesses"][0]["tokens"], 100);
    assert_eq!(payload["sessions"][0]["tokens"], 100);
}

// ---------------------------------------------------------------------------
// The live tests: the real binary, this machine's real data (the TS suite's
// `loadAll()` tests, driven through the compiled report).
// ---------------------------------------------------------------------------

/// Generate a report with the real binary and synthetic logs, never user data.
fn generate_live_report() -> (String, Value) {
    let path = std::env::temp_dir().join(format!(
        "tokenwhor-rs-web-test-{}-{}.html",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let fixture = path.with_extension("fixture");
    let home = fixture.join("home");
    std::fs::create_dir_all(home.join(".qwen")).unwrap();
    std::fs::write(home.join(".qwen/session.jsonl"),
        serde_json::json!({"timestamp":"2026-10-25T12:00:00Z","model":"unpriced-test-model","usage":{"input_tokens":100,"output_tokens":20}}).to_string()
    ).unwrap();
    let out = bin()
        .env_clear()
        .env("HOME", &home)
        .env("TOKENWHOR_DATA_DIR", fixture.join("data"))
        .env("TMPDIR", &fixture)
        .env("TZ", "UTC")
        .arg("--offline")
        .arg("--html")
        .arg("--out")
        .arg(&path)
        .output()
        .expect("the binary runs");
    assert_eq!(
        out.status.code(),
        Some(0),
        "--html failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let html = std::fs::read_to_string(&path).expect("report written");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&fixture);
    let marker = "<script id=\"payload\" type=\"application/json\">";
    let start = html.find(marker).expect("payload script tag") + marker.len();
    let end = html[start..]
        .find("</script>")
        .expect("payload script closed")
        + start;
    let raw = &html[start..end];
    let payload: Value = serde_json::from_str(raw).expect("payload parses");
    (html, payload)
}

#[test]
fn the_live_payload_carries_no_absolute_path_anywhere() {
    let (html, payload) = generate_live_report();
    assert_no_leaks(&serde_json::to_string(&payload).unwrap(), "live payload");
    // and the whole FILE carries none either (titles can also surface in the
    // static chrome, and the file is what actually gets shared)
    assert_no_leaks(&html, "live report file");
}

#[test]
fn the_live_payload_reports_the_full_probe_not_just_the_successes() {
    // a health view that can only list successes cannot tell a clean read
    // from a failed one, and every total would silently read as complete
    let (_, payload) = generate_live_report();
    assert_eq!(payload["probed"]["total"], 18);
    assert_eq!(payload["harnesses"].as_array().unwrap().len(), 18);
    let failed = payload["probed"]["failed"].as_i64().unwrap();
    let errors = payload["probed"]["errors"].as_array().unwrap().len();
    assert_eq!(failed, errors as i64, "failed == errors.len()");
}

#[test]
fn the_live_report_totals_equal_the_aggregate_exactly() {
    let (_, payload) = generate_live_report();
    let grand = payload["totals"]["tokens"].as_i64().unwrap();
    let mix: i64 = ["input", "output", "cacheRead", "cacheWrite", "reasoning"]
        .into_iter()
        .map(|k| payload["totals"][k].as_i64().unwrap())
        .sum();
    assert_eq!(mix, grand, "mix == grandTotal");
    let hs: i64 = payload["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["tokens"].as_i64().unwrap())
        .sum();
    assert_eq!(hs, grand, "harness tokens sum == grandTotal");
    let ms: i64 = payload["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["total"].as_i64().unwrap())
        .sum();
    assert_eq!(ms, grand, "model tokens sum == grandTotal");
    // a model with no price must be null, never 0 — $0.00 reads as "free"
    let models = payload["models"].as_array().unwrap();
    let some_null = models.iter().any(|m| m["costUsd"].is_null());
    assert!(
        some_null || payload["totals"]["costHasUnknown"] == Value::Bool(true),
        "unpriced usage is visible somewhere"
    );
    for m in models {
        let cost = &m["costUsd"];
        assert!(
            cost.is_null() || cost.as_f64().unwrap() >= 0.0,
            "negative model cost: {cost}"
        );
    }
}

#[test]
fn the_live_report_is_one_self_contained_file() {
    let (html, _) = generate_live_report();
    assert!(html.starts_with("<!doctype html>\n<html lang=\"en\">"));
    assert!(html.ends_with("</body>\n</html>\n"));
    // no external assets of any kind — the whole point is file://
    assert!(!html.contains("<link"), "stylesheet link found");
    assert!(!html.contains("<img"), "image tag found");
    assert!(!html.contains("src=\"http"), "external script source");
    assert!(!html.contains("href=\"http"), "external hyperlink");
    assert!(!html.contains("@import"), "css import found");
    assert!(!html.contains("fetch("), "fetch call found");
    assert_eq!(html.matches("<script").count(), 2, "both scripts inline");
}
