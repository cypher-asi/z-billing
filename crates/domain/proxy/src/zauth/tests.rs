//! Tests of aura-gateway's zauth sign-in and of the z-billing calls that use
//! it, against a mock zauth and a mock z-billing on one local server.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

use super::*;
use crate::billing;

const MACHINE_ID: &str = "0b6c2a7e-3f4d-4b8a-9c1e-2d3f4a5b6c7d";
const IDENTITY_ID: &str = "6e1f6a3c-6f5e-4c43-9a59-6d7d9f1f2a10";
const SESSION_ID: &str = "5a0c3b8e-1d2f-4e6a-8b7c-9d0e1f2a3b4c";

fn machine_id() -> Uuid {
    Uuid::parse_str(MACHINE_ID).unwrap()
}

// ---------------------------------------------------------------------------
// Signing
// ---------------------------------------------------------------------------

/// The JSON and canonical bytes zauth's own `zid-crypto` produces for this
/// challenge (printed with `canonicalize_challenge` at zauth `07a7dc6`).
const ZAUTH_CHALLENGE_JSON: &str = r#"{"challenge_id":"11111111-2222-4333-8444-555555555555","entity_id":"66666666-7777-4888-9999-aaaaaaaaaaaa","entity_type":"Machine","purpose":"authentication","aud":"zero-id.cypher.io","iat":1797000000,"exp":1797000060,"nonce":[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31],"used":false}"#;
const ZAUTH_CANONICAL_HEX: &str = "011111111122224333844455555555555566666666777748889999aaaaaaaaaaaa0161757468656e7469636174696f6e00007a65726f2d69642e6379706865722e696f000000000000000000000000000000000000006b1c0b40000000006b1c0b7c000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[test]
fn canonical_challenge_matches_zauth_byte_for_byte() {
    let challenge = Challenge::from_base64(&b64(ZAUTH_CHALLENGE_JSON.as_bytes())).unwrap();
    assert_eq!(
        hex::encode(canonicalize_challenge(&challenge)),
        ZAUTH_CANONICAL_HEX
    );
}

fn challenge_for(machine: Uuid) -> String {
    let json = json!({
        "challenge_id": Uuid::new_v4(),
        "entity_id": machine,
        "entity_type": "Machine",
        "purpose": "authentication",
        "aud": "cypher",
        "iat": 1_797_000_000u64,
        "exp": 1_797_000_060u64,
        "nonce": (0..32).collect::<Vec<u8>>(),
        "used": false,
    });
    b64(&serde_json::to_vec(&json).unwrap())
}

fn zid_signer() -> ZidMachineSigner {
    ZidMachineSigner::from_hex_seed(
        &"07".repeat(32),
        Uuid::parse_str(IDENTITY_ID).unwrap(),
        machine_id(),
        0,
    )
    .unwrap()
}

#[test]
fn zid_signature_verifies_under_zauths_machine_challenge_context() {
    let signer = zid_signer();
    let challenge_b64 = challenge_for(machine_id());
    let signature_hex = signer.sign_challenge(&challenge_b64).unwrap();

    let signature = zid::Signature::from_bytes(&hex::decode(signature_hex).unwrap()).unwrap();
    let message = canonicalize_challenge(&Challenge::from_base64(&challenge_b64).unwrap());
    let context = machine_challenge_context().unwrap();
    signer
        .public_key()
        .verify(&context, &message, &signature)
        .expect("zauth verifies this signature");

    // Another purpose does not verify: the context is what zauth checks.
    let other =
        zid::SigningContext::new(zid::SigningRole::Machine, "zauth-freeze-approval").unwrap();
    assert!(signer
        .public_key()
        .verify(&other, &message, &signature)
        .is_err());
}

#[test]
fn zid_signer_refuses_a_challenge_for_another_machine() {
    let error = zid_signer()
        .sign_challenge(&challenge_for(Uuid::new_v4()))
        .unwrap_err();
    assert!(error.0.contains("not signing"), "{error}");
}

