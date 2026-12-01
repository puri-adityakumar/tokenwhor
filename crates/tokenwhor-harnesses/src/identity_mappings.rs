//! Ported 1:1 from the TS repo's `packages/harnesses/src/identity-mappings.ts`.
//! The file this reads is pointed at by `TOKENWHOR_ACCOUNT_MAPPINGS`.

use std::path::Path;

use serde_json::Value;
use tokenwhor_core::normalize::attribution_coverage;
use tokenwhor_core::types::{AccountSource, HARNESS_IDS, HarnessId, HarnessResult};

use crate::attribution::account_from_metadata;

/// One explicit (harness, session) → account alias mapping
/// (TS `SessionMapping`, identity-mappings.ts:5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMapping {
    pub harness: HarnessId,
    pub session_id: String,
    pub account: String,
}

/// `^[a-zA-Z0-9._-]{1,64}$` and not a credential-shaped prefix. Case
/// sensitive — unlike the recorded-identity checks, this regex has no `/i`
/// flag in TS (identity-mappings.ts:11).
fn valid_alias(alias: &str) -> bool {
    (1..=64).contains(&alias.len())
        && alias
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !alias.starts_with("sk-")
        && !["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]
            .iter()
            .any(|p| alias.starts_with(p))
        && !alias.starts_with("Bearer")
}

/// Explicit session mappings only. A current login must not rewrite old usage
/// (TS `applyAccountMappings`, identity-mappings.ts:16). Sessions that already
/// carry a recorded identity — their own or any model's — are left alone.
///
/// Borrows the result and returns a rebuilt one: the TS `{ ...s, account }`
/// builds new session objects, and on failure the caller keeps the ORIGINAL
/// array (`results.map` throws before the assignment) — borrowing makes that
/// fall-back free.
pub fn apply_account_mappings(
    result: &HarnessResult,
    mappings: &[SessionMapping],
) -> Result<HarnessResult, String> {
    let mut sessions = Vec::with_capacity(result.sessions.len());
    for s in &result.sessions {
        let mapping = mappings
            .iter()
            .find(|m| m.harness == s.harness && m.session_id == s.id);
        let mapping = match mapping {
            Some(m) => m,
            None => {
                sessions.push(s.clone());
                continue;
            }
        };
        let already_identified =
            s.account.is_some() || s.models.iter().any(|m| m.account.is_some());
        if already_identified {
            sessions.push(s.clone());
            continue;
        }
        if !valid_alias(&mapping.account) {
            return Err("Use a non-secret account alias".to_string());
        }
        let recorded = account_from_metadata(
            s.harness.as_str(),
            &serde_json::json!({ "account_id": format!("mapped:{}", mapping.account) }),
        )
        .ok_or_else(|| "Use a non-secret account alias".to_string())?;
        let account = tokenwhor_core::types::AccountRef {
            source: AccountSource::Mapped,
            ..recorded
        };
        let mut mapped = s.clone();
        mapped.account = Some(account.clone());
        for m in &mut mapped.models {
            m.account = Some(account.clone());
        }
        sessions.push(mapped);
    }
    let mut rebuilt = result.clone();
    rebuilt.sessions = sessions;
    if let Some(coverage) = rebuilt.coverage.as_mut() {
        let attribution = attribution_coverage(&rebuilt.sessions);
        coverage.provider_tokens = attribution.provider_tokens;
        coverage.account_tokens = attribution.account_tokens;
        coverage.model_tokens = attribution.model_tokens;
    }
    Ok(rebuilt)
}

/// Read and validate the mapping file (TS `readAccountMappings`,
/// identity-mappings.ts:28). Every invalid shape is a hard error — a mapping
/// file that silently half-loads would rewrite history by accident.
pub fn read_account_mappings(path: &Path) -> Result<Vec<SessionMapping>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let raw: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if raw.get("schemaVersion").and_then(Value::as_i64) != Some(1)
        || !raw.get("sessions").is_some_and(Value::is_array)
    {
        return Err("Invalid account mapping file".to_string());
    }
    let mut mappings = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for entry in raw.get("sessions").unwrap().as_array().unwrap() {
        let harness = entry.get("harness").and_then(Value::as_str);
        let session_id = entry.get("sessionId").and_then(Value::as_str);
        let account = entry.get("account").and_then(Value::as_str);
        let (harness, session_id, account) = match (harness, session_id, account) {
            (Some(h), Some(s), Some(a)) => (h, s, a),
            _ => return Err("Invalid session account mapping".to_string()),
        };
        if !HARNESS_IDS.contains(&harness) || session_id.trim().is_empty() {
            return Err("Invalid session account mapping".to_string());
        }
        if !valid_alias(account) {
            return Err("Use a non-secret account alias".to_string());
        }
        let key = serde_json::to_string(&(harness, session_id)).unwrap_or_default();
        if seen.contains(&key) {
            return Err("Duplicate session account mapping".to_string());
        }
        seen.push(key);
        mappings.push(SessionMapping {
            harness: HarnessId::new(harness),
            session_id: session_id.to_string(),
            account: account.to_string(),
        });
    }
    Ok(mappings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::testing::{r, s};
    use tokenwhor_core::types::AccountRef;

    fn write(path: &Path, body: &str) {
        std::fs::write(path, body).unwrap();
    }

    #[test]
    fn mapping_one_session_never_attributes_other_history_to_the_account() {
        // Ported from the TS backend test (backend.test.ts:660).
        let result = r(vec![s(100), s(200)], "codex");
        let mut one = result.clone();
        one.sessions[0].id = "one".to_string();
        one.sessions[1].id = "two".to_string();
        let mapped = apply_account_mappings(
            &one,
            &[SessionMapping {
                harness: HarnessId::new("codex"),
                session_id: "one".to_string(),
                account: "personal-a".to_string(),
            }],
        )
        .unwrap();
        assert_eq!(
            mapped.sessions[0].account.as_ref().unwrap().source,
            AccountSource::Mapped
        );
        assert!(mapped.sessions[1].account.is_none());
        assert!(mapped.sessions[0].models[0].account.is_some());
    }

    #[test]
    fn recorded_identity_cannot_be_overwritten_by_a_mapping() {
        // Ported from the TS backend test (backend.test.ts:666).
        let known = AccountRef {
            id: "acct_actual".to_string(),
            source: AccountSource::Recorded,
        };
        let mut result = r(vec![s(100)], "codex");
        result.sessions[0].account = Some(known.clone());
        let mapped = apply_account_mappings(
            &result,
            &[SessionMapping {
                harness: HarnessId::new("codex"),
                session_id: "s".to_string(),
                account: "other".to_string(),
            }],
        )
        .unwrap();
        assert_eq!(mapped.sessions[0].account, Some(known));
    }

    #[test]
    fn duplicate_conflicting_mappings_and_secret_shaped_aliases_are_rejected() {
        // Ported from the TS backend test (backend.test.ts:671).
        let dir =
            std::env::temp_dir().join(format!("tokenwhor-mappings-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mapping.json");

        write(
            &path,
            r#"{"schemaVersion":1,"sessions":[
                {"harness":"codex","sessionId":"s","account":"a"},
                {"harness":"codex","sessionId":"s","account":"b"}]}"#,
        );
        assert_eq!(
            read_account_mappings(&path).unwrap_err(),
            "Duplicate session account mapping"
        );

        let bad_alias = || {
            apply_account_mappings(
                &r(vec![s(0)], "codex"),
                &[SessionMapping {
                    harness: HarnessId::new("codex"),
                    session_id: "s".to_string(),
                    account: "person@example.test".to_string(),
                }],
            )
        };
        assert!(bad_alias().is_err());

        write(
            &path,
            r#"{"schemaVersion":1,"sessions":[
                {"harness":"codex","sessionId":"s","account":"sk-fixture-not-a-real-key"}]}"#,
        );
        assert_eq!(
            read_account_mappings(&path).unwrap_err(),
            "Use a non-secret account alias"
        );

        write(
            &path,
            r#"{"schemaVersion":1,"sessions":[{"harness":"codxe","sessionId":"s","account":"a"}]}"#,
        );
        assert_eq!(
            read_account_mappings(&path).unwrap_err(),
            "Invalid session account mapping"
        );

        write(&path, r#"{"sessions":[]}"#);
        assert_eq!(
            read_account_mappings(&path).unwrap_err(),
            "Invalid account mapping file"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
