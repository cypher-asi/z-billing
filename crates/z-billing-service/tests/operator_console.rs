//! The live operator console API over the real router: who may call it, what
//! it refuses, and that live actions use live Stripe only.
//!
//! zero sign in is a wiremock stand-in (tests/support/zauth.rs). Stripe is a
//! wiremock stand-in too: every Stripe client in these routers points at a
//! local mock, so no request can reach api.stripe.com.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::http::{header, HeaderValue, StatusCode};
use axum_test::{TestRequest, TestResponse, TestServer};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use wiremock::matchers::{any, body_string_contains, header as header_is, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use z_billing_core::{
    Account, AccountPatch, CreditTransaction, Plan, Subscription, SubscriptionStatus,
    TransactionId, UsageEvent, UserId,
};
use z_billing_service::operator_access::OperatorGrants;
use z_billing_service::{create_router, AppState, ServiceConfig, StripeClient};
use z_billing_store::{Result, Store};

#[path = "support/zauth.rs"]
mod zauth;
#[path = "support/stripe_plans.rs"]
mod stripe_plans;
use zauth::{token, MEMBER, OPERATOR, REVOKED, UNREACHABLE};

const WORKFLOWS: &str = "/operator/api/workflows";
const SESSION: &str = "/operator/api/session";
const LIVE_KEY: &str = "sk_live_fixture";
const LIVE_WHSEC: &str = "whsec_live_fixture";
const FRONTEND: &str = "https://app.example.test";
const ORIGIN: &str = "https://console.example.test";

fn action_path(id: &str) -> String {
    format!("/operator/api/actions/{id}")
}

// ---------------------------------------------------------------------------
// In-memory store: accounts and ledger rows only.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct MemoryStore {
    accounts: Mutex<HashMap<UserId, Account>>,
    transactions: Mutex<Vec<CreditTransaction>>,
}

macro_rules! unexpected {
    ($($name:ident($($arg:ty),*) -> $ret:ty;)*) => { $(
        fn $name(&self, $(_: $arg),*) -> Result<$ret> {
            panic!("unexpected store operation: {}", stringify!($name))
        }
    )* };
}

impl Store for MemoryStore {
    fn create_account(&self, account: &Account) -> Result<bool> {
        let mut accounts = self.accounts.lock().unwrap();
        if accounts.contains_key(&account.user_id) {
            return Ok(false);
        }
        accounts.insert(account.user_id, account.clone());
        Ok(true)
    }

    fn update_account(&self, id: &UserId, patch: &AccountPatch) -> Result<Account> {
        let mut accounts = self.accounts.lock().unwrap();
        let account = accounts.get_mut(id).expect("account exists");
        patch.apply(account, Utc::now());
        Ok(account.clone())
    }

    fn get_account(&self, id: &UserId) -> Result<Option<Account>> {
        Ok(self.accounts.lock().unwrap().get(id).cloned())
    }

    fn list_transactions_by_user(
        &self,
        id: &UserId,
        limit: usize,
        _offset: usize,
    ) -> Result<Vec<CreditTransaction>> {
        Ok(self
            .transactions
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.user_id == *id)
            .take(limit)
            .cloned()
            .collect())
    }

    unexpected! {
        find_account_by_stripe_customer(&str) -> Option<Account>;
        delete_account(&UserId) -> ();
        update_balance(&UserId, i64) -> i64;
        put_transaction(&CreditTransaction) -> ();
        get_transaction(&TransactionId) -> Option<CreditTransaction>;
        sum_monthly_allowance_since(&UserId, DateTime<Utc>) -> i64;
        has_referral_bonus(&UserId) -> bool;
        has_usage_event(&str) -> bool;
        put_usage_event(&UsageEvent) -> ();
        get_usage_event(&str) -> Option<UsageEvent>;
        has_webhook_event(&str) -> bool;
        record_webhook_event(&str, &str) -> ();
        process_usage(&UsageEvent, &CreditTransaction) -> i64;
        add_credits(&UserId, i64, &CreditTransaction) -> i64;
    }
}

