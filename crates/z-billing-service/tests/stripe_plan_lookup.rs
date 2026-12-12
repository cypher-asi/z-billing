//! Plan prices and webhook plans come from the products Stripe lists, not
//! from ids in code. Stripe is a wiremock stand-in; the store is in memory.
use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::{TestResponse, TestServer};
use serde_json::{json, Value};
use wiremock::matchers::{any, body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use z_billing_core::{Account, Plan, UserId};
use z_billing_service::crypto::hmac_sha256_hex;
use z_billing_service::{create_router, AppState, ServiceConfig, StripeClient};
use z_billing_store::{MemoryStore, Store};

#[path = "support/stripe_plans.rs"]
mod stripe_plans;

const SIGNING: &str = "plan-lookup-test-signing-secret";
const WHSEC: &str = "whsec_plan_lookup_fixture";
const KEY: &str = "sk_test_plan_lookup_fixture";

fn server(store: Arc<MemoryStore>, stripe: &MockServer) -> TestServer {
    let config = ServiceConfig {
        auth_cookie_secret: Some(SIGNING.into()),
        stripe_api_key: Some(KEY.into()),
        stripe_webhook_secret: Some(WHSEC.into()),
        frontend_url: Some("https://zpay.example.test".into()),
        ..ServiceConfig::default()
    };
    let mut state = AppState::new(store, config);
    state.stripe = Some(Arc::new(
        StripeClient::new(KEY, Some(WHSEC.into()))
            .unwrap()
            .with_base_url_for_tests(stripe.uri()),
    ));
    TestServer::new(create_router(state)).unwrap()
}

fn bearer(user: &UserId) -> String {
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256);
    header.kid = Some("jFNXMnFjGrSoDafnLQBohoCNalWcFcTjnKEbkRzWFBHyYJFikdLMHP".into());
    let token = jsonwebtoken::encode(
        &header,
        &json!({ "id": user.to_string() }),
        &jsonwebtoken::EncodingKey::from_secret(SIGNING.as_bytes()),
    )
    .unwrap();
    format!("Bearer {token}")
}

async fn checkout(app: &TestServer, user: &UserId, plan: &str) -> TestResponse {
    app.post("/v1/subscriptions/checkout")
        .add_header("authorization", bearer(user))
        .json(&json!({ "plan": plan }))
        .await
}

async fn deliver(app: &TestServer, event: &Value) -> TestResponse {
    let body = event.to_string();
    let t = chrono::Utc::now().timestamp();
    let tag = hmac_sha256_hex(WHSEC, &format!("{t}.{body}"));
    app.post("/webhooks/stripe")
        .add_header("stripe-signature", format!("t={t},v1={tag}"))
        .text(body)
        .await
}

/// A `customer.subscription.updated` for `user` on `price` of `product`.
fn subscription_on(user: &UserId, product: &str, price: &str) -> Value {
    let now = chrono::Utc::now().timestamp();
    json!({
        "id": format!("evt_{price}"), "type": "customer.subscription.updated",
        "data": {"object": {
            "id": "sub_fixture", "object": "subscription", "customer": "cus_fixture",
            "status": "active", "metadata": {"user_id": user.to_string()},
            "current_period_start": now, "current_period_end": now + 30 * 86_400,
            "items": {"data": [{"price": {"id": price, "product": product}}]}
        }}
    })
}

async fn mount_products(stripe: &MockServer, products: &[Value]) {
    Mock::given(method("GET"))
        .and(path("/products"))
        .respond_with(ResponseTemplate::new(200).set_body_json(stripe_plans::products_page(products)))
        .mount(stripe)
        .await;
}

fn plan_of(store: &MemoryStore, user: &UserId) -> Option<Plan> {
    let account = store.get_account(user).unwrap()?;
    account.subscription.map(|s| s.plan)
}

