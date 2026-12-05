//! Privacy-reduced snapshots, not raw logs or additive token deltas.
use serde::{Deserialize, Serialize};
use tokenwhor_core::types::{
    CostSource, DayBasis, DaySlice, HarnessId, ModelBasis, TokenBreakdown,
};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_BATCH_SIZE: usize = 200;
pub const ENROLLMENT_ATTEMPT_HEADER: &str = "x-tokenwhor-enrollment-attempt";
pub const ENROLLMENT_FLOOR_HEADER: &str = "x-tokenwhor-enrollment-floor";

pub fn parse_enrollment_attempt(value: &str) -> Option<i64> {
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|attempt| *attempt > 0)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageModel {
    pub model: String,
    pub provider: Option<String>,
    pub tokens: TokenBreakdown,
    pub cost_usd: Option<f64>,
    pub cost_source: CostSource,
    pub api_calls: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageSnapshot {
    /// Opaque local hash; no raw session/account identifiers.
    pub key: String,
    pub harness: HarnessId,
    pub model: String,
    pub model_basis: Option<ModelBasis>,
    pub started_at: i64,
    pub last_active_at: i64,
    pub tokens: TokenBreakdown,
    pub cost_usd: Option<f64>,
    pub cost_source: CostSource,
    pub models: Vec<UsageModel>,
    pub daily: Option<Vec<DaySlice>>,
    pub day_basis: Option<DayBasis>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncChange {
    pub key: String,
    pub revision: i64,
    /// None is a versioned deletion; downloaded rows are never re-enqueued.
    pub snapshot: Option<UsageSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushRequest {
    pub protocol_version: u32,
    pub changes: Vec<SyncChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeAck {
    pub key: String,
    pub revision: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushResponse {
    pub protocol_version: u32,
    pub acknowledged: Vec<ChangeAck>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub last_sync_at: Option<i64>,
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteChange {
    pub cursor: i64,
    pub device_id: String,
    pub change: SyncChange,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullResponse {
    pub protocol_version: u32,
    pub cursor: i64,
    pub has_more: bool,
    pub devices: Vec<DeviceInfo>,
    pub changes: Vec<RemoteChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnrollRequest {
    pub protocol_version: u32,
    pub name: String,
    /// Stable local identity permits owner-authorized credential rotation.
    #[serde(default)]
    pub installation_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Enrollment {
    pub protocol_version: u32,
    pub device: DeviceInfo,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSummary {
    pub id: String,
    pub name: String,
    pub last_sync_at: Option<i64>,
    pub revoked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesResponse {
    pub protocol_version: u32,
    pub devices: Vec<DeviceSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDetailResponse {
    pub protocol_version: u32,
    pub device: DeviceSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatusResponse {
    pub protocol_version: u32,
    pub active_devices: i64,
    pub revoked_devices: i64,
    pub total_sessions: i64,
    pub last_sync_at: Option<i64>,
    pub cursor: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreatePairingCodeRequest {
    #[serde(default)]
    pub ttl_seconds: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCodeCreated {
    pub protocol_version: u32,
    pub id: String,
    pub code: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCodeInfo {
    pub id: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCodesResponse {
    pub protocol_version: u32,
    pub codes: Vec<PairingCodeInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevokedPairingCodeResponse {
    pub protocol_version: u32,
    pub id: String,
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenameRequest {
    pub name: String,
}

/// 32-symbol unambiguous alphabet for one-time pairing codes (5 bits per character).
pub const PAIRING_CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
pub const PAIRING_CODE_LEN: usize = 12;

/// Normalize a human-entered pairing code (strip whitespace and hyphens, uppercase).
/// Returns `None` if the result is not 12 symbols from `PAIRING_CODE_ALPHABET`.
pub fn normalize_pairing_code(raw: &str) -> Option<String> {
    let mut normalized = String::with_capacity(PAIRING_CODE_LEN);
    for ch in raw.chars() {
        if ch.is_ascii_whitespace() || ch == '-' {
            continue;
        }
        if !ch.is_ascii() {
            return None;
        }
        let upper = ch.to_ascii_uppercase() as u8;
        if !PAIRING_CODE_ALPHABET.contains(&upper) {
            return None;
        }
        normalized.push(upper as char);
        if normalized.len() > PAIRING_CODE_LEN {
            return None;
        }
    }
    (normalized.len() == PAIRING_CODE_LEN).then_some(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_code_alphabet_has_32_unique_unambiguous_symbols() {
        let mut seen = std::collections::HashSet::new();
        for &b in PAIRING_CODE_ALPHABET {
            assert!(seen.insert(b), "duplicate symbol {}", b as char);
            assert!(!b"01IO".contains(&b));
        }
        assert_eq!(seen.len(), 32);
    }

    #[test]
    fn normalize_pairing_code_accepts_formatted_and_rejects_invalid() {
        assert_eq!(
            normalize_pairing_code("k7m9-p2qx-4r8v").as_deref(),
            Some("K7M9P2QX4R8V")
        );
        assert_eq!(
            normalize_pairing_code("  K7M9 P2QX 4R8V  ").as_deref(),
            Some("K7M9P2QX4R8V")
        );
        assert!(normalize_pairing_code("K7M9-P2QX").is_none());
        assert!(normalize_pairing_code("K7M9-P2QX-4R8V-AAAA").is_none());
        assert!(normalize_pairing_code("0000-1111-OOOO").is_none());
    }
}