fn operator_id() -> UserId {
    OPERATOR.parse().unwrap()
}

// ---------------------------------------------------------------------------
// Router setup.
// ---------------------------------------------------------------------------

struct Setup<'a> {
    zauth: &'a str,
    operators: &'a str,
    /// `STRIPE_API_KEY`; `None` leaves Stripe unconfigured.
    stripe_key: Option<&'a str>,
    webhook_secret: Option<&'a str>,
    /// `STRIPE_TEST_API_KEY` (the separate test account).
    test_key: Option<&'a str>,
    frontend: Option<&'a str>,
    /// Where every Stripe client in the router sends its requests.
    stripe: &'a str,
    cors: &'a [&'a str],
    /// The plan products the live Stripe account lists, without asking
    /// Stripe. `None` looks them up at the `stripe` stand-in instead.
    plan_products: Option<Vec<Value>>,
}

impl<'a> Setup<'a> {
    fn new(zauth: &'a str, stripe: &'a str) -> Self {
        Self {
            zauth,
            operators: OPERATOR,
            stripe_key: Some(LIVE_KEY),
            webhook_secret: Some(LIVE_WHSEC),
            test_key: None,
            frontend: Some(FRONTEND),
            stripe,
            cors: &[],
            plan_products: Some(Vec::new()),
        }
    }

    fn build(&self, store: Arc<MemoryStore>) -> TestServer {
        let config = ServiceConfig {
            auth_base_url: self.zauth.into(),
            auth_audience: zauth::AUDIENCE.into(),
            operator_grants: OperatorGrants::from_env_value(Some(self.operators)),
            stripe_api_key: self.stripe_key.map(Into::into),
            stripe_webhook_secret: self.webhook_secret.map(Into::into),
            stripe_test_api_key: self.test_key.map(Into::into),
            stripe_test_webhook_secret: self.test_key.map(|_| "whsec_test_fixture".into()),
            frontend_url: self.frontend.map(Into::into),
            cors_origins: self.cors.iter().map(|s| (*s).to_owned()).collect(),
            ..ServiceConfig::default()
        };
        let mut state = AppState::new(store, config);
        state.stripe = state.stripe.take().map(|_| {
            Arc::new(
                StripeClient::new(self.stripe_key.unwrap(), self.webhook_secret.map(Into::into))
                    .unwrap()
                    .with_base_url_for_tests(self.stripe),
            )
        });
        state.stripe_test = state.stripe_test.take().map(|_| {
            Arc::new(
                StripeClient::new(self.test_key.unwrap(), Some("whsec_test_fixture".into()))
                    .unwrap()
                    .with_base_url_for_tests(self.stripe),
            )
        });
        if let Some(products) = &self.plan_products {
            state.plans = stripe_plans::fixed(products);
        }
        TestServer::new(create_router(state)).unwrap()
    }
}

/// A Stripe stand-in that fails the test if it receives any request.
async fn silent_stripe() -> MockServer {
    let stripe = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&stripe)
        .await;
    stripe
}

fn as_operator(request: TestRequest, zauth: &str, identity: &str) -> TestRequest {
    request.authorization_bearer(token(zauth, identity))
}

fn act(app: &TestServer, id: &str, confirm: bool) -> TestRequest {
    app.post(&action_path(id))
        .json(&json!({ "confirm": confirm }))
}

fn assert_live_private(response: &TestResponse) {
    assert_eq!(response.header(header::CACHE_CONTROL), "no-store");
    assert_eq!(response.header("x-zpay-stripe-mode"), "live");
}