#[tokio::test]
async fn checkout_sells_the_default_price_stripe_lists_for_the_plan() {
    let stripe = MockServer::start().await;
    mount_products(&stripe, &stripe_plans::live_products()).await;
    Mock::given(method("POST"))
        .and(path("/checkout/sessions"))
        .and(body_string_contains("mode=subscription"))
        .and(body_string_contains("line_items%5B0%5D%5Bprice%5D=price_sage_200"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "cs_fixture", "object": "checkout.session",
            "url": "https://checkout.stripe.com/c/pay/cs_fixture"
        })))
        .expect(1)
        .mount(&stripe)
        .await;
    let app = server(Arc::default(), &stripe);

    let response = checkout(&app, &UserId::generate(), "sage").await;
    response.assert_status_ok();
    assert_eq!(response.json::<Value>()["url"], "https://checkout.stripe.com/c/pay/cs_fixture");
    // legacy_pro maps subscriptions only; it is never sold.
    checkout(&app, &UserId::generate(), "legacy_pro").await.assert_status(StatusCode::BAD_REQUEST);
    stripe.verify().await;
}

#[tokio::test]
async fn ambiguous_or_missing_plan_products_refuse_checkout() {
    let stripe = MockServer::start().await;
    mount_products(
        &stripe,
        &[
            stripe_plans::product("prod_a", "Pro", Some("pro"), "price_a", 2000),
            stripe_plans::product("prod_b", "Pro (copy)", Some("pro"), "price_b", 2000),
        ],
    )
    .await;
    Mock::given(method("POST")).and(path("/checkout/sessions"))
        .respond_with(ResponseTemplate::new(500)).expect(0).mount(&stripe).await;
    let app = server(Arc::default(), &stripe);

    let response = checkout(&app, &UserId::generate(), "pro").await;
    response.assert_status(StatusCode::SERVICE_UNAVAILABLE);
    let message = response.json::<Value>()["error"]["message"].as_str().unwrap().to_owned();
    assert!(message.contains("2 active Stripe products match plan pro (prod_a, prod_b)"), "{message}");
    let response = checkout(&app, &UserId::generate(), "crusader").await;
    response.assert_status(StatusCode::SERVICE_UNAVAILABLE);
    let message = response.json::<Value>()["error"]["message"].as_str().unwrap().to_owned();
    assert!(message.contains("zpay_plan=crusader or the name \"Crusader\""), "{message}");
    stripe.verify().await;
}

#[tokio::test]
async fn webhooks_map_any_price_of_a_plan_product_back_to_the_plan() {
    let stripe = MockServer::start().await;
    mount_products(&stripe, &stripe_plans::live_products()).await;
    let store = Arc::new(MemoryStore::default());
    let app = server(store.clone(), &stripe);
    let user = UserId::generate();
    store.create_account(&Account::new(user)).unwrap();

    // An older Z Sage price, no longer the product's default: still Sage.
    let event = subscription_on(&user, stripe_plans::SAGE_PRODUCT, "price_sage_2024");
    deliver(&app, &event).await.assert_status_ok();
    assert_eq!(plan_of(&store, &user), Some(Plan::Sage));

    // Moving to the Crusader product's price makes it Crusader.
    let event = subscription_on(&user, "prod_crusader", "price_crusader_60");
    deliver(&app, &event).await.assert_status_ok();
    assert_eq!(plan_of(&store, &user), Some(Plan::Crusader));

    // A product that is no plan's reads as Mortal, as an unknown price did.
    let event = subscription_on(&user, "prod_credits", "price_credits");
    deliver(&app, &event).await.assert_status_ok();
    assert_eq!(plan_of(&store, &user), Some(Plan::Mortal));
}

#[tokio::test]
async fn unreachable_stripe_refuses_checkout_and_defers_plan_webhooks() {
    let stripe = MockServer::start().await;
    Mock::given(any()).respond_with(ResponseTemplate::new(503)).mount(&stripe).await;
    let store = Arc::new(MemoryStore::default());
    let app = server(store.clone(), &stripe);
    let user = UserId::generate();
    store.create_account(&Account::new(user)).unwrap();

    let response = checkout(&app, &user, "pro").await;
    response.assert_status(StatusCode::SERVICE_UNAVAILABLE);
    let message = response.json::<Value>()["error"]["message"].as_str().unwrap().to_owned();
    assert_eq!(message, "Checkout for plan 'pro' is unavailable: its Stripe price could not be looked up");

    // Unclaimed and refused, so Stripe delivers it again later.
    let event = subscription_on(&user, "prod_pro", "price_pro_20");
    deliver(&app, &event).await.assert_status(StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(plan_of(&store, &user), None);
    // Everything else keeps working.
    app.get("/health").await.assert_status_ok();
}