#[test]
fn a_seed_that_is_not_32_hex_bytes_is_refused() {
    for bad in ["", "07", &"zz".repeat(32), &"07".repeat(33)] {
        assert!(
            ZidMachineSigner::from_hex_seed(bad, Uuid::new_v4(), machine_id(), 0).is_err(),
            "{bad:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Mock zauth + z-billing
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Mock {
    challenges: AtomicUsize,
    logins: AtomicUsize,
    refreshes: AtomicUsize,
    issued: AtomicUsize,
    /// Lifetime of issued tokens in seconds (0 means 900).
    token_lifetime: AtomicI64,
    /// HTTP status of the login and refresh endpoints (0 means 200).
    login_status: AtomicU16,
    refresh_status: AtomicU16,
    /// Audience stamped into issued tokens (None means `["z-billing"]`).
    token_aud: Mutex<Option<Value>>,
    login_bodies: Mutex<Vec<Value>>,
    refresh_bodies: Mutex<Vec<Value>>,
    /// Statuses z-billing answers, in order; 200 once empty.
    billing_statuses: Mutex<VecDeque<u16>>,
    billing_calls: Mutex<Vec<BillingCall>>,
}

/// Everything z-billing may receive besides the bearer token: no shared
/// key, service name or cookie.
const PLAIN_HEADERS: &[&str] = &[
    "authorization",
    "host",
    "accept",
    "accept-encoding",
    "content-type",
    "content-length",
    "user-agent",
];

#[derive(Clone, Debug)]
struct BillingCall {
    path: String,
    authorization: Option<String>,
    other_auth_headers: Vec<String>,
    body: Value,
}

impl Mock {
    fn issue_token(&self) -> (String, String) {
        let n = self.issued.fetch_add(1, Ordering::SeqCst) + 1;
        let lifetime = match self.token_lifetime.load(Ordering::SeqCst) {
            0 => 900,
            s => s,
        };
        let aud = self
            .token_aud
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| json!(["z-billing"]));
        let claims = json!({
            "sub": IDENTITY_ID,
            "aud": aud,
            "exp": now_secs() + lifetime,
            "jti": format!("token-{n}"),
        });
        let enc = |v: &Value| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(v).unwrap())
        };
        let token = format!(
            "{}.{}.sig",
            enc(&json!({"alg": "EdDSA", "typ": "JWT"})),
            enc(&claims)
        );
        (token, format!("refresh-{n}"))
    }

    fn calls(&self) -> Vec<BillingCall> {
        self.billing_calls.lock().unwrap().clone()
    }

    fn status(code: &AtomicU16) -> StatusCode {
        match code.load(Ordering::SeqCst) {
            0 => StatusCode::OK,
            c => StatusCode::from_u16(c).unwrap(),
        }
    }
}

type Shared = Arc<Mock>;

async fn challenge(
    State(mock): State<Shared>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    mock.challenges.fetch_add(1, Ordering::SeqCst);
    let machine = Uuid::parse_str(query.get("machine_id").unwrap()).unwrap();
    Json(json!({
        "challenge_id": Uuid::new_v4(),
        "challenge": challenge_for(machine),
        "expires_at": "2027-01-01T00:00:00Z",
    }))
}

async fn login(State(mock): State<Shared>, Json(body): Json<Value>) -> Response {
    mock.logins.fetch_add(1, Ordering::SeqCst);
    mock.login_bodies.lock().unwrap().push(body);
    let status = Mock::status(&mock.login_status);
    if status != StatusCode::OK {
        return (status, "zauth says no").into_response();
    }
    let (access_token, refresh_token) = mock.issue_token();
    Json(json!({
        "access_token": access_token,
        "refresh_token": refresh_token,
        "session_id": SESSION_ID,
        "machine_id": MACHINE_ID,
        "expires_at": "2027-01-01T00:00:00Z",
    }))
    .into_response()
}

async fn refresh(State(mock): State<Shared>, Json(body): Json<Value>) -> Response {
    mock.refreshes.fetch_add(1, Ordering::SeqCst);
    mock.refresh_bodies.lock().unwrap().push(body);
    let status = Mock::status(&mock.refresh_status);
    if status != StatusCode::OK {
        return (status, "refresh refused").into_response();
    }
    let (access_token, refresh_token) = mock.issue_token();
    Json(json!({
        "access_token": access_token,
        "refresh_token": refresh_token,
        "expires_at": "2027-01-01T00:00:00Z",
    }))
    .into_response()
}

fn record_billing(mock: &Mock, path: &str, headers: &HeaderMap, body: Value) -> StatusCode {
    let header = |name: &str| {
        headers
            .get(name)
            .map(|v| v.to_str().unwrap_or_default().to_string())
    };
    mock.billing_calls.lock().unwrap().push(BillingCall {
        path: path.to_string(),
        authorization: header("authorization"),
        other_auth_headers: headers
            .keys()
            .map(|name| name.as_str().to_string())
            .filter(|name| !PLAIN_HEADERS.contains(&name.as_str()))
            .collect(),
        body,
    });
    let status = mock
        .billing_statuses
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or(200);
    StatusCode::from_u16(status).unwrap()
}

