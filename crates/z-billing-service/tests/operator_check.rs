//! Router contracts for the staging-only billing check. This integration binary
//! uses one test so its router-construction environment cannot race another test.
#![cfg(feature = "test-auth")]

use std::sync::Arc;

use axum::http::StatusCode;
use axum_test::{TestRequest, TestServer};
use chrono::{DateTime, Utc};
use z_billing_core::{Account, AccountPatch, CreditTransaction, TransactionId, UsageEvent, UserId};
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
const ACCOUNT: &str = "00000000-0000-4000-8000-000000000001";
const OTHER: &str = "00000000-0000-4000-8000-000000000002";
const TEST_KEY: &str = "sk_test_fixture";

fn server(enabled: bool, account: &str, stripe_key: &str) -> TestServer {
    std::env::set_var("BILLING_CHECK_ENABLED", enabled.to_string());
    std::env::set_var("BILLING_CHECK_ACCOUNT_ID", account);
    std::env::set_var("BILLING_CHECK_ORIGIN", ORIGIN);
    std::env::remove_var("STRIPE_PRICE_PRO"); // Never resolve an inherited price at Stripe.
    let config = ServiceConfig {
        // Both pass global CORS; only ORIGIN may pass the operator POST guard.
        cors_origins: vec![ORIGIN.into(), OTHER_ORIGIN.into()],
        stripe_api_key: Some(stripe_key.into()),
        auth_base_url: "http://127.0.0.1:1".into(),
        ..Default::default()
    };
    TestServer::new(create_router(AppState::new(Arc::new(FixtureStore), config))).unwrap()
}

fn request(app: &TestServer, path: &str) -> TestRequest {
    if path == PAGE {
        app.get(path)
    } else {
        app.post(path)
    }
}

fn cookie(account: &str) -> String {
    format!("access_token=test-token:{account}")
}

#[tokio::test]
async fn operator_check_route_contracts() {
    for app in [
        server(false, ACCOUNT, TEST_KEY),
        server(true, "not-a-uuid", TEST_KEY),
        server(true, ACCOUNT, "sk_live_fixture"),
    ] {
        for path in [PAGE, CHECKOUT, PORTAL, READBACK] {
            request(&app, path)
                .add_header("cookie", cookie(ACCOUNT))
                .add_header("origin", ORIGIN)
                .await
                .assert_status_not_found();
        }
    }

    // OTHER is in scope for this router but absent from the store. A call to
    // create_account (e.g. falling through to native /me) panics in FixtureStore.
    let missing = server(true, OTHER, TEST_KEY);
    for path in [PAGE, CHECKOUT, PORTAL, READBACK] {
        request(&missing, path)
            .add_header("cookie", cookie(OTHER))
            .add_header("origin", ORIGIN)
            .await
            .assert_status_not_found();
    }

    let app = server(true, ACCOUNT, TEST_KEY);
    for path in [PAGE, CHECKOUT, PORTAL, READBACK] {
        for (credential, expected) in [
            (None, StatusCode::UNAUTHORIZED),
            (
                Some("access_token=invalid".into()),
                StatusCode::UNAUTHORIZED,
            ),
            (Some(cookie(OTHER)), StatusCode::FORBIDDEN),
        ] {
            let mut req = request(&app, path).add_header("origin", ORIGIN);
            if let Some(value) = credential {
                req = req.add_header("cookie", value);
            }
            let response = req.await;
            response.assert_status(expected);
            if expected == StatusCode::UNAUTHORIZED {
                assert!(response.text().contains("zero sign in"));
            }
        }
    }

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

    // No Authorization header: the page must authenticate this cookie via AuthUser.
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
