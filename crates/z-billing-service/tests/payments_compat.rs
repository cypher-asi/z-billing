//! Router-level contracts that must hold without external services.
use std::sync::Arc;

use axum_test::TestServer;
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::PgStore;

fn offline_server() -> TestServer {
    // Lazy pool deliberately has no server: invalid requests must not touch storage.
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://fixture:fixture@127.0.0.1:1/unused")
        .unwrap();
    let mut config = ServiceConfig::default();
    config.stripe_api_key = Some("fixture-only".into());
    config.stripe_webhook_secret = Some("whsec_fixture_only".into());
    config.payments_internal_token = Some("internal-report-token".into());
    config.service_api_key = Some("usage-only-key".into());
    config.lago_api_url = None;
    config.lago_api_key = None;
    TestServer::new(create_router(AppState::new(
        Arc::new(PgStore::new(pool)),
        config,
    )))
    .unwrap()
}

#[tokio::test]
async fn missing_or_invalid_stripe_signature_fails_before_json_or_storage() {
    let app = offline_server();
    let missing = app.post("/webhooks/stripe").text("not json").await;
    missing.assert_status_bad_request();
    missing.assert_json(&json!({"error":"Missing signature"}));
    let invalid = app
        .post("/webhooks/stripe")
        .add_header("stripe-signature", "bad")
        .text("not json")
        .await;
    invalid.assert_status_bad_request();
    invalid.assert_json(&json!({"error":"Webhook Error: Invalid webhook signature"}));
}

#[tokio::test]
async fn health_remains_public_and_native_account_route_protected() {
    let app = offline_server();
    let health = app.get("/health").await;
    health.assert_status_ok();
    assert_eq!(health.json::<serde_json::Value>()["status"], "ok");
    app.get("/v1/accounts/me")
        .await
        .assert_status_unauthorized();
}

#[tokio::test]
async fn report_rejects_usage_key_before_reading_any_events() {
    let app = offline_server();
    let url = "/internal/billing/subscription-payments?startTs=1&endTs=1000";
    app.get(url).await.assert_status_unauthorized();
    app.get(url)
        .add_header("X-Internal-Token", "usage-only-key")
        .await
        .assert_status_unauthorized();
    app.get("/internal/billing/subscription-payments?limit=101")
        .add_header("X-Internal-Token", "internal-report-token")
        .await
        .assert_status_bad_request();
}
