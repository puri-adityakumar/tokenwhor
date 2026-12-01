#![allow(dead_code)]

//! Shared fixtures for the core integration tests. Ported from
//! `apps/cli/tests/fixtures/builders.ts`; `account` replicates the observable
//! behavior of the harnesses crate's `accountFromMetadata` for the simple
//! `{account_id}` case so history-merge fixtures carry realistic opaque ids.

use tokenwhor_core::types::{AccountRef, AccountSource, SessionUsage};

/// `acct_<24 hex>` — sha256 over the JSON identity tuple
/// `["codex", name, ""]`, exactly like the TS `accountFromMetadata`.
pub fn account(name: &str) -> AccountRef {
    use sha2::{Digest, Sha256};
    let identity = serde_json::to_string(&serde_json::json!(["codex", name, ""])).unwrap();
    let digest = Sha256::digest(identity.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    AccountRef {
        id: format!("acct_{}", &hex[..24]),
        source: AccountSource::Recorded,
    }
}

/// The invariants.test.ts `S()` defaults: a bare session with NO daily and
/// fixed epoch timestamps (invariants.test.ts:35).
pub fn inv_s() -> SessionUsage {
    let mut base = tokenwhor_core::testing::s(0);
    base.id = "x".to_string();
    base.name = "n".to_string();
    base.project = "/p".to_string();
    base.model = "m".to_string();
    base.started_at = 1_700_000_000_000;
    base.last_active_at = 1_700_000_000_000;
    base.cost_usd = Some(0.0);
    base.cost_source = tokenwhor_core::types::CostSource::Estimated;
    base.models = Vec::new();
    base
}

/// `dayOffset(n)` from invariants.test.ts: the local date n days back, at noon.
pub fn day_offset(back: i64) -> String {
    let now = chrono::Local::now();
    let date = now.date_naive() - chrono::Duration::days(back);
    date.format("%Y-%m-%d").to_string()
}

/// `Date.parse(`${day}T12:00:00`)` — local noon of a day key, as epoch ms.
pub fn local_noon_ms(day: &str) -> i64 {
    use chrono::TimeZone;
    let date = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap();
    let dt = date.and_hms_opt(12, 0, 0).unwrap();
    chrono::Local
        .from_local_datetime(&dt)
        .earliest()
        .unwrap()
        .timestamp_millis()
}

/// `Date.parse("...Z")` — a UTC instant, as epoch ms.
pub fn utc_ms(iso: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(iso)
        .unwrap()
        .timestamp_millis()
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}
