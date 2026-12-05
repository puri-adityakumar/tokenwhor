use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode},
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokenwhor_core::types::{CostSource, HarnessId, TokenBreakdown};
use tokenwhor_server::{AppState, router};
use tokenwhor_sync::protocol::{
    AccountStatusResponse, DeviceDetailResponse, DevicesResponse, ENROLLMENT_ATTEMPT_HEADER,
    ENROLLMENT_FLOOR_HEADER, Enrollment, PairingCodeCreated, PairingCodesResponse, PullResponse,
    RevokedPairingCodeResponse, UsageSnapshot,
};
use tower::ServiceExt;

async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let (status, _, body) = send(app, request(method, path, token, body, None)).await;
    (status, body)
}

fn request(
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
    attempt: Option<i64>,
) -> Request<Body> {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    if body.is_some() {
        request = request.header("content-type", "application/json");
    }
    if let Some(attempt) = attempt {
        request = request.header(ENROLLMENT_ATTEMPT_HEADER, attempt);
    }
    request
        .body(
            body.map(|v| Body::from(v.to_string()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap()
}

async fn send(app: &axum::Router, request: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 2 * 1024 * 1024).await.unwrap().to_vec();
    (parts.status, parts.headers, bytes)
}
fn decode<T: DeserializeOwned>(bytes: &[u8]) -> T {
    serde_json::from_slice(bytes).unwrap()
}

#[tokio::test]
#[ignore = "requires explicit TOKENWHOR_ISOLATED_TEST_DATABASE_URL for a disposable Postgres database"]
async fn postgres_v1_auth_revision_pull_and_revoke_contract() {
    let database_url = std::env::var("TOKENWHOR_ISOLATED_TEST_DATABASE_URL")
        .expect("set TOKENWHOR_ISOLATED_TEST_DATABASE_URL to a disposable tokenwhor_test database");
    let parsed = database_url
        .parse::<tokio_postgres::Config>()
        .expect("valid isolated test URL");
    let dbname = parsed.get_dbname().unwrap_or_default();
    assert!(
        dbname == "tokenwhor_test" || dbname.starts_with("tokenwhor_test_"),
        "integration URL must name an isolated tokenwhor_test database"
    );

    let owner = "synthetic-owner-token-for-integration-tests-000000";
    let state = AppState::connect(&database_url, owner, None)
        .await
        .expect("test database connection");
    let app = router(state);
    let (status, bytes) = call(
        &app,
        "POST",
        "/v1/enroll",
        Some(owner),
        Some(json!({"protocolVersion":1,"name":"isolated test device"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let enrollment: Enrollment = decode(&bytes);
    let (status, bytes) = call(&app, "POST", "/v1/enroll", Some(owner),
        Some(json!({"protocolVersion":1,"name":"same installation","installationId":enrollment.device.id}))).await;
    assert_eq!(status, StatusCode::OK);
    let rotated: Enrollment = decode(&bytes);
    assert_eq!(rotated.device.id, enrollment.device.id);
    let (status, _) = call(&app, "GET", "/v1/devices", Some(&enrollment.token), None).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "re-enrollment rotates credential"
    );
    let numbered = |name, attempt| {
        request(
            "POST",
            "/v1/enroll",
            Some(owner),
            Some(json!({"protocolVersion":1,"name":name,"installationId":rotated.device.id})),
            Some(attempt),
        )
    };
    // Hold the original request until the replacement has been accepted.
    let delayed = numbered("delayed enrollment", 1);
    let (status, _, bytes) = send(&app, numbered("replacement enrollment", 2)).await;
    assert_eq!(status, StatusCode::OK);
    let enrollment: Enrollment = decode(&bytes);
    assert_eq!(enrollment.device.id, rotated.device.id);
    // An empty final page also advances over roster-only events. Start at
    // this account's current tip even on repeat runs with retained history.
    let mut tip = 0;
    loop {
        let path = format!("/v1/pull?cursor={tip}&limit=200");
        let (status, bytes) = call(&app, "GET", &path, Some(&enrollment.token), None).await;
        assert_eq!(status, StatusCode::OK);
        let page: PullResponse = decode(&bytes);
        tip = page.cursor;
        if page.changes.is_empty() {
            break;
        }
    }
    for request in [delayed, numbered("duplicate enrollment", 2)] {
        let (status, headers, _) = send(&app, request).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(headers[ENROLLMENT_FLOOR_HEADER], "2");
    }
    let path = format!("/v1/pull?cursor={}&limit=200", tip);
    let (status, bytes) = call(&app, "GET", &path, Some(&enrollment.token), None).await;
    assert_eq!(status, StatusCode::OK, "replacement credential still works");
    let after_delayed: PullResponse = decode(&bytes);
    assert_eq!(after_delayed.cursor, tip);
    assert!(after_delayed.devices.contains(&enrollment.device));

    let snapshot = UsageSnapshot {
        key: format!("integration-{}", enrollment.device.id),
        harness: HarnessId::new("codex"),
        model: "test-model".into(),
        model_basis: None,
        started_at: 10,
        last_active_at: 20,
        tokens: TokenBreakdown {
            input: 3,
            output: 4,
            cache_read: 5,
            cache_write: 0,
            reasoning: 0,
        },
        cost_usd: Some(1e-7),
        cost_source: CostSource::Reported,
        models: vec![],
        daily: None,
        day_basis: None,
    };
    let change = json!({"key":snapshot.key,"revision":1,"snapshot":snapshot});
    for _ in 0..2 {
        let (status, _) = call(
            &app,
            "POST",
            "/v1/push",
            Some(&enrollment.token),
            Some(json!({"protocolVersion":1,"changes":[change]})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    let changed_same_revision = json!({"key":format!("integration-{}",enrollment.device.id),"revision":1,"snapshot":{
        "key":format!("integration-{}",enrollment.device.id),"harness":"codex","model":"test-model","modelBasis":null,
        "startedAt":10,"lastActiveAt":20,"tokens":{"input":300,"output":4,"cacheRead":5,"cacheWrite":0,"reasoning":0},
        "costUsd":0.01,"costSource":"reported","models":[],"daily":null,"dayBasis":null
    }});
    let (status, _) = call(
        &app,
        "POST",
        "/v1/push",
        Some(&enrollment.token),
        Some(json!({"protocolVersion":1,"changes":[changed_same_revision]})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let pull_path = format!("/v1/pull?cursor={}&limit=200", tip);
    let (status, bytes) = call(&app, "GET", &pull_path, Some(&enrollment.token), None).await;
    assert_eq!(status, StatusCode::OK);
    let pull: tokenwhor_sync::protocol::PullResponse = decode(&bytes);
    assert!(
        pull.changes
            .iter()
            .any(|change| change.device_id == enrollment.device.id
                && change.change.key == format!("integration-{}", enrollment.device.id))
    );

    let (status, _) = call(&app, "GET", "/health", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "GET", "/health?db=true", None, None).await;
    assert_eq!(status, StatusCode::OK);

    let (status, bytes) = call(&app, "GET", "/v1/status", Some(&enrollment.token), None).await;
    assert_eq!(status, StatusCode::OK);
    let account_status: AccountStatusResponse = decode(&bytes);
    assert!(account_status.active_devices >= 1);
    assert!(account_status.total_sessions >= 1);
    assert!(account_status.cursor > tip);

    let (status, bytes) = call(&app, "GET", "/v1/devices?status=active", Some(owner), None).await;
    assert_eq!(status, StatusCode::OK);
    let active_list: DevicesResponse = decode(&bytes);
    let summary = active_list
        .devices
        .iter()
        .find(|d| d.id == enrollment.device.id)
        .expect("enrolled device listed as active");
    assert!(!summary.revoked);
    assert_eq!(summary.session_count, Some(1));

    let (status, _) = call(&app, "GET", "/v1/devices?status=bogus", Some(owner), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let path = format!("/v1/devices/{}", enrollment.device.id);
    let (status, bytes) = call(&app, "GET", &path, Some(&enrollment.token), None).await;
    assert_eq!(status, StatusCode::OK);
    let detail: DeviceDetailResponse = decode(&bytes);
    assert_eq!(detail.device.id, enrollment.device.id);
    assert_eq!(detail.device.session_count, Some(1));

    let (status, _) = call(
        &app,
        "GET",
        "/v1/devices/nonexistent-device-id",
        Some(owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // One-time pairing codes: owner-only management, case/hyphen-insensitive redeem, no reuse.
    let (status, _) = call(
        &app,
        "POST",
        "/v1/pairing-codes",
        Some(&enrollment.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, bytes) = call(
        &app,
        "POST",
        "/v1/pairing-codes",
        Some(owner),
        Some(json!({"ttlSeconds": 300})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let created: PairingCodeCreated = decode(&bytes);
    assert!(created.expires_at > created.created_at);

    let (status, bytes) = call(&app, "GET", "/v1/pairing-codes", Some(owner), None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: PairingCodesResponse = decode(&bytes);
    assert!(listed.codes.iter().any(|c| c.id == created.id));

    let loose_code = created.code.to_lowercase().replace('-', "");
    let (status, bytes) = call(
        &app,
        "POST",
        "/v1/enroll",
        Some(&loose_code),
        Some(json!({"protocolVersion":1,"name":"paired test device"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let paired: Enrollment = decode(&bytes);
    assert_eq!(paired.device.name, "paired test device");

    let (status, _) = call(
        &app,
        "POST",
        "/v1/enroll",
        Some(&created.code),
        Some(json!({"protocolVersion":1,"name":"reused code device"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "pairing code is one-time");

    let (status, bytes) = call(&app, "GET", "/v1/pairing-codes", Some(owner), None).await;
    assert_eq!(status, StatusCode::OK);
    let listed_after: PairingCodesResponse = decode(&bytes);
    assert!(!listed_after.codes.iter().any(|c| c.id == created.id));

    let (status, bytes) = call(&app, "POST", "/v1/pairing-codes", Some(owner), None).await;
    assert_eq!(status, StatusCode::OK);
    let to_revoke: PairingCodeCreated = decode(&bytes);
    let revoke_path = format!("/v1/pairing-codes/{}", to_revoke.id);
    let (status, bytes) = call(&app, "DELETE", &revoke_path, Some(owner), None).await;
    assert_eq!(status, StatusCode::OK);
    let revoked_code: RevokedPairingCodeResponse = decode(&bytes);
    assert!(revoked_code.revoked);
    let (status, _) = call(&app, "DELETE", &revoke_path, Some(owner), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "POST",
        "/v1/enroll",
        Some(&to_revoke.code),
        Some(json!({"protocolVersion":1,"name":"revoked code device"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = call(
        &app,
        "PATCH",
        &path,
        Some(owner),
        Some(json!({"name":"renamed test device"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "DELETE", &path, Some(owner), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "GET", "/v1/devices", Some(&enrollment.token), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, bytes) = call(&app, "GET", "/v1/devices?status=revoked", Some(owner), None).await;
    assert_eq!(status, StatusCode::OK);
    let revoked_list: DevicesResponse = decode(&bytes);
    assert!(
        revoked_list
            .devices
            .iter()
            .any(|d| d.id == enrollment.device.id && d.revoked)
    );
    let (status, bytes) = call(&app, "GET", "/v1/devices?status=active", Some(owner), None).await;
    assert_eq!(status, StatusCode::OK);
    let active_after: DevicesResponse = decode(&bytes);
    assert!(
        !active_after
            .devices
            .iter()
            .any(|d| d.id == enrollment.device.id)
    );

    // Clean up the paired test device as revoked too.
    let paired_path = format!("/v1/devices/{}", paired.device.id);
    let (status, _) = call(&app, "DELETE", &paired_path, Some(owner), None).await;
    assert_eq!(status, StatusCode::OK);
}
