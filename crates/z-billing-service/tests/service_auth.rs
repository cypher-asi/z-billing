//! Service endpoints let in only an allowed service's zauth token.
//!
//! zpay's service endpoints (`/v1/usage/*` and the credit grants) take a
//! zauth access token for the `z-billing` audience from an identity listed as
//! a service caller, verified like every zero sign in token. Nothing else
//! gets in: no shared secret, no other identity, no cookie.

use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::{TestResponse, TestServer};
use serde_json::{json, Value};
use z_billing_service::service_access::{ServiceCaller, ServiceCallers};
use z_billing_service::settings::AURA_GATEWAY;
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::MemoryStore;

#[path = "support/zauth.rs"]
mod zauth;

const USER: &str = "00000000-0000-4000-8000-000000000001";

/// Every endpoint a service reaches, with a body each handler accepts.
fn service_endpoints() -> Vec<(&'static str, Value)> {
    let metric = json!({"type": "api_calls", "endpoint": "chat", "count": 1});
    vec![
        (
            "/v1/usage",
            json!({"event_id": "evt-1", "user_id": USER, "metric": metric}),
        ),
        ("/v1/usage/batch", json!({"events": []})),
        ("/v1/usage/quote", json!({"metric": metric})),
        (
            "/v1/usage/check",
            json!({"user_id": USER, "required_cents": 0}),
        ),
        ("/v1/credits/signup-grant", json!({"user_id": USER})),
        ("/v1/credits/daily-grant", json!({"user_id": USER})),
        (
            "/v1/credits/referral-grant",
            json!({"inviter_user_id": USER, "invitee_user_id": "00000000-0000-4000-8000-000000000002"}),
        ),
    ]
}

fn gateway(identity: &'static str) -> ServiceCaller {
    ServiceCaller {
        name: "aura-gateway",
        identity_id: Some(identity),
    }
}

fn server(auth_base_url: String, callers: &[ServiceCaller]) -> TestServer {
    let config = ServiceConfig {
        auth_base_url,
        service_callers: ServiceCallers::parse(callers).unwrap(),
        ..ServiceConfig::default()
    };
    TestServer::new(create_router(AppState::new(
        Arc::new(MemoryStore::new()),
        config,
    )))
    .unwrap()
}

async fn check(app: &TestServer, authorization: Option<String>) -> TestResponse {
    let request = app
        .post("/v1/usage/check")
        .json(&json!({"user_id": USER, "required_cents": 0}));
    match authorization {
        Some(value) => request.add_header("authorization", value).await,
        None => request.await,
    }
}

fn bearer(token: &str) -> Option<String> {
    Some(format!("Bearer {token}"))
}

#[tokio::test]
async fn allowed_service_token_reaches_every_service_endpoint() {
    let zauth = zauth::zauth().await;
    let app = server(zauth.uri(), &[gateway(zauth::GATEWAY)]);
    let token = format!("Bearer {}", zauth::token(&zauth.uri(), zauth::GATEWAY));

    for (path, body) in service_endpoints() {
        let response = app
            .post(path)
            .add_header("authorization", token.clone())
            .json(&body)
            .await;
        let status = response.status_code();
        assert!(
            ![
                StatusCode::UNAUTHORIZED,
                StatusCode::FORBIDDEN,
                StatusCode::SERVICE_UNAVAILABLE
            ]
            .contains(&status),
            "{path}: {status} {}",
            response.text()
        );
    }

    let response = check(&app, Some(token)).await;
    response.assert_status_ok();
    assert_eq!(response.json::<Value>()["sufficient"], json!(true));
}