// ---------------------------------------------------------------------------
// Gating: the Operator check guards every console route.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn every_console_route_requires_an_operator() {
    let zauth = zauth::zauth().await;
    let stripe = silent_stripe().await;
    let store = Arc::new(MemoryStore::default());
    let app = Setup::new(&zauth.uri(), &stripe.uri()).build(store.clone());
    let routes: Vec<Box<dyn Fn() -> TestRequest>> = vec![
        Box::new(|| app.get(WORKFLOWS)),
        Box::new(|| act(&app, "live-account", false)),
        Box::new(|| act(&app, "live-readiness", false)),
        Box::new(|| act(&app, "live-credit-purchase", true)),
        Box::new(|| act(&app, "live-pro-subscription", true)),
        Box::new(|| act(&app, "live-billing-portal", true)),
        Box::new(|| act(&app, "no-such-workflow", true)),
    ];
    let other_issuer = token("https://zid.zero.tech", OPERATOR);
    for route in &routes {
        // Not signed in: no token, garbage, another issuer, a revoked session.
        let response = route().await;
        response.assert_status_unauthorized();
        assert_eq!(response.json::<Value>()["error"], "not_signed_in");
        assert_eq!(response.header(header::CACHE_CONTROL), "no-store");
        route().authorization_bearer("not-a-jwt").await.assert_status_unauthorized();
        route().authorization_bearer(&other_issuer).await.assert_status_unauthorized();
        as_operator(route(), &zauth.uri(), REVOKED).await.assert_status_unauthorized();
        // Signed in without the grant.
        let response = as_operator(route(), &zauth.uri(), MEMBER).await;
        response.assert_status_forbidden();
        assert_eq!(response.json::<Value>()["error"], "not_an_operator");
        // Browser-sent claims or headers grant nothing.
        as_operator(route(), &zauth.uri(), MEMBER)
            .add_header("x-operator", "true")
            .add_header(header::COOKIE, format!("access_token={}", token(&zauth.uri(), OPERATOR)))
            .await
            .assert_status_forbidden();
    }

    // zero sign in unreachable: 503, never authorized.
    let down = Setup::new(UNREACHABLE, &stripe.uri()).build(store.clone());
    for response in [
        as_operator(down.get(WORKFLOWS), UNREACHABLE, OPERATOR).await,
        as_operator(act(&down, "live-credit-purchase", true), UNREACHABLE, OPERATOR).await,
    ] {
        response.assert_status(StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.json::<Value>()["error"], "sign_in_unavailable");
    }

    // Nobody granted: even the operator identity is refused.
    let nobody = Setup { operators: "", ..Setup::new(&zauth.uri(), &stripe.uri()) }.build(store.clone());
    as_operator(nobody.get(WORKFLOWS), &zauth.uri(), OPERATOR).await.assert_status_forbidden();

    // Nothing reached the store.
    assert!(store.accounts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn operator_gets_the_live_catalog() {
    let zauth = zauth::zauth().await;
    let stripe = silent_stripe().await;
    let app = Setup::new(&zauth.uri(), &stripe.uri()).build(Arc::default());
    let response = as_operator(app.get(WORKFLOWS), &zauth.uri(), OPERATOR).await;
    response.assert_status_ok();
    assert_live_private(&response);
    let catalog: Vec<Value> = response.json();
    let ids: Vec<_> = catalog.iter().map(|w| w["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "live-account",
            "live-transactions",
            "live-readiness",
            "live-credit-purchase",
            "live-pro-subscription",
            "live-billing-portal"
        ]
    );
    for workflow in &catalog {
        let keys: Vec<_> = workflow.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys.len(), 7, "{keys:?}");
        assert!(["read", "write"].contains(&workflow["kind"].as_str().unwrap()));
        for field in ["title", "category", "description", "evidence"] {
            assert!(!workflow[field].as_str().unwrap().is_empty());
        }
        assert_eq!(workflow["routes"], json!(["POST /operator/api/actions/:id"]));
    }
}

