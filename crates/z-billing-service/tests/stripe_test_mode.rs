//! Live and Stripe test mode side by side, without a database
//! (docs/operator-stripe-modes.md). Router construction reads the process
//! environment, so every scenario runs in this one test.
use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::{TestResponse, TestServer};
use chrono::{DateTime, Utc};
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde_json::{json, Value};
use z_billing_core::{Account, AccountPatch, CreditTransaction, TransactionId, UsageEvent, UserId};
use z_billing_service::operator_access::OperatorGrants;
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::{Result, Store};

#[path = "support/zauth.rs"]
mod zauth;
#[path = "support/stripe_plans.rs"]
mod stripe_plans;

/// The operator's own account: the page acts on the zero sign in identity.
const ACCOUNT: &str = zauth::OPERATOR;
const ORIGIN: &str = "https://staging.example.test";
const LIVE_KEY: &str = "sk_live_fixture";
const TEST_KEY: &str = "sk_test_fixture";
const LIVE_WHSEC: &str = "whsec_live_fixture";
const TEST_WHSEC: &str = "whsec_test_fixture";
const PAGE: &str = "/operator/billing-check";
const TEST_HOOK: &str = "/webhooks/stripe/test";

/// Only the account lookups the gate and the sandbox page make.
struct FixtureStore;
macro_rules! unexpected {
    ($($name:ident($($arg:ty),*) -> $ret:ty;)*) => { $(
        fn $name(&self, $(_: $arg),*) -> Result<$ret> {
            panic!("unexpected store operation: {}", stringify!($name))
        }
    )* };
}
impl Store for FixtureStore {
    fn get_account(&self, id: &UserId) -> Result<Option<Account>> {
        if id.to_string() != ACCOUNT {
            return Ok(None);
        }
        let mut account = Account::new(*id);
        account.last_daily_grant_at = Some(Utc::now());
        account.last_monthly_grant_at = Some(Utc::now());
        Ok(Some(account))
    }
    unexpected! {
        list_transactions_by_user(&UserId, usize, usize) -> Vec<CreditTransaction>;
        create_account(&Account) -> bool;
        update_account(&UserId, &AccountPatch) -> Account;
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

/// The stand-in zauth's address, set once by the single test below.
/// zOS HS256 sessions still exist for other routes; they are not operator sessions.
const SIGNING: &str = "stripe-test-mode-signing-secret-only";

static ZAUTH: std::sync::OnceLock<String> = std::sync::OnceLock::new();

struct Keys {
    live: &'static str,
    test: Option<&'static str>,
    test_whsec: Option<&'static str>,
}

fn server(keys: Keys) -> TestServer {
    let config = ServiceConfig {
        billing_check_origin: Some(ORIGIN.into()),
        cors_origins: vec![ORIGIN.into()],
        auth_cookie_secret: Some(SIGNING.into()),
        auth_base_url: ZAUTH.get().unwrap().clone(),
        auth_audience: zauth::AUDIENCE.into(),
        operator_grants: OperatorGrants::from_env_value(Some(zauth::OPERATOR)),
        stripe_api_key: Some(keys.live.into()),
        stripe_webhook_secret: Some(LIVE_WHSEC.into()),
        stripe_test_api_key: keys.test.map(Into::into),
        stripe_test_webhook_secret: keys.test_whsec.map(Into::into),
        ..Default::default()
    };
    let mut state = AppState::new(Arc::new(FixtureStore), config);
    // Neither account lists a Pro product, so no price can be verified.
    state.plans = stripe_plans::fixed(&[]);
    state.test_plans = stripe_plans::fixed(&[]);
    TestServer::new(create_router(state)).unwrap()
}

fn bearer() -> String {
    format!("Bearer {}", zauth::token(ZAUTH.get().unwrap(), zauth::OPERATOR))
}

async fn page(app: &TestServer) -> TestResponse {
    app.get(PAGE).add_header("authorization", bearer()).await
}

async fn post(app: &TestServer, path: &str) -> TestResponse {
    app.post(path)
        .add_header("authorization", bearer())
        .add_header("origin", ORIGIN)
        .await
}

async fn deliver(app: &TestServer, path: &str, secret: &str, event: &Value) -> TestResponse {
    let body = event.to_string();
    let t = Utc::now().timestamp();
    let tag = z_billing_service::crypto::hmac_sha256_hex(secret, &format!("{t}.{body}"));
    app.post(path)
        .add_header("stripe-signature", format!("t={t},v1={tag}"))
        .text(body)
        .await
}

fn event(livemode: Option<bool>) -> Value {
    let mut event = json!({
        "id": "evt_test_fixture",
        "type": "checkout.session.completed",
        "created": 1_800_000_000,
        "data": {"object": {"object": "checkout.session", "id": "cs_test_fixture",
            "customer": "cus_test_fixture", "client_reference_id": ACCOUNT,
            "amount_total": 2000, "currency": "usd"}}
    });
    if let Some(livemode) = livemode {
        event["livemode"] = json!(livemode);
    }
    event
}

fn assert_test_mode(response: &TestResponse) {
    assert_eq!(response.header("x-zpay-stripe-mode"), "test");
}

#[tokio::test]
async fn live_and_test_mode_side_by_side() {
    let zauth = zauth::zauth().await;
    ZAUTH.set(zauth.uri()).unwrap();
    // 1. Live only, test keys missing: live billing is untouched and no test
    //    surface appears.
    let live = server(Keys { live: LIVE_KEY, test: None, test_whsec: None });
    live.get("/health").await.assert_status_ok();
    page(&live).await.assert_status_not_found();
    for path in ["/operator/billing-check/checkout", "/operator/billing-check/portal", "/operator/billing-check/readback"] {
        post(&live, path).await.assert_status_not_found();
    }
    deliver(&live, TEST_HOOK, TEST_WHSEC, &event(Some(false))).await.assert_status_not_found();
    // The live webhook still answers as before (unsigned delivery refused).
    live.post("/webhooks/stripe").text("{}").await.assert_status(StatusCode::BAD_REQUEST);

    // 2. A live key in the test slot is refused: test mode stays off.
    let misplaced = server(Keys { live: LIVE_KEY, test: Some("sk_live_other"), test_whsec: Some(TEST_WHSEC) });
    page(&misplaced).await.assert_status_not_found();
    deliver(&misplaced, TEST_HOOK, TEST_WHSEC, &event(Some(false))).await.assert_status_not_found();
    misplaced.get("/health").await.assert_status_ok();

    // 3. The live webhook secret reused for test mode is refused too.
    let shared = server(Keys { live: LIVE_KEY, test: Some(TEST_KEY), test_whsec: Some(LIVE_WHSEC) });
    page(&shared).await.assert_status_not_found();
    deliver(&shared, TEST_HOOK, LIVE_WHSEC, &event(Some(false))).await.assert_status_not_found();

    // 4. Live deployment plus the separate test account.
    let both = server(Keys { live: LIVE_KEY, test: Some(TEST_KEY), test_whsec: Some(TEST_WHSEC) });
    let response = page(&both).await;
    response.assert_status_ok();
    assert_test_mode(&response);
    // One rule for operators: the Operator check gates the test page too.
    let unsigned = both.get(PAGE).await;
    unsigned.assert_status_unauthorized();
    assert_eq!(unsigned.json::<Value>()["error"], "not_signed_in");
    assert_test_mode(&unsigned);
    let member = format!("Bearer {}", zauth::token(&zauth.uri(), zauth::MEMBER));
    both.get(PAGE).add_header("authorization", member).await.assert_status_forbidden();
    let hs256 = encode(&Header::new(Algorithm::HS256), &json!({ "id": ACCOUNT }), &EncodingKey::from_secret(SIGNING.as_bytes())).unwrap();
    both.get(PAGE).add_header("authorization", format!("Bearer {hs256}")).await.assert_status_unauthorized();
    let html = response.text();
    assert!(html.contains("TEST MODE") && html.contains("Mode: TEST"));
    assert!(html.contains("separate Stripe test account"));
    assert!(html.contains("Nothing here is a real charge"));
    // No verified test price: no checkout button, and checkout refuses.
    assert!(html.contains("Checkout unavailable"));
    let response = post(&both, "/operator/billing-check/checkout").await;
    response.assert_status(StatusCode::SERVICE_UNAVAILABLE);
    assert_test_mode(&response);
    // Test-mode records need PostgreSQL; this store has none, so nothing is read.
    for path in ["/operator/billing-check/portal", "/operator/billing-check/readback"] {
        let response = post(&both, path).await;
        response.assert_status(StatusCode::SERVICE_UNAVAILABLE);
        assert_test_mode(&response);
    }

    // Test webhook guards: signature by the test secret, livemode exactly false.
    both.post(TEST_HOOK).text(event(Some(false)).to_string()).await.assert_status(StatusCode::BAD_REQUEST);
    deliver(&both, TEST_HOOK, LIVE_WHSEC, &event(Some(false))).await.assert_status(StatusCode::BAD_REQUEST);
    for livemode in [Some(true), None] {
        let response = deliver(&both, TEST_HOOK, TEST_WHSEC, &event(livemode)).await;
        response.assert_status(StatusCode::BAD_REQUEST);
        assert!(response.text().contains("livemode=false"));
    }
    let response = deliver(&both, TEST_HOOK, TEST_WHSEC, &event(Some(false))).await;
    response.assert_status(StatusCode::SERVICE_UNAVAILABLE);
    assert_test_mode(&response);
    // A test-signed event cannot enter live billing through the live endpoint.
    deliver(&both, "/webhooks/stripe", TEST_WHSEC, &event(Some(false))).await.assert_status(StatusCode::BAD_REQUEST);
    both.get("/health").await.assert_status_ok();

    // 5. Test key without a test webhook secret: the page works, no webhook.
    let no_hook = server(Keys { live: LIVE_KEY, test: Some(TEST_KEY), test_whsec: None });
    page(&no_hook).await.assert_status_ok();
    deliver(&no_hook, TEST_HOOK, TEST_WHSEC, &event(Some(false))).await.assert_status_not_found();

    // 6. Sandbox deployment (its own key is a test key) keeps today's page,
    //    also labelled as test mode.
    let sandbox = server(Keys { live: TEST_KEY, test: None, test_whsec: None });
    let response = page(&sandbox).await;
    response.assert_status_ok();
    assert_test_mode(&response);
    let html = response.text();
    assert!(html.contains("Mode: TEST") && html.contains("own Stripe key is a test key"));
    deliver(&sandbox, TEST_HOOK, TEST_WHSEC, &event(Some(false))).await.assert_status_not_found();
}
