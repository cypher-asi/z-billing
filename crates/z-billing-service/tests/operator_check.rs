//! Router contracts for the staging-only billing check. This integration binary
//! uses one test so its router-construction environment cannot race another test.
//! Operators are checked like everywhere else: zero sign in plus
//! `OPERATOR_IDENTITY_IDS` (a wiremock zauth stands in for zero sign in).

use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::{TestRequest, TestServer};
use chrono::{DateTime, Utc};
use z_billing_core::{Account, AccountPatch, CreditTransaction, TransactionId, UsageEvent, UserId};
use z_billing_service::operator_access::OperatorGrants;
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::{Result, Store};

// Only native reads are expected. No customer ID means the portal
// cannot start a Stripe session even when all route guards pass.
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
        account.balance_cents = 1234;
        // Native balance reads can issue due grants. None are due for this fixture.
        account.last_daily_grant_at = Some(Utc::now());
        account.last_monthly_grant_at = Some(Utc::now());
        Ok(Some(account))
    }

    fn list_transactions_by_user(
        &self,
        id: &UserId,
        _limit: usize,
        _offset: usize,
    ) -> Result<Vec<CreditTransaction>> {
        assert_eq!(id.to_string(), ACCOUNT);
        Ok(vec![CreditTransaction::purchase(
            *id,
            234,
            1234,
            "fixture".into(),
        )])
    }
    unexpected! {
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

const PAGE: &str = "/operator/billing-check";
const CHECKOUT: &str = "/operator/billing-check/checkout";
const READBACK: &str = "/operator/billing-check/readback";
const PORTAL: &str = "/operator/billing-check/portal";
const ORIGIN: &str = "https://staging.example.test";
const OTHER_ORIGIN: &str = "https://other.example.test";
#[path = "support/zauth.rs"]
mod zauth;
#[path = "support/stripe_plans.rs"]
mod stripe_plans;

/// The operator's own account (its zero sign in identity), present in the store.
const ACCOUNT: &str = zauth::OPERATOR;
/// Another identity, absent from the store.
const OTHER: &str = zauth::MEMBER;
const TEST_KEY: &str = "sk_test_fixture";

fn server(enabled: bool, operators: &str, stripe_key: &str, zauth: &str) -> TestServer {
    let config = ServiceConfig {
        billing_check_origin: enabled.then(|| ORIGIN.into()),
        // Both pass global CORS; only ORIGIN may pass the operator POST guard.
        cors_origins: vec![ORIGIN.into(), OTHER_ORIGIN.into()],
        stripe_api_key: Some(stripe_key.into()),
        auth_base_url: zauth.into(),
        auth_audience: zauth::AUDIENCE.into(),
        operator_grants: OperatorGrants::from_env_value(Some(operators)),
        ..Default::default()
    };
    let mut state = AppState::new(Arc::new(FixtureStore), config);
    // Stripe lists no Pro product, so checkout has no price.
    state.plans = stripe_plans::fixed(&[]);
    TestServer::new(create_router(state)).unwrap()
}

fn request(app: &TestServer, path: &str) -> TestRequest {
    if path == PAGE {
        app.get(path)
    } else {
        app.post(path)
    }
}

#[tokio::test]
async fn operator_check_route_contracts() {
    let zauth = zauth::zauth().await;
    let z = zauth.uri();
    let cookie = |identity: &str| format!("access_token={}", zauth::token(&z, identity));
    for app in [
        server(false, ACCOUNT, TEST_KEY, &z),
        server(true, ACCOUNT, "sk_live_fixture", &z),
    ] {
        for path in [PAGE, CHECKOUT, PORTAL, READBACK] {
            request(&app, path)
                .add_header("cookie", cookie(ACCOUNT))
                .add_header("origin", ORIGIN)
                .await
                .assert_status_not_found();
        }
    }

    // OTHER is an operator here but has no native account. A call to
    // create_account (e.g. falling through to native /me) panics in FixtureStore.
    let missing = server(true, &format!("{ACCOUNT},{OTHER}"), TEST_KEY, &z);
    for path in [PAGE, CHECKOUT, PORTAL, READBACK] {
        request(&missing, path)
            .add_header("cookie", cookie(OTHER))
            .add_header("origin", ORIGIN)
            .await
            .assert_status_not_found();
    }

    let app = server(true, ACCOUNT, TEST_KEY, &z);
    for path in [PAGE, CHECKOUT, PORTAL, READBACK] {
        for (credential, expected, code) in [
            (None, StatusCode::UNAUTHORIZED, "not_signed_in"),
            (Some("access_token=invalid".to_owned()), StatusCode::UNAUTHORIZED, "not_signed_in"),
            (Some(cookie(zauth::REVOKED)), StatusCode::UNAUTHORIZED, "not_signed_in"),
            // Signed in, but not in OPERATOR_IDENTITY_IDS.
            (Some(cookie(OTHER)), StatusCode::FORBIDDEN, "not_an_operator"),
        ] {
            let mut req = request(&app, path).add_header("origin", ORIGIN);
            if let Some(value) = credential {
                req = req.add_header("cookie", value);
            }
            let response = req.await;
            response.assert_status(expected);
            assert_eq!(response.json::<serde_json::Value>()["error"], code);
            assert_eq!(response.header("x-zpay-stripe-mode"), "test");
        }
    }
    // zero sign in unreachable: 503.
    let down = server(true, ACCOUNT, TEST_KEY, zauth::UNREACHABLE);
    let unreachable = format!("access_token={}", zauth::token(zauth::UNREACHABLE, ACCOUNT));
    down.get(PAGE)
        .add_header("cookie", unreachable)
        .await
        .assert_status(StatusCode::SERVICE_UNAVAILABLE);

    // Exact-origin guard: missing, opaque (`null`, as Chromium sends under
    // no-referrer) and foreign origins are all rejected for every POST.
    for path in [CHECKOUT, PORTAL, READBACK] {
        for origin in [None, Some("null"), Some(OTHER_ORIGIN)] {
            let mut req = request(&app, path).add_header("cookie", cookie(ACCOUNT));
            if let Some(origin) = origin {
                req = req.add_header("origin", origin);
            }
            req.await.assert_status_forbidden();
        }
        // Two Origin headers are refused even when the first one is correct.
        request(&app, path)
            .add_header("cookie", cookie(ACCOUNT))
            .add_header("origin", ORIGIN)
            .add_header("origin", OTHER_ORIGIN)
            .await
            .assert_status_forbidden();
    }

    // The zero sign in cookie alone opens the page (no Authorization header).
    let page = app.get(PAGE).add_header("cookie", cookie(ACCOUNT)).await;
    page.assert_status_ok();
    assert!(page.text().contains(ACCOUNT));
    assert!(page.text().contains("zero sign in"));
    // same-origin lets the page's own form POSTs carry the real Origin.
    assert_eq!(page.header("referrer-policy"), "same-origin");
    assert_eq!(page.header("cache-control"), "no-store");
    assert!(page
        .header("content-security-policy")
        .to_str()
        .unwrap()
        .contains("form-action 'self' https://checkout.stripe.com https://billing.stripe.com"));

    let readback = app
        .post(READBACK)
        .add_header("cookie", cookie(ACCOUNT))
        .add_header("origin", ORIGIN)
        .await;
    readback.assert_status_ok();
    let html = readback.text();
    assert!(html.contains(ACCOUNT));
    assert!(html.contains("Balance: 1234 cents"));
    assert!(html.contains("purchase · 234 cents"));

    // Same-origin requests reach the handlers, but cannot create hosted sessions:
    // checkout lacks a price, and the fixture account lacks a Stripe customer.
    for (path, expected) in [
        (CHECKOUT, StatusCode::SERVICE_UNAVAILABLE),
        (PORTAL, StatusCode::BAD_GATEWAY),
    ] {
        app.post(path)
            .add_header("cookie", cookie(ACCOUNT))
            .add_header("origin", ORIGIN)
            .await
            .assert_status(expected);
    }
}