#[tokio::test]
async fn action_bodies_are_strict() {
    let zauth = zauth::zauth().await;
    let stripe = silent_stripe().await;
    let app = Setup::new(&zauth.uri(), &stripe.uri()).build(Arc::default());
    let z = zauth.uri();
    let path = action_path("live-account");
    for (request, status, code) in [
        (app.post(&path).text("{\"confirm\":false}"), StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type"),
        (app.post(&path).json(&json!({"confirm": false, "account": MEMBER})), StatusCode::BAD_REQUEST, "bad_request"),
        (app.post(&path).json(&json!({"confirm": "false"})), StatusCode::BAD_REQUEST, "bad_request"),
        (app.post(&path).json(&json!({})), StatusCode::BAD_REQUEST, "bad_request"),
        (act(&app, "live-account", true), StatusCode::CONFLICT, "confirm_mismatch"),
        (act(&app, "live-credit-purchase", false), StatusCode::CONFLICT, "confirmation_required"),
        (act(&app, "credits-grant", true), StatusCode::NOT_FOUND, "unknown_workflow"),
    ] {
        let response = as_operator(request, &z, OPERATOR).await;
        response.assert_status(status);
        assert_live_private(&response);
        assert_eq!(response.json::<Value>()["error"], code);
    }
    let big = format!("{{\"confirm\":false,\"pad\":\"{}\"}}", "x".repeat(300));
    let response = as_operator(
        app.post(&path).text(big).content_type("application/json"),
        &z,
        OPERATOR,
    )
    .await;
    response.assert_status(StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn reads_show_only_the_operators_own_account() {
    let zauth = zauth::zauth().await;
    let stripe = silent_stripe().await;
    let store = Arc::new(MemoryStore::default());
    let app = Setup::new(&zauth.uri(), &stripe.uri()).build(store.clone());
    let z = zauth.uri();

    let response = as_operator(act(&app, "live-account", false), &z, OPERATOR).await;
    response.assert_status_ok();
    assert_live_private(&response);
    let body: Value = response.json();
    assert_eq!(body["status"], "No billing account");
    assert_eq!(body["mode"], "live");
    assert!(body.get("url").is_none());
    // A read never creates the account.
    assert!(store.accounts.lock().unwrap().is_empty());

    let mut account = Account::new(operator_id());
    account.balance_cents = 1234;
    account.stripe_customer_id = Some("cus_linked".into());
    store.accounts.lock().unwrap().insert(operator_id(), account);
    let member: UserId = MEMBER.parse().unwrap();
    store.transactions.lock().unwrap().extend([
        CreditTransaction::purchase(operator_id(), 234, 1234, "fixture".into()),
        CreditTransaction::purchase(member, 999, 999, "other".into()),
    ]);

    let body: Value = as_operator(act(&app, "live-account", false), &z, OPERATOR).await.json();
    let evidence = body["evidence"].as_str().unwrap();
    assert!(evidence.contains(OPERATOR) && evidence.contains("balance=1234 cents"));
    assert!(evidence.contains("Stripe customer=linked") && !evidence.contains("cus_linked"));

    let body: Value = as_operator(act(&app, "live-transactions", false), &z, OPERATOR).await.json();
    let evidence = body["evidence"].as_str().unwrap();
    assert!(evidence.contains("purchase +234 cents"));
    assert!(!evidence.contains("999"), "{evidence}");

    let body: Value = as_operator(act(&app, "live-readiness", false), &z, OPERATOR).await.json();
    assert_eq!(body["status"], "Not ready: Pro price (live product zpay_plan=pro)");
    let evidence = body["evidence"].as_str().unwrap();
    assert!(!evidence.contains(LIVE_KEY) && !evidence.contains(LIVE_WHSEC) && !evidence.contains(FRONTEND));
}

// ---------------------------------------------------------------------------
// Live/test separation and fail-closed settings.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn live_actions_never_use_test_keys_or_missing_settings() {
    let zauth = zauth::zauth().await;
    let stripe = silent_stripe().await;
    let z = zauth.uri();
    let s = stripe.uri();
    let cases = [
        // Sandbox deployment: the live slot holds a test key.
        (Setup { stripe_key: Some("sk_test_fixture"), ..Setup::new(&z, &s) }, "live_stripe_unavailable"),
        // Only the separate test account is configured.
        (Setup { stripe_key: None, webhook_secret: None, test_key: Some("sk_test_fixture"), ..Setup::new(&z, &s) }, "live_stripe_unavailable"),
        // Test key in the live slot plus the separate test account.
        (Setup { stripe_key: Some("rk_test_fixture"), test_key: Some("sk_test_other"), ..Setup::new(&z, &s) }, "live_stripe_unavailable"),
        // Live key, but payments could not settle.
        (Setup { webhook_secret: None, ..Setup::new(&z, &s) }, "webhook_unavailable"),
        // Live key, but no return address: never localhost, never a guess.
        (Setup { frontend: None, ..Setup::new(&z, &s) }, "frontend_url_unavailable"),
    ];
    for (setup, code) in cases {
        let store = Arc::new(MemoryStore::default());
        let mut account = Account::new(operator_id());
        account.stripe_customer_id = Some("cus_linked".into());
        store.accounts.lock().unwrap().insert(operator_id(), account);
        let app = setup.build(store.clone());
        for id in ["live-credit-purchase", "live-pro-subscription", "live-billing-portal"] {
            let response = as_operator(act(&app, id, true), &z, OPERATOR).await;
            response.assert_status(StatusCode::SERVICE_UNAVAILABLE);
            assert_live_private(&response);
            assert_eq!(response.json::<Value>()["error"], code, "{id}");
        }
        assert_eq!(
            store.accounts.lock().unwrap()[&operator_id()].stripe_customer_id.as_deref(),
            Some("cus_linked")
        );
    }
    // `silent_stripe` verifies on drop that no request reached Stripe.
}

// ---------------------------------------------------------------------------
// Live actions against a Stripe stand-in.
// ---------------------------------------------------------------------------

fn session_json(mode: &str, amount: i64, customer: &str, livemode: bool) -> Value {
    json!({
        "id": "cs_live_fixture", "object": "checkout.session", "mode": mode,
        "livemode": livemode, "currency": "usd", "amount_total": amount,
        "customer": customer, "client_reference_id": OPERATOR,
        "url": "https://checkout.stripe.com/c/pay/cs_live_fixture"
    })
}

#[tokio::test]
async fn live_actions_open_stripe_hosted_pages_for_the_operators_account() {
    let zauth = zauth::zauth().await;
    let z = zauth.uri();
    let stripe = MockServer::start().await;
    let store = Arc::new(MemoryStore::default());
    let app = Setup::new(&z, &stripe.uri()).build(store.clone());

    // No customer yet: a live customer is created for this account and saved.
    Mock::given(method("POST"))
        .and(path("/customers"))
        .and(header_is("authorization", "Basic c2tfbGl2ZV9maXh0dXJlOg=="))
        .and(body_string_contains(format!("metadata%5Buser_id%5D={OPERATOR}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "cus_new", "object": "customer", "livemode": true,
            "metadata": {"user_id": OPERATOR}
        })))
        .expect(1)
        .mount(&stripe)
        .await;
    Mock::given(method("POST"))
        .and(path("/checkout/sessions"))
        .and(body_string_contains("mode=payment"))
        .and(body_string_contains("customer=cus_new"))
        .and(body_string_contains("line_items%5B0%5D%5Bprice_data%5D%5Bunit_amount%5D=500"))
        .and(body_string_contains("success_url=https%3A%2F%2Fapp.example.test%2Fcheckout%2Fsuccess"))
        .and(body_string_contains("cancel_url=https%3A%2F%2Fapp.example.test%2Fcheckout%2Fcancelled"))
        .respond_with(ResponseTemplate::new(200).set_body_json(session_json("payment", 500, "cus_new", true)))
        .expect(1)
        .mount(&stripe)
        .await;
    let response = as_operator(act(&app, "live-credit-purchase", true), &z, OPERATOR).await;
    response.assert_status_ok();
    assert_live_private(&response);
    let body: Value = response.json();
    assert_eq!(body["mode"], "live");
    assert_eq!(body["url"], "https://checkout.stripe.com/c/pay/cs_live_fixture");
    assert!(body["evidence"].as_str().unwrap().contains("not proof of payment"));
    let saved = store.accounts.lock().unwrap()[&operator_id()].clone();
    assert_eq!(saved.stripe_customer_id.as_deref(), Some("cus_new"));
    // Opening Checkout changes no balance: the signed webhook settles payment.
    assert_eq!(saved.balance_cents, Account::new(operator_id()).balance_cents);
    stripe.verify().await;
    stripe.reset().await;

    // Stripe answering with a test-mode session is refused, URL withheld.
    Mock::given(method("GET"))
        .and(path("/customers/cus_new"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "cus_new", "object": "customer", "livemode": true, "metadata": {"user_id": OPERATOR}
        })))
        .mount(&stripe)
        .await;
    Mock::given(method("POST"))
        .and(path("/checkout/sessions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(session_json("payment", 500, "cus_new", false)))
        .mount(&stripe)
        .await;
    let response = as_operator(act(&app, "live-credit-purchase", true), &z, OPERATOR).await;
    response.assert_status(StatusCode::BAD_GATEWAY);
    let body: Value = response.json();
    assert_eq!(body["error"], "stripe_refused");
    assert!(body.get("url").is_none());
    stripe.reset().await;

    // A linked customer that Stripe reports as test mode is refused before Checkout.
    Mock::given(method("GET"))
        .and(path("/customers/cus_new"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "cus_new", "object": "customer", "livemode": false
        })))
        .mount(&stripe)
        .await;
    Mock::given(method("POST"))
        .and(path("/checkout/sessions"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&stripe)
        .await;
    let response = as_operator(act(&app, "live-credit-purchase", true), &z, OPERATOR).await;
    response.assert_status(StatusCode::CONFLICT);
    assert_eq!(response.json::<Value>()["error"], "customer_mismatch");
    stripe.verify().await;
    stripe.reset().await;

    // Pro: Stripe lists no Pro product -> 503 naming the metadata; then the
    // Pro product's default price, looked up in Stripe and verified live.
    let response = as_operator(act(&app, "live-pro-subscription", true), &z, OPERATOR).await;
    response.assert_status(StatusCode::SERVICE_UNAVAILABLE);
    let body: Value = response.json();
    assert_eq!(body["error"], "price_unavailable");
    assert!(body["message"].as_str().unwrap().contains("zpay_plan=pro"), "{body}");
    let app = Setup { plan_products: None, ..Setup::new(&z, &stripe.uri()) }.build(store.clone());
    let mut products = stripe_plans::live_products();
    products[0] = stripe_plans::product("prod_pro", "Pro", Some("pro"), "price_pro", 2000);
    Mock::given(method("GET"))
        .and(path("/products"))
        .respond_with(ResponseTemplate::new(200).set_body_json(stripe_plans::products_page(&products)))
        .mount(&stripe)
        .await;
    // Readiness shows the mapping zpay resolved.
    let body: Value = as_operator(act(&app, "live-readiness", false), &z, OPERATOR).await.json();
    assert_eq!(body["status"], "Live actions ready", "{body}");
    let evidence = body["evidence"].as_str().unwrap();
    for mapped in [
        "pro -> prod_pro \"Pro\" (by metadata), price price_pro",
        "crusader -> prod_crusader \"Crusader\" (by metadata), price price_crusader_60",
        "sage -> prod_UOyJaHPI7slHWV \"Z Sage\" (by metadata), price price_sage_200",
        "legacy_pro -> no product (optional",
    ] {
        assert!(evidence.contains(mapped), "{mapped} not in {evidence}");
    }
    Mock::given(method("GET"))
        .and(path("/customers/cus_new"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "cus_new", "object": "customer", "livemode": true, "metadata": {"user_id": OPERATOR}
        })))
        .mount(&stripe)
        .await;
    let mut price = json!({
        "object": "price", "id": "price_pro", "active": true, "livemode": true,
        "billing_scheme": "per_unit", "type": "recurring", "currency": "usd",
        "unit_amount": 2000, "unit_amount_decimal": "2000",
        "recurring": {"interval": "month", "interval_count": 1, "usage_type": "licensed"}
    });
    // First a test-mode price: refused before any Checkout session.
    price["livemode"] = json!(false);
    let test_price = Mock::given(method("GET"))
        .and(path("/prices/price_pro"))
        .respond_with(ResponseTemplate::new(200).set_body_json(price.clone()))
        .mount_as_scoped(&stripe)
        .await;
    let response = as_operator(act(&app, "live-pro-subscription", true), &z, OPERATOR).await;
    response.assert_status(StatusCode::BAD_GATEWAY);
    drop(test_price);
    price["livemode"] = json!(true);
    Mock::given(method("GET"))
        .and(path("/prices/price_pro"))
        .respond_with(ResponseTemplate::new(200).set_body_json(price))
        .mount(&stripe)
        .await;
    Mock::given(method("POST"))
        .and(path("/checkout/sessions"))
        .and(body_string_contains("mode=subscription"))
        .and(body_string_contains("line_items%5B0%5D%5Bprice%5D=price_pro"))
        .respond_with(ResponseTemplate::new(200).set_body_json(session_json("subscription", 2000, "cus_new", true)))
        .expect(1)
        .mount(&stripe)
        .await;
    let response = as_operator(act(&app, "live-pro-subscription", true), &z, OPERATOR).await;
    response.assert_status_ok();
    assert!(response.json::<Value>()["url"].as_str().unwrap().starts_with("https://checkout.stripe.com/"));
    stripe.verify().await;

    // Already subscribed: refused before Stripe.
    store.accounts.lock().unwrap().get_mut(&operator_id()).unwrap().subscription = Some(Subscription {
        plan: Plan::Pro,
        status: SubscriptionStatus::Active,
        current_period_start: Utc::now(),
        current_period_end: Utc::now(),
        lago_subscription_id: String::new(),
        stripe_subscription_id: None,
        created_at: Utc::now(),
    });
    let response = as_operator(act(&app, "live-pro-subscription", true), &z, OPERATOR).await;
    response.assert_status(StatusCode::CONFLICT);
    assert_eq!(response.json::<Value>()["error"], "already_subscribed");

    // Portal for the linked live customer, returning to FRONTEND_URL.
    Mock::given(method("POST"))
        .and(path("/billing_portal/sessions"))
        .and(body_string_contains("customer=cus_new"))
        .and(body_string_contains("return_url=https%3A%2F%2Fapp.example.test%2Fportal%2Freturned"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "billing_portal.session", "livemode": true, "customer": "cus_new",
            "url": "https://billing.stripe.com/p/session/live_fixture"
        })))
        .expect(1)
        .mount(&stripe)
        .await;
    let response = as_operator(act(&app, "live-billing-portal", true), &z, OPERATOR).await;
    response.assert_status_ok();
    assert_eq!(response.json::<Value>()["url"], "https://billing.stripe.com/p/session/live_fixture");
    stripe.verify().await;
}