async fn usage_check(
    State(mock): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    match record_billing(&mock, "/v1/usage/check", &headers, body) {
        StatusCode::OK => Json(json!({
            "sufficient": true,
            "balance_cents": 1000,
            "required_cents": 3,
        }))
        .into_response(),
        status => (status, "billing refused").into_response(),
    }
}

async fn usage(
    State(mock): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    match record_billing(&mock, "/v1/usage", &headers, body) {
        StatusCode::OK => Json(json!({
            "success": true,
            "balance_cents": 997,
            "cost_cents": 3,
            "transaction_id": "txn_test",
        }))
        .into_response(),
        status => (status, "billing refused").into_response(),
    }
}

struct Harness {
    mock: Shared,
    url: String,
    auth: BillingAuth,
    http: reqwest::Client,
}

async fn harness() -> Harness {
    harness_with(Mock::default()).await
}

async fn harness_with(mock: Mock) -> Harness {
    let mock = Arc::new(mock);
    let app = Router::new()
        .route(DEFAULT_CHALLENGE_PATH, get(challenge))
        .route(DEFAULT_LOGIN_PATH, post(login))
        .route(DEFAULT_REFRESH_PATH, post(refresh))
        .route("/v1/usage/check", post(usage_check))
        .route("/v1/usage", post(usage))
        .with_state(Arc::clone(&mock));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    });

    let http = reqwest::Client::new();
    let auth = BillingAuth::zauth(
        http.clone(),
        ZauthConfig::new(format!("{url}/"), machine_id()),
        Arc::new(FakeSigner),
    );
    Harness {
        mock,
        url,
        auth,
        http,
    }
}

/// Checks the challenge is for our machine and answers a fixed signature;
/// the real zid signature is covered above.
struct FakeSigner;

impl ChallengeSigner for FakeSigner {
    fn sign_challenge(&self, challenge_b64: &str) -> Result<String, ZauthError> {
        let challenge = Challenge::from_base64(challenge_b64)?;
        assert_eq!(challenge.entity_id, machine_id());
        Ok("ab".repeat(8))
    }
}

impl Harness {
    async fn check(&self) -> Result<billing::CheckBalanceResponse, aura_router_core::AppError> {
        billing::check_credits(
            &self.http,
            &self.url,
            &self.auth,
            "user-1",
            0,
            Some("anthropic"),
            Some("aura-claude-opus-5"),
        )
        .await
    }

    fn scripted(&self, statuses: &[u16]) {
        self.mock
            .billing_statuses
            .lock()
            .unwrap()
            .extend(statuses.iter().copied());
    }

    fn logins(&self) -> usize {
        self.mock.logins.load(Ordering::SeqCst)
    }

    fn refreshes(&self) -> usize {
        self.mock.refreshes.load(Ordering::SeqCst)
    }
}

fn bearer(call: &BillingCall) -> &str {
    call.authorization
        .as_deref()
        .and_then(|v| v.strip_prefix("Bearer "))
        .expect("Authorization: Bearer <token>")
}

