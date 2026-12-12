//! The Stripe Customer Portal returns people to a page zpay serves.
//!
//! The portal route is called against a wiremock Stripe; the `return_url` it
//! sent is then requested from the same router and must answer the return
//! page, not a 404.

mod common;

use std::sync::Arc;

use axum::http::{header, StatusCode};
use axum_test::TestServer;
use reqwest::Url;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use z_billing_core::{Account, AccountPatch, UserId};
use z_billing_service::handlers::checkout_pages::{portal_return_url, PORTAL_RETURN_PATH};
use z_billing_service::{create_router, settings, AppState, ServiceConfig, StripeClient};
use z_billing_store::{MemoryStore, Store};

const FRONTEND_URL: &str = "https://zpay.example.test";

/// A router whose Stripe client talks to `stripe`, with `user` linked to a
/// Stripe customer.
fn app(stripe: &MockServer, user: &UserId) -> TestServer {
    let store = Arc::new(MemoryStore::new());
    store.create_account(&Account::new(*user)).unwrap();
    let patch = AccountPatch {
        stripe_customer_id: Some("cus_portal".into()),
        ..AccountPatch::default()
    };
    store.update_account(user, &patch).unwrap();

    let config = ServiceConfig {
        auth_cookie_secret: Some(common::TEST_SECRET.into()),
        frontend_url: Some(FRONTEND_URL.into()),
        max_body_bytes: 1024 * 1024,
        request_timeout_seconds: 30,
        ..ServiceConfig::default()
    };
    let mut state = AppState::new(store, config);
    state.stripe = Some(Arc::new(
        StripeClient::new("sk_test_fixture", None)
            .unwrap()
            .with_base_url_for_tests(stripe.uri()),
    ));
    TestServer::new(create_router(state)).unwrap()
}

/// The `return_url` field of the one portal session request Stripe received.
async fn sent_return_url(stripe: &MockServer) -> Url {
    let requests = stripe.received_requests().await.unwrap();
    let [request] = requests.as_slice() else {
        panic!("expected one Stripe request, got {}", requests.len());
    };
    let body = String::from_utf8(request.body.clone()).unwrap();
    let form = Url::parse(&format!("http://form.invalid/?{body}")).unwrap();
    let (_, value) = form
        .query_pairs()
        .find(|(key, _)| key == "return_url")
        .expect("portal session request has a return_url");
    Url::parse(&value).unwrap()
}

#[tokio::test]
async fn portal_return_url_resolves_to_a_served_page() {
    let stripe = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/billing_portal/sessions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "billing_portal.session",
            "url": "https://billing.stripe.com/p/session/test_fixture"
        })))
        .expect(1)
        .mount(&stripe)
        .await;
    let user = UserId::generate();
    let server = app(&stripe, &user);

    let response = server
        .post("/v1/subscriptions/portal")
        .add_header(header::AUTHORIZATION, common::signed_user_header(&user))
        .await;
    response.assert_status_ok();

    let return_url = sent_return_url(&stripe).await;
    assert_eq!(return_url.as_str(), format!("{FRONTEND_URL}{PORTAL_RETURN_PATH}"));

    let page = server.get(return_url.path()).await;
    page.assert_status_ok();
    assert!(page
        .header(header::CONTENT_TYPE)
        .to_str()
        .unwrap()
        .starts_with("text/html"));
    assert!(page.text().contains("Billing Portal Closed"));
}

#[tokio::test]
async fn retired_settings_path_is_not_the_return_address() {
    // The old return address, which zpay never served.
    let stripe = MockServer::start().await;
    let server = app(&stripe, &UserId::generate());
    server.get("/settings").await.assert_status(StatusCode::NOT_FOUND);
    assert_ne!(PORTAL_RETURN_PATH, "/settings");
}

#[test]
fn production_portal_returns_to_zpay() {
    let base = settings::PRODUCTION.frontend_url.unwrap();
    assert_eq!(portal_return_url(base), "https://zpay.zero.tech/portal/returned");
}