#[tokio::test]
async fn missing_or_invalid_tokens_are_refused_with_401() {
    let zauth = zauth::zauth().await;
    let issuer = zauth.uri();
    let app = server(
        issuer.clone(),
        &[gateway(zauth::GATEWAY), gateway(zauth::REVOKED)],
    );
    let long_ago = zauth::issued_at() - 2_000;
    let cases = [
        ("missing", None),
        (
            "not bearer",
            Some(format!("Basic {}", zauth::token(&issuer, zauth::GATEWAY))),
        ),
        ("not a token", bearer("not-a-jwt")),
        (
            "expired",
            bearer(&zauth::token_with(
                &issuer,
                zauth::GATEWAY,
                &json!({"iat": long_ago, "nbf": long_ago, "exp": long_ago + 900}),
            )),
        ),
        (
            "zauth's default audience",
            bearer(&zauth::token_with(
                &issuer,
                zauth::GATEWAY,
                &json!({"aud": ["zero-vault"]}),
            )),
        ),
        (
            "another audience",
            bearer(&zauth::token_with(
                &issuer,
                zauth::GATEWAY,
                &json!({"aud": ["aura-gateway"]}),
            )),
        ),
        (
            "another issuer",
            bearer(&zauth::token("https://zauth.example.test", zauth::GATEWAY)),
        ),
        (
            "revoked session",
            bearer(&zauth::token(&issuer, zauth::REVOKED)),
        ),
    ];
    for (case, authorization) in cases {
        let status = check(&app, authorization).await.status_code();
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{case}");
    }
}

#[tokio::test]
async fn signed_in_identities_that_are_not_service_callers_get_403() {
    let zauth = zauth::zauth().await;
    let app = server(zauth.uri(), &[gateway(zauth::GATEWAY)]);
    for identity in [zauth::MEMBER, zauth::OPERATOR] {
        let response = check(&app, bearer(&zauth::token(&zauth.uri(), identity))).await;
        response.assert_status(StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn placeholder_settings_let_no_service_in() {
    let zauth = zauth::zauth().await;
    assert_eq!(
        AURA_GATEWAY.identity_id, None,
        "fill in the test once the identity is known"
    );
    let app = server(zauth.uri(), &[AURA_GATEWAY]);
    check(&app, bearer(&zauth::token(&zauth.uri(), zauth::GATEWAY)))
        .await
        .assert_status(StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn an_api_key_header_alone_gets_nothing() {
    let zauth = zauth::zauth().await;
    let app = server(zauth.uri(), &[gateway(zauth::GATEWAY)]);
    let token = zauth::token(&zauth.uri(), zauth::GATEWAY);
    for (path, body) in service_endpoints() {
        app.post(path)
            .add_header("x-api-key", "any-shared-secret")
            .add_header("x-service-name", "aura-gateway")
            .json(&body)
            .await
            .assert_status(StatusCode::UNAUTHORIZED);
        // Nor does a valid token carried anywhere but the Authorization header.
        app.post(path)
            .add_header("x-api-key", token.clone())
            .add_header("cookie", format!("access_token={token}"))
            .json(&body)
            .await
            .assert_status(StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn unreachable_zauth_answers_503() {
    let zauth = zauth::zauth().await;
    let token = zauth::token(&zauth.uri(), zauth::GATEWAY);
    let app = server(zauth::UNREACHABLE.into(), &[gateway(zauth::GATEWAY)]);
    check(&app, bearer(&token))
        .await
        .assert_status(StatusCode::SERVICE_UNAVAILABLE);
}

async fn introspections(zauth: &wiremock::MockServer) -> usize {
    zauth
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|request| request.url.path() == "/v1/auth/introspect")
        .count()
}

/// zauth rate-limits introspection per client IP, so a busy service's token
/// is introspected once and the answer reused (for at most 60 seconds).
#[tokio::test]
async fn repeated_calls_with_one_service_token_introspect_once() {
    let zauth = zauth::zauth().await;
    let app = server(
        zauth.uri(),
        &[gateway(zauth::GATEWAY), gateway(zauth::REVOKED)],
    );
    let token = bearer(&zauth::token(&zauth.uri(), zauth::GATEWAY));
    for _ in 0..5 {
        check(&app, token.clone()).await.assert_status_ok();
    }
    assert_eq!(introspections(&zauth).await, 1);

    // A revoked session is asked about, and refused, every time.
    let revoked = bearer(&zauth::token(&zauth.uri(), zauth::REVOKED));
    for _ in 0..3 {
        check(&app, revoked.clone())
            .await
            .assert_status(StatusCode::UNAUTHORIZED);
    }
    assert_eq!(introspections(&zauth).await, 4);

    // An identity that is not a service caller is not cached either.
    let member = bearer(&zauth::token(&zauth.uri(), zauth::MEMBER));
    for _ in 0..2 {
        check(&app, member.clone())
            .await
            .assert_status(StatusCode::FORBIDDEN);
    }
    assert_eq!(introspections(&zauth).await, 6);
}