fn assert_billing_unavailable(error: aura_router_core::AppError) {
    assert!(
        matches!(error, aura_router_core::AppError::BillingError(_)),
        "{error:?}"
    );
    let response = error.into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

// ---------------------------------------------------------------------------
// Token header, cache and refresh
// ---------------------------------------------------------------------------

#[tokio::test]
async fn check_sends_the_zauth_token_as_bearer_and_the_body_unchanged() {
    let h = harness().await;
    let balance = h.check().await.expect("check succeeds");
    assert!(balance.sufficient);

    let calls = h.mock.calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.path, "/v1/usage/check");
    let claims = token_claims(bearer(call)).unwrap();
    assert!(claims.aud.unwrap().contains("z-billing"));
    assert!(
        call.other_auth_headers.is_empty(),
        "only the bearer token authenticates: {:?}",
        call.other_auth_headers
    );
    assert_eq!(
        call.body,
        json!({
            "user_id": "user-1",
            "required_cents": 0,
            "provider": "anthropic",
            "model": "aura-claude-opus-5",
        })
    );

    // The login is the machine-key login, asking for z-billing.
    let login = h.mock.login_bodies.lock().unwrap()[0].clone();
    assert_eq!(login["machine_id"], MACHINE_ID);
    assert_eq!(login["signature"], "ab".repeat(8));
    assert_eq!(login["audience"], "z-billing");
    assert!(login["challenge_id"].is_string());
    assert_eq!(h.mock.challenges.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn usage_report_sends_the_zauth_token_as_bearer() {
    let h = harness().await;
    billing::report_usage(
        &h.http,
        &h.url,
        &h.auth,
        "evt-1",
        "user-1",
        "anthropic",
        "aura-claude-opus-5",
        10,
        20,
        Some(3),
        None,
    )
    .await
    .expect("usage report succeeds");

    let calls = h.mock.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, "/v1/usage");
    bearer(&calls[0]);
    assert!(calls[0].other_auth_headers.is_empty());
    assert_eq!(calls[0].body["event_id"], "evt-1");
    assert_eq!(calls[0].body["cost_cents"], 3);
}

#[tokio::test]
async fn the_token_is_cached_across_calls() {
    let h = harness().await;
    for _ in 0..3 {
        h.check().await.unwrap();
    }
    assert_eq!(h.logins(), 1);
    assert_eq!(h.refreshes(), 0);
    let calls = h.mock.calls();
    assert!(calls.iter().all(|c| bearer(c) == bearer(&calls[0])));
}

#[tokio::test]
async fn concurrent_callers_share_one_sign_in() {
    let h = harness().await;
    let results = futures_util::future::join_all((0..8).map(|_| h.auth.token())).await;
    assert!(results.iter().all(Result::is_ok));
    assert_eq!(h.logins(), 1);
}

#[tokio::test]
async fn a_token_near_expiry_is_refreshed_before_use() {
    // 45 s left: inside the 60 s renewal window, above the 30 s floor.
    let mock = Mock::default();
    mock.token_lifetime.store(45, Ordering::SeqCst);
    let h = harness_with(mock).await;

    h.check().await.unwrap();
    h.mock.token_lifetime.store(900, Ordering::SeqCst);
    h.check().await.unwrap();

    assert_eq!(h.logins(), 1);
    assert_eq!(h.refreshes(), 1);
    let refresh = h.mock.refresh_bodies.lock().unwrap()[0].clone();
    assert_eq!(
        refresh,
        json!({
            "refresh_token": "refresh-1",
            "session_id": SESSION_ID,
            "machine_id": MACHINE_ID,
        })
    );
    let calls = h.mock.calls();
    assert_ne!(
        bearer(&calls[0]),
        bearer(&calls[1]),
        "the refreshed token is sent"
    );

    // The refreshed 900 s token is cached.
    h.check().await.unwrap();
    assert_eq!(h.refreshes(), 1);
    assert_eq!(h.logins(), 1);
}

#[tokio::test]
async fn a_failed_refresh_falls_back_to_a_new_login() {
    let mock = Mock::default();
    mock.token_lifetime.store(45, Ordering::SeqCst);
    mock.refresh_status.store(401, Ordering::SeqCst);
    let h = harness_with(mock).await;

    h.check().await.unwrap();
    h.check().await.unwrap();

    assert_eq!(h.refreshes(), 1);
    assert_eq!(h.logins(), 2);
    let calls = h.mock.calls();
    assert_ne!(bearer(&calls[0]), bearer(&calls[1]));
}

#[tokio::test]
async fn the_cached_token_is_used_while_zauth_is_down_if_it_has_time_left() {
    let mock = Mock::default();
    mock.token_lifetime.store(45, Ordering::SeqCst);
    let h = harness_with(mock).await;
    h.check().await.unwrap();

    h.mock.refresh_status.store(500, Ordering::SeqCst);
    h.mock.login_status.store(500, Ordering::SeqCst);
    h.check().await.expect("old token still has 45 s");

    let calls = h.mock.calls();
    assert_eq!(bearer(&calls[0]), bearer(&calls[1]));
}

#[tokio::test]
async fn a_token_with_30_seconds_or_less_is_never_used() {
    let mock = Mock::default();
    mock.token_lifetime.store(20, Ordering::SeqCst);
    let h = harness_with(mock).await;
    let error = h.auth.token().await.unwrap_err();
    assert!(error.0.contains("expires in"), "{error}");
}

// ---------------------------------------------------------------------------
// 401, 403, 503 and zauth failures
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_401_gets_a_new_token_and_retries_once() {
    let h = harness().await;
    h.scripted(&[401]);

    h.check().await.expect("the retry succeeds");

    let calls = h.mock.calls();
    assert_eq!(calls.len(), 2);
    assert_ne!(
        bearer(&calls[0]),
        bearer(&calls[1]),
        "retried with a new token"
    );
    assert_eq!(calls[0].body, calls[1].body);
    assert_eq!(h.logins(), 2, "a fresh challenge login, not a refresh");
    assert_eq!(h.refreshes(), 0);
}

#[tokio::test]
async fn a_second_401_is_billing_unavailable_without_a_third_try() {
    let h = harness().await;
    h.scripted(&[401, 401, 200]);

    assert_billing_unavailable(h.check().await.unwrap_err());
    assert_eq!(h.mock.calls().len(), 2);
    assert_eq!(h.logins(), 2);
}

#[tokio::test]
async fn a_401_on_the_usage_report_is_retried_once_too() {
    let h = harness().await;
    h.scripted(&[401]);
    billing::report_image_usage(
        &h.http,
        &h.url,
        &h.auth,
        "evt-2",
        "user-1",
        "openai",
        "gpt-image-2",
        4,
    )
    .await
    .expect("the retry succeeds");
    let calls = h.mock.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|c| c.path == "/v1/usage"));
    assert_ne!(bearer(&calls[0]), bearer(&calls[1]));
}

