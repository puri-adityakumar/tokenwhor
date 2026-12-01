//! Ported 1:1 from the TS repo's `packages/harnesses/src/attribution.ts`.

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokenwhor_core::types::AccountRef;

/// First value in `keys` that is present and non-null, mirroring the TS
/// `raw?.a ?? raw?.b ?? …` chain: `??` skips only null/undefined, so a
/// present-but-wrong-type value still wins the chain and then fails the
/// caller's type check.
pub(crate) fn first_present<'a>(raw: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|k| raw.get(k).filter(|v| !v.is_null()))
}

fn nested_present<'a>(raw: &'a Value, object: &str, key: &str) -> Option<&'a Value> {
    raw.get(object)
        .filter(|v| !v.is_null())
        .and_then(|o| o.get(key))
        .filter(|v| !v.is_null())
}

fn as_string(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
}

/// JS truthiness for a JSON value: `[]` and `{}` are truthy in JS; only
/// `null`, `false`, `0`, NaN and `''` are falsy. The TS collectors gate on it
/// (`if (!u)`, `a && b` — e.g. zcode.ts:78, jsonl-agents.ts:84, zed.ts:50).
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `String(v)` for the JSON values a harness payload can hold (numbers and
/// booleans coerce, as in JS). Objects/arrays never appear as real
/// names/ids; `None` lets the caller fall back rather than inventing JS's
/// `[object Object]`.
pub(crate) fn js_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// TS `/^(sk-|gh[pousr]_|Bearer\s)|[\r\n]/i` — a credential-shaped prefix or
/// any embedded line break disqualifies the value as an identity.
fn credential_shaped_or_multiline(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let gh_prefixes = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"];
    let starts_secret = lower.starts_with("sk-")
        || gh_prefixes.iter().any(|p| lower.starts_with(p))
        || (lower.starts_with("bearer") && value.chars().nth(6).is_some_and(char::is_whitespace));
    starts_secret || value.contains('\r') || value.contains('\n')
}

/// Hash only explicitly recorded non-secret identity metadata. Never hash
/// keys (TS `accountFromMetadata`, attribution.ts:5).
pub fn account_from_metadata(harness: &str, raw: &Value) -> Option<AccountRef> {
    let value = first_present(raw, &["account_id", "accountId", "user_id", "userId"])
        .or_else(|| nested_present(raw, "account", "id"))
        .or_else(|| nested_present(raw, "user", "id"))
        .or_else(|| first_present(raw, &["owner"]))?;
    // The chain stops at the first present value; if it is not a string the
    // whole lookup yields nothing — a non-string id is not an id.
    let value = as_string(Some(value))?;
    // `!value.trim()` — whitespace-only is empty; the identity keeps the raw
    // (untrimmed) value. Length is UTF-16 units in TS; encode_utf16 matches.
    if value.trim().is_empty() || value.encode_utf16().count() > 256 {
        return None;
    }
    if credential_shaped_or_multiline(value) {
        return None;
    }
    let organization = match first_present(raw, &["organization_id", "organizationId"]) {
        Some(v) => as_string(Some(v)).unwrap_or(""),
        None => "",
    };
    let identity = serde_json::to_string(&(harness, value, organization)).ok()?;
    let digest = Sha256::digest(identity.as_bytes());
    Some(AccountRef {
        id: format!("acct_{}", hex_prefix(&digest, 24)),
        source: tokenwhor_core::types::AccountSource::Recorded,
    })
}

/// First `len` hex characters of the digest (TS `.digest('hex').slice(0, n)`).
fn hex_prefix(bytes: &[u8], len: usize) -> String {
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    hex[..len].to_string()
}

/// Protocol labels such as "openai-compatible" do not identify the upstream
/// (TS `upstreamFromMetadata`, attribution.ts:16). Routing evidence (the
/// endpoint) beats provider fields; a suffix match never matches an attacker
/// subdomain that merely CONTAINS the name.
pub fn upstream_from_metadata(raw: &Value) -> Option<String> {
    let endpoint =
        first_present(raw, &["baseUrl", "base_url", "billing_base_url"]).and_then(Value::as_str);
    if let Some(endpoint) = endpoint
        && let Ok(url) = url::Url::parse(endpoint)
        && matches!(url.scheme(), "http" | "https")
        && let Some(host) = url.host_str()
    {
        if host == "api.gmi-serving.com" || host.ends_with(".gmi-serving.com") {
            return Some("gmi".to_string());
        }
        if host == "api.fireworks.ai" || host.ends_with(".fireworks.ai") {
            return Some("fireworks-ai".to_string());
        }
        if host == "openrouter.ai" || host.ends_with(".openrouter.ai") {
            return Some("openrouter".to_string());
        }
        if host == "api.openai.com" {
            return Some("openai".to_string());
        }
        if host == "api.anthropic.com" {
            return Some("anthropic".to_string());
        }
    }
    // invalid endpoint, no upstream evidence — fall through to the fields
    let provider = first_present(
        raw,
        &[
            "upstream",
            "model_provider",
            "providerID",
            "providerId",
            "billing_provider",
            "provider",
        ],
    )?;
    let provider = as_string(Some(provider))?;
    if provider.trim().is_empty() {
        return None;
    }
    let key = provider.trim().to_lowercase();
    if matches!(
        key.as_str(),
        "openai-compatible" | "openai_compatible" | "generic-chat-completion-api"
    ) {
        return None;
    }
    let alias = match key.as_str() {
        "gmi-cloud" => Some("gmi"),
        "fireworks" => Some("fireworks-ai"),
        "fireworks ai" => Some("fireworks-ai"),
        _ => None,
    };
    Some(alias.unwrap_or(&key).to_string())
}

/// Per-request accumulator key: all three attribution dimensions form the key
/// (TS `attributionKey`, attribution.ts:37). Byte-identical to the TS
/// `JSON.stringify([provider ?? null, model, account?.id ?? null])`.
pub fn attribution_key(
    provider: Option<&str>,
    model: &str,
    account: Option<&AccountRef>,
) -> String {
    serde_json::to_string(&(provider, model, account.map(|a| a.id.as_str()))).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn metadata(v: Value) -> Value {
        v
    }

    #[test]
    fn upstream_inference_uses_routing_evidence_never_compat_labels_or_credentials() {
        // Ported from the TS backend test (backend.test.ts:89).
        assert_eq!(
            upstream_from_metadata(&metadata(json!({ "provider": "openai-compatible" }))),
            None
        );
        assert_eq!(
            upstream_from_metadata(&metadata(json!({
                "provider": "openai",
                "baseUrl": "https://api.gmi-serving.com/v1",
                "apiKey": "fixture-not-a-real-key"
            })))
            .as_deref(),
            Some("gmi")
        );
        assert_eq!(
            upstream_from_metadata(&metadata(json!({
                "baseUrl": "https://api.gmi-serving.com.attacker.example/v1"
            }))),
            None
        );
        assert_eq!(
            upstream_from_metadata(&metadata(json!({ "apiKey": "fixture-not-a-real-key" }))),
            None
        );
    }

    #[test]
    fn upstream_field_aliases_and_endpoint_variants_resolve() {
        assert_eq!(
            upstream_from_metadata(&metadata(json!({ "provider": "gmi-cloud" }))).as_deref(),
            Some("gmi")
        );
        assert_eq!(
            upstream_from_metadata(&metadata(json!({ "provider": "fireworks" }))).as_deref(),
            Some("fireworks-ai")
        );
        assert_eq!(
            upstream_from_metadata(&metadata(json!({ "provider": "Fireworks AI" }))).as_deref(),
            Some("fireworks-ai")
        );
        assert_eq!(
            upstream_from_metadata(&metadata(json!({ "provider": "  " }))),
            None
        );
        assert_eq!(upstream_from_metadata(&metadata(json!({}))), None);
        // endpoint evidence wins over a generic provider field
        assert_eq!(
            upstream_from_metadata(&metadata(json!({
                "provider": "custom-gateway",
                "base_url": "https://api.anthropic.com"
            })))
            .as_deref(),
            Some("anthropic")
        );
        // an unparseable endpoint falls through to the fields, like URL() throwing
        assert_eq!(
            upstream_from_metadata(&metadata(json!({
                "baseUrl": "not a url",
                "provider": "nebius"
            })))
            .as_deref(),
            Some("nebius")
        );
        // port and userinfo do not confuse the host extraction
        assert_eq!(
            upstream_from_metadata(&metadata(
                json!({ "baseUrl": "https://openrouter.ai/api/v1" })
            ))
            .as_deref(),
            Some("openrouter")
        );
    }

    #[test]
    fn invalid_ports_and_non_http_schemes_do_not_override_provider_metadata() {
        for endpoint in [
            "https://api.openai.com:invalid/v1",
            "ftp://api.openai.com/v1",
        ] {
            assert_eq!(
                upstream_from_metadata(&json!({ "baseUrl": endpoint, "provider": "nebius" })),
                Some("nebius".into())
            );
        }
    }

    #[test]
    fn identities_are_stable_opaque_org_scoped_and_never_taken_from_keys() {
        // Ported from the TS backend test (backend.test.ts:96).
        let a = account_from_metadata("codex", &metadata(json!({ "account_id": "a" })));
        let a2 = account_from_metadata("codex", &metadata(json!({ "account_id": "a" })));
        let b = account_from_metadata("codex", &metadata(json!({ "account_id": "b" })));
        assert_eq!(a, a2);
        assert_ne!(a.unwrap().id, b.unwrap().id);
        // byte-exact parity with the TS implementation (verified against
        // reference bun): same inputs hash to the same ids, so account
        // mappings and retained history stay consistent across the rewrite
        assert_eq!(
            account_from_metadata(
                "codex",
                &metadata(json!({ "account_id": "a", "organization_id": "one" }))
            )
            .unwrap()
            .id,
            "acct_462ebd34cffe2e04936e0c5d"
        );
        assert_eq!(
            account_from_metadata("codex", &metadata(json!({ "account_id": "a" })))
                .unwrap()
                .id,
            "acct_9f3d158db9d9a176743b64bf"
        );
        assert_eq!(
            account_from_metadata(
                "zcode",
                &metadata(json!({ "account_id": "mapped:personal-a" }))
            )
            .unwrap()
            .id,
            "acct_1769c78ec31f1f82a0209870"
        );
        // organization scope changes the hash
        assert_ne!(
            account_from_metadata(
                "codex",
                &metadata(json!({ "account_id": "a", "organization_id": "one" }))
            )
            .unwrap()
            .id,
            account_from_metadata(
                "codex",
                &metadata(json!({ "account_id": "a", "organization_id": "two" }))
            )
            .unwrap()
            .id
        );
        assert_eq!(
            account_from_metadata(
                "codex",
                &metadata(json!({ "apiKey": "fixture-not-a-real-key" }))
            ),
            None
        );
        assert_eq!(
            account_from_metadata(
                "codex",
                &metadata(json!({ "account_id": "sk-not-a-real-key" }))
            ),
            None
        );
        let opaque = account_from_metadata(
            "codex",
            &metadata(json!({ "account_id": "person@example.test" })),
        )
        .unwrap();
        assert!(!serde_json::to_string(&opaque).unwrap().contains("person@"));
        assert!(opaque.id.starts_with("acct_"));
        assert_eq!(opaque.id.len(), "acct_".len() + 24);
    }

    #[test]
    fn identity_lookup_follows_the_ts_key_chain_and_rejects_malformed_values() {
        // camelCase and nested fallbacks (attribution.ts:6-7)
        assert!(account_from_metadata("codex", &metadata(json!({ "accountId": "x" }))).is_some());
        assert!(account_from_metadata("codex", &metadata(json!({ "user_id": "x" }))).is_some());
        assert!(account_from_metadata("codex", &metadata(json!({ "userId": "x" }))).is_some());
        assert!(
            account_from_metadata("codex", &metadata(json!({ "user": { "id": "x" } }))).is_some()
        );
        assert!(
            account_from_metadata("codex", &metadata(json!({ "account": { "id": "x" } })))
                .is_some()
        );
        assert!(account_from_metadata("codex", &metadata(json!({ "owner": "x" }))).is_some());
        // the chain stops at the first PRESENT value; a non-string id is not an id
        assert_eq!(
            account_from_metadata(
                "codex",
                &metadata(json!({ "account_id": 42, "user_id": "x" }))
            ),
            None
        );
        // non-string organization falls back to '' instead of poisoning the hash
        assert!(
            account_from_metadata(
                "codex",
                &metadata(json!({ "account_id": "a", "organization_id": 7 }))
            )
            .is_some()
        );
        // whitespace-only, too long, multiline, and other secret prefixes are rejected
        assert_eq!(
            account_from_metadata("codex", &metadata(json!({ "account_id": "   " }))),
            None
        );
        assert_eq!(
            account_from_metadata("codex", &metadata(json!({ "account_id": "a\nb" }))),
            None
        );
        assert_eq!(
            account_from_metadata("codex", &metadata(json!({ "account_id": "ghp_fixture" }))),
            None
        );
        assert_eq!(
            account_from_metadata("codex", &metadata(json!({ "account_id": "Bearer x" }))),
            None
        );
        assert_eq!(
            account_from_metadata("codex", &metadata(json!({ "account_id": "x".repeat(257) }))),
            None
        );
        assert!(
            account_from_metadata("codex", &metadata(json!({ "account_id": "x".repeat(256) })))
                .is_some()
        );
    }

    #[test]
    fn attribution_key_is_the_ts_json_shape() {
        let acct = account_from_metadata("codex", &metadata(json!({ "account_id": "a" }))).unwrap();
        assert_eq!(attribution_key(None, "m", None), "[null,\"m\",null]");
        assert_eq!(
            attribution_key(Some("gmi"), "m", Some(&acct)),
            format!("[\"gmi\",\"m\",\"{}\"]", acct.id)
        );
        // empty provider is falsy in the display path but NOT nullish here:
        // TS `provider ?? null` keeps '' — the buckets stay distinct.
        assert_eq!(attribution_key(Some(""), "m", None), "[\"\",\"m\",null]");
    }
}
