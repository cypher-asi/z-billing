//! The removed shared-secret settings grant nothing.
//!
//! zpay once read a service key from `ZPAY_API_KEY` (or `SERVICE_API_KEY`)
//! and let in any request whose `X-API-Key` header matched it. Services now
//! authenticate with zauth tokens only (docs/configuration.md).
//!
//! This file holds a single test on purpose: it changes the process
//! environment, and a test binary of its own keeps that away from other tests.

use std::sync::Arc;

use axum_test::TestServer;
use serde_json::json;
use z_billing_service::config::ServiceConfig;
use z_billing_service::settings;
use z_billing_service::{create_router, AppState};
use z_billing_store::MemoryStore;

const KEY: &str = "a-shared-secret";

#[tokio::test]
async fn old_service_key_variables_let_nothing_in() {
    std::env::set_var("ZPAY_API_KEY", KEY);
    std::env::set_var("SERVICE_API_KEY", KEY);
    let config = ServiceConfig::from_env();
    assert_eq!(
        config.service_callers,
        ServiceConfig::from_settings(settings::active(), false).service_callers,
        "service callers come from settings only"
    );

    let app = TestServer::new(create_router(AppState::new(
        Arc::new(MemoryStore::new()),
        config,
    )))
    .unwrap();
    let body = json!({
        "user_id": "00000000-0000-4000-8000-000000000001",
        "required_cents": 1
    });
    for path in ["/v1/usage/check", "/v1/credits/daily-grant"] {
        app.post(path)
            .add_header("x-api-key", KEY)
            .add_header("x-service-name", "aura-gateway")
            .json(&body)
            .await
            .assert_status_unauthorized();
    }
}