#[tokio::test]
async fn a_403_is_not_retried_and_keeps_the_token() {
    let h = harness().await;
    h.scripted(&[403]);

    let error = h.check().await.unwrap_err();
    assert!(error.to_string().contains("403"), "{error}");
    assert_billing_unavailable(error);
    assert_eq!(h.mock.calls().len(), 1, "no retry on 403");
    assert_eq!(h.logins(), 1);

    // The token itself was fine: the next call reuses it.
    h.check().await.unwrap();
    assert_eq!(h.logins(), 1);
}

#[tokio::test]
async fn a_503_is_billing_unavailable_and_keeps_the_token() {
    let h = harness().await;
    h.scripted(&[503]);

    let error = h.check().await.unwrap_err();
    assert!(error.to_string().contains("503"), "{error}");
    assert_billing_unavailable(error);
    assert_eq!(h.mock.calls().len(), 1, "no retry on 503");

    h.check().await.unwrap();
    assert_eq!(h.logins(), 1);
}

#[tokio::test]
async fn zauth_refusing_the_login_is_billing_unavailable() {
    let mock = Mock::default();
    mock.login_status.store(401, Ordering::SeqCst);
    let h = harness_with(mock).await;

    assert_billing_unavailable(h.check().await.unwrap_err());
    assert!(
        h.mock.calls().is_empty(),
        "z-billing is not called without a token"
    );
}

#[tokio::test]
async fn zauth_unreachable_is_billing_unavailable() {
    let h = harness().await;
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let auth = BillingAuth::zauth(
        h.http.clone(),
        ZauthConfig::new(dead_url, machine_id()),
        Arc::new(FakeSigner),
    );

    let error = billing::check_credits(&h.http, &h.url, &auth, "user-1", 0, None, None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unreachable"), "{error}");
    assert_billing_unavailable(error);
    assert!(h.mock.calls().is_empty());
}

#[tokio::test]
async fn a_token_for_another_audience_is_refused_before_it_is_sent() {
    let mock = Mock::default();
    *mock.token_aud.lock().unwrap() = Some(json!("zero-vault"));
    let h = harness_with(mock).await;

    let error = h.auth.token().await.unwrap_err();
    assert!(error.0.contains("'zero-vault', not 'z-billing'"), "{error}");
    assert_billing_unavailable(h.check().await.unwrap_err());
    assert!(h.mock.calls().is_empty());
}

#[tokio::test]
async fn audience_and_paths_are_configurable() {
    let mock = Arc::new(Mock::default());
    *mock.token_aud.lock().unwrap() = Some(json!(["zpay-next"]));
    let app = Router::new()
        .route("/v2/challenge", get(challenge))
        .route("/v2/machine-token", post(login))
        .with_state(Arc::clone(&mock));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    });

    let mut config = ZauthConfig::new(url, machine_id());
    config.audience = "zpay-next".to_string();
    config.challenge_path = "/v2/challenge".to_string();
    config.login_path = "v2/machine-token".to_string();
    let auth = BillingAuth::zauth(reqwest::Client::new(), config, Arc::new(FakeSigner));

    auth.token()
        .await
        .expect("signs in on the configured paths");
    assert_eq!(
        mock.login_bodies.lock().unwrap()[0]["audience"],
        "zpay-next"
    );
}

#[tokio::test]
async fn invalidate_leaves_a_token_another_caller_already_replaced() {
    let h = harness().await;
    let first = h.auth.token().await.unwrap();
    h.auth.invalidate(&first).await;
    let second = h.auth.token().await.unwrap();
    assert_ne!(first, second);

    // A late 401 for the first token must not drop the second.
    h.auth.invalidate(&first).await;
    assert_eq!(h.auth.token().await.unwrap(), second);
    assert_eq!(h.logins(), 2);
}
