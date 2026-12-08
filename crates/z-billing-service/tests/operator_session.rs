//! `GET /operator/api/session` against a stand-in zero sign in server.
//!
//! wiremock serves zauth's `/.well-known/jwks.json` (the public RFC 8032 test
//! key) and `/v1/auth/introspect`. No database is touched: the session check
//! needs no account.

use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::StatusCode;
use axum_test::TestServer;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde_json::{json, Value};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use z_billing_service::operator_access::OperatorGrants;
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::PgStore;

// RFC 8032 section 7.1, TEST 1 (a public test vector, not a secret).
const TEST1_SECRET: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
const TEST1_X: &str = "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo";
const KID: &str = "rfc8032-test-1";
const AUDIENCE: &str = "z-billing";
const OPERATOR: &str = "33333333-3333-4333-8333-333333333333";
const MEMBER: &str = "44444444-4444-4444-8444-444444444444";
const REVOKED: &str = "55555555-5555-4555-8555-555555555555";
const SESSION_PATH: &str = "/operator/api/session";

/// One issue time for the whole run, so a token built twice is the same token.
fn issued_at() -> u64 {
    static ISSUED_AT: OnceLock<u64> = OnceLock::new();
    *ISSUED_AT.get_or_init(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 10
    })
}

fn token(issuer: &str, identity: &str) -> String {
    let mut der = vec![
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    der.extend(hex::decode(TEST1_SECRET).unwrap());
    let iat = issued_at();
    let claims = json!({
        "iss": issuer,
        "sub": identity,
        "aud": [AUDIENCE],
        "iat": iat,
        "nbf": iat,
        "exp": iat + 900,
        "jti": "77777777-7777-4777-8777-777777777777",
        "machine_id": "88888888-8888-4888-8888-888888888888",
        "namespace_id": "11111111-1111-4111-8111-111111111111",
        "session_id": "99999999-9999-4999-8999-999999999999",
        "capabilities": ["AUTHENTICATE"],
        "scope": ["billing:operate"],
        "revocation_epoch": 0
    });
    let mut header = Header::new(Algorithm::EdDSA);
    header.kid = Some(KID.into());
    encode(&header, &claims, &EncodingKey::from_ed_der(&der)).unwrap()
}

/// A stand-in zauth that knows three identities; `REVOKED`'s session is inactive.
async fn zauth() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/.well-known/jwks.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"keys": [
            {"kty": "OKP", "crv": "Ed25519", "kid": KID, "alg": "EdDSA", "use": "sig", "x": TEST1_X}
        ]})))
        .mount(&server)
        .await;
    for (identity, active) in [(OPERATOR, true), (MEMBER, true), (REVOKED, false)] {
        Mock::given(method("POST"))
            .and(path("/v1/auth/introspect"))
            .and(body_partial_json(
                json!({"token": token(&server.uri(), identity)}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "active": active,
                "identity_id": active.then_some(identity),
            })))
            .mount(&server)
            .await;
    }
    server
}

fn app(auth_base_url: &str, operators: &str) -> TestServer {
    let config = ServiceConfig {
        auth_base_url: auth_base_url.into(),
        auth_audience: AUDIENCE.into(),
        operator_grants: OperatorGrants::from_env_value(Some(operators)),
        ..ServiceConfig::default()
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost/unused")
        .unwrap();
    let state = AppState::new(Arc::new(PgStore::new(pool)), config);
    TestServer::new(create_router(state)).unwrap()
}

async fn session(server: &TestServer, token: Option<&str>) -> (StatusCode, Value, Option<String>) {
    let mut request = server.get(SESSION_PATH);
    if let Some(token) = token {
        request = request.add_header(
            axum::http::header::COOKIE,
            axum::http::HeaderValue::from_str(&format!("access_token={token}")).unwrap(),
        );
    }
    let response = request.await;
    let cache = response
        .maybe_header(axum::http::header::CACHE_CONTROL)
        .map(|v| v.to_str().unwrap().to_owned());
    (response.status_code(), response.json(), cache)
}

#[tokio::test]
async fn authorized_operator_gets_a_live_session() {
    let zauth = zauth().await;
    let server = app(&zauth.uri(), OPERATOR);
    let (status, body, cache) = session(&server, Some(&token(&zauth.uri(), OPERATOR))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "mode": "live",
            "identityVerified": true,
            "operatorAuthorized": true,
            "identityId": OPERATOR,
        })
    );
    assert_eq!(cache.as_deref(), Some("no-store"));

    // The same token as a bearer header works too.
    let response = server
        .get(SESSION_PATH)
        .authorization_bearer(token(&zauth.uri(), OPERATOR))
        .await;
    assert_eq!(response.status_code(), StatusCode::OK);
}

#[tokio::test]
async fn caller_without_a_valid_session_is_not_signed_in() {
    let zauth = zauth().await;
    let server = app(&zauth.uri(), &format!("{OPERATOR},{REVOKED}"));
    let not_signed_in = json!({
        "error": "not_signed_in",
        "identityVerified": false,
        "operatorAuthorized": false,
    });
    let operator_for_other_issuer = token("https://zid.zero.tech", OPERATOR);
    for token in [
        None,
        Some("not-a-jwt"),
        Some(operator_for_other_issuer.as_str()),
        Some(&token(&zauth.uri(), REVOKED)),
    ] {
        let (status, body, cache) = session(&server, token).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{token:?}");
        assert_eq!(body, not_signed_in, "{token:?}");
        assert_eq!(cache.as_deref(), Some("no-store"));
    }
}

#[tokio::test]
async fn signed_in_identity_without_the_grant_is_not_an_operator() {
    let zauth = zauth().await;
    let not_an_operator = json!({
        "error": "not_an_operator",
        "identityVerified": true,
        "operatorAuthorized": false,
    });
    // Grants that exclude the caller, and no grants at all.
    for operators in [OPERATOR, "", " , "] {
        let server = app(&zauth.uri(), operators);
        let (status, body, _) = session(&server, Some(&token(&zauth.uri(), MEMBER))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{operators:?}");
        assert_eq!(body, not_an_operator);
    }
    // A list with an invalid entry grants nobody, not even the valid entries.
    let server = app(&zauth.uri(), &format!("{MEMBER},typo"));
    let (status, _, _) = session(&server, Some(&token(&zauth.uri(), MEMBER))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn unreachable_zero_sign_in_is_unavailable_not_authorized() {
    // Nothing listens on port 1: keys cannot be fetched.
    let server = app("http://127.0.0.1:1", OPERATOR);
    let (status, body, _) = session(&server, Some(&token("http://127.0.0.1:1", OPERATOR))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "sign_in_unavailable");
    assert_eq!(body["operatorAuthorized"], false);

    // Keys load, but introspection fails: still no decision.
    let zauth = MockServer::start().await;
    Mock::given(path("/.well-known/jwks.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"keys": [
            {"kty": "OKP", "crv": "Ed25519", "kid": KID, "x": TEST1_X}
        ]})))
        .mount(&zauth)
        .await;
    Mock::given(path("/v1/auth/introspect"))
        .respond_with(ResponseTemplate::new(502))
        .mount(&zauth)
        .await;
    let server = app(&zauth.uri(), OPERATOR);
    let (status, _, _) = session(&server, Some(&token(&zauth.uri(), OPERATOR))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}
