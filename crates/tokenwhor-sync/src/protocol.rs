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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesResponse {
    pub protocol_version: u32,
    pub devices: Vec<DeviceInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenameRequest {
    pub name: String,
}