#[tokio::test]
async fn portal_needs_an_existing_customer() {
    let zauth = zauth::zauth().await;
    let stripe = silent_stripe().await;
    let app = Setup::new(&zauth.uri(), &stripe.uri()).build(Arc::default());
    let response = as_operator(act(&app, "live-billing-portal", true), &zauth.uri(), OPERATOR).await;
    response.assert_status(StatusCode::CONFLICT);
    assert_eq!(response.json::<Value>()["error"], "no_customer");
}

// ---------------------------------------------------------------------------
// Getting the token to zpay: bearer -> console cookie.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bearer_sign_in_sets_the_console_cookie_only_for_operators() {
    let zauth = zauth::zauth().await;
    let stripe = silent_stripe().await;
    let z = zauth.uri();
    let app = Setup::new(&z, &stripe.uri()).build(Arc::default());

    let operator_token = token(&z, OPERATOR);
    let response = app.post(SESSION).authorization_bearer(&operator_token).await;
    response.assert_status_ok();
    assert_eq!(response.json::<Value>()["mode"], "live");
    assert_eq!(response.header(header::CACHE_CONTROL), "no-store");
    let cookie = response.header(header::SET_COOKIE).to_str().unwrap().to_owned();
    assert!(cookie.starts_with(&format!("access_token={operator_token}; ")), "{cookie}");
    for flag in ["HttpOnly", "Secure", "SameSite=Strict", "Path=/operator"] {
        assert!(cookie.contains(flag), "{cookie}");
    }
    let max_age: u64 = cookie.split("Max-Age=").nth(1).unwrap().split(';').next().unwrap().parse().unwrap();
    assert!(max_age > 0 && max_age <= 900, "{max_age}");

    // The cookie then opens the console.
    app.get(WORKFLOWS)
        .add_header(header::COOKIE, format!("access_token={operator_token}"))
        .await
        .assert_status_ok();

    // Refusals set nothing.
    for (request, status) in [
        (app.post(SESSION), StatusCode::UNAUTHORIZED),
        (app.post(SESSION).add_header(header::COOKIE, format!("access_token={operator_token}")), StatusCode::UNAUTHORIZED),
        (app.post(SESSION).authorization_bearer("not-a-jwt"), StatusCode::UNAUTHORIZED),
        (app.post(SESSION).authorization_bearer(token(&z, REVOKED)), StatusCode::UNAUTHORIZED),
        (app.post(SESSION).authorization_bearer(token(&z, MEMBER)), StatusCode::FORBIDDEN),
    ] {
        let response = request.await;
        response.assert_status(status);
        assert!(response.maybe_header(header::SET_COOKIE).is_none());
    }
    let down = Setup::new(UNREACHABLE, &stripe.uri()).build(Arc::default());
    let response = down.post(SESSION).authorization_bearer(token(UNREACHABLE, OPERATOR)).await;
    response.assert_status(StatusCode::SERVICE_UNAVAILABLE);
    assert!(response.maybe_header(header::SET_COOKIE).is_none());

    // Sign out clears it.
    let response = app.delete(SESSION).await;
    response.assert_status(StatusCode::NO_CONTENT);
    let cleared = response.header(header::SET_COOKIE).to_str().unwrap().to_owned();
    assert!(cleared.starts_with("access_token=; Max-Age=0;") && cleared.contains("Path=/operator"));
}

// ---------------------------------------------------------------------------
// CORS: configured exact origins only; closed when unset.
// ---------------------------------------------------------------------------

async fn preflight(app: &TestServer, origin: &str) -> TestResponse {
    app.method(axum::http::Method::OPTIONS, WORKFLOWS)
        .add_header(header::ORIGIN, HeaderValue::from_str(origin).unwrap())
        .add_header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
        .await
}

#[tokio::test]
async fn cors_allows_only_configured_origins() {
    let zauth = zauth::zauth().await;
    let stripe = silent_stripe().await;
    let closed = Setup::new(&zauth.uri(), &stripe.uri()).build(Arc::default());
    for origin in [ORIGIN, "https://evil.example.test", "null"] {
        let response = preflight(&closed, origin).await;
        assert!(response.maybe_header(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none(), "{origin}");
    }
    // A wildcard entry is ignored, not treated as "allow everyone".
    let wildcard = Setup { cors: &["*"], ..Setup::new(&zauth.uri(), &stripe.uri()) }.build(Arc::default());
    assert!(preflight(&wildcard, "https://evil.example.test")
        .await
        .maybe_header(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());

    let open = Setup { cors: &[ORIGIN], ..Setup::new(&zauth.uri(), &stripe.uri()) }.build(Arc::default());
    assert_eq!(preflight(&open, ORIGIN).await.header(header::ACCESS_CONTROL_ALLOW_ORIGIN), ORIGIN);
    assert!(preflight(&open, "https://evil.example.test")
        .await
        .maybe_header(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());
}
