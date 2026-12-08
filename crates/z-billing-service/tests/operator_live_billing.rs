//! Live gate rejection contracts. Serialize router construction and requests: configuration is process-wide.
use std::sync::Arc;

use axum_test::{TestRequest, TestServer};
use chrono::{DateTime, Utc};
use z_billing_core::{Account, AccountPatch, CreditTransaction, TransactionId, UsageEvent, UserId};
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::{Result, Store};

static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct FixtureStore;
macro_rules! unexpected {
    ($($name:ident($($arg:ty),*) -> $ret:ty;)*) => { $(
        fn $name(&self, $(_: $arg),*) -> Result<$ret> {
            panic!("unexpected store operation: {}", stringify!($name))
        }
    )* };
}
impl Store for FixtureStore {
    fn payments_pool(&self) -> Option<&sqlx::PgPool> {
        panic!("unexpected payments pool access")
    }
    unexpected! {
        get_account(&UserId) -> Option<Account>;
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

const ROUTES: [&str; 4] = [
    "/operator/live-billing",
    "/operator/live-billing/purchase",
    "/operator/live-billing/subscribe",
    "/operator/live-billing/cancel",
];
const ACCOUNT: &str = "00000000-0000-4000-8000-000000000001";
const OTHER: &str = "00000000-0000-4000-8000-000000000002";
const OP: &str = "fixture-operator";
const SECRET: &str = "fixture-proxy-secret-at-least-32-characters";
const SIGNING: &str = "only-for-signing-fixture-cookies";
const ORIGIN: &str = "https://operator.example.test";
const FOREIGN: &str = "https://other.example.test";
const LIVE: &str = "sk_live_fixture";

fn server(key: &str, change: Option<(&str, Option<&str>)>) -> TestServer {
    let until = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    for (name, value) in [
        ("ENABLED", "true"),
        ("ACCOUNT_ID", ACCOUNT),
        ("ORIGIN", ORIGIN),
        ("HOLDER_ID", ACCOUNT),
        ("OPERATOR_ID", OP),
        ("PROXY_SECRET", SECRET),
        ("RUN_ID", OTHER),
        ("UNTIL", until.as_str()),
        ("PORTAL_CONFIG", "bpc_fixture"),
    ] {
        std::env::set_var(format!("BILLING_LIVE_{name}"), value);
    }
    if let Some((name, value)) = change {
        let var = format!("BILLING_LIVE_{name}");
        match value {
            Some(v) => std::env::set_var(var, v),
            None => std::env::remove_var(var),
        }
    }
    let config = ServiceConfig {
        stripe_api_key: Some(key.into()),
        auth_cookie_secret: Some(SIGNING.into()),
        cors_origins: vec![ORIGIN.into(), FOREIGN.into()],
        ..Default::default()
    };
    let mut state = AppState::new(Arc::new(FixtureStore), config);
    // Gate configuration has the fixture key, but there is no callable provider.
    state.stripe = None;
    TestServer::new(create_router(state)).unwrap()
}

fn cookie(id: &str) -> String {
    use jsonwebtoken::{encode, EncodingKey, Header};
    let header = Header {
        kid: Some("jFNXMnFjGrSoDafnLQBohoCNalWcFcTjnKEbkRzWFBHyYJFikdLMHP".into()),
        ..Header::default()
    };
    let token = encode(
        &header,
        &serde_json::json!({"id": id}),
        &EncodingKey::from_secret(SIGNING.as_bytes()),
    )
    .unwrap();
    format!("access_token={token}")
}

#[derive(Clone, Copy)]
struct Credentials<'a> {
    operator: Option<&'a str>,
    secret: Option<&'a str>,
    cookie: Option<&'a str>,
    origin: Option<&'a str>,
}
impl Credentials<'_> {
    fn request(self, app: &TestServer, path: &str) -> TestRequest {
        let mut req = if path == ROUTES[0] {
            app.get(path)
        } else {
            app.post(path)
        };
        for (name, value) in [
            ("x-billing-operator", self.operator),
            ("x-billing-proxy-secret", self.secret),
            ("cookie", self.cookie),
            ("origin", self.origin),
        ] {
            if let Some(v) = value {
                req = req.add_header(name, v);
            }
        }
        req
    }
}

fn credentials(holder: &str) -> Credentials<'_> {
    Credentials {
        operator: Some(OP),
        secret: Some(SECRET),
        cookie: Some(holder),
        origin: Some(ORIGIN),
    }
}

#[tokio::test]
async fn invalid_live_gate_is_absent() {
    let _guard = ENV.lock().await;
    let holder = cookie(ACCOUNT);
    let valid = credentials(&holder);
    let far = (Utc::now() + chrono::Duration::hours(25)).to_rfc3339();
    for (key, change) in [
        (LIVE, Some(("ENABLED", Some("false")))),
        ("sk_test_fixture", None),
        (LIVE, Some(("ACCOUNT_ID", Some("invalid")))),
        (
            LIVE,
            Some(("ORIGIN", Some("https://operator.example.test/"))),
        ),
        (LIVE, Some(("HOLDER_ID", None))),
        (LIVE, Some(("OPERATOR_ID", None))),
        (LIVE, Some(("PROXY_SECRET", Some("short")))),
        (LIVE, Some(("RUN_ID", Some("invalid")))),
        (LIVE, Some(("UNTIL", Some("invalid")))),
        (LIVE, Some(("UNTIL", Some(far.as_str())))),
        (LIVE, Some(("PORTAL_CONFIG", None))),
        (LIVE, Some(("PORTAL_CONFIG", Some("invalid")))),
        (LIVE, Some(("UNTIL", Some("2000-01-01T00:00:00Z")))),
    ] {
        let app = server(key, change);
        for path in ROUTES {
            valid.request(&app, path).await.assert_status_not_found();
        }
    }
}

#[tokio::test]
async fn live_gate_rejects_before_provider_or_store() {
    let _guard = ENV.lock().await;
    let holder = cookie(ACCOUNT);
    let valid = credentials(&holder);
    let app = server(LIVE, None);
    let other = cookie(OTHER);
    for path in ROUTES {
        if cfg!(feature = "test-auth") {
            valid.request(&app, path).await.assert_status_not_found();
            continue;
        }
        for creds in [
            Credentials {
                operator: None,
                ..valid
            },
            Credentials {
                operator: Some("other"),
                ..valid
            },
            Credentials {
                secret: None,
                ..valid
            },
            Credentials {
                secret: Some("wrong"),
                ..valid
            },
        ] {
            creds.request(&app, path).await.assert_status_forbidden();
        }
        // A trusted value alongside a second, client-supplied value is ambiguous.
        for header in ["x-billing-operator", "x-billing-proxy-secret"] {
            valid
                .request(&app, path)
                .add_header(header, "spoofed")
                .await
                .assert_status_forbidden();
        }
        let missing_holder = Credentials {
            cookie: None,
            ..valid
        }
        .request(&app, path)
        .await;
        missing_holder.assert_status_unauthorized();
        assert!(missing_holder.text().contains("zero sign in"));
        Credentials {
            cookie: Some(&other),
            ..valid
        }
        .request(&app, path)
        .await
        .assert_status_forbidden();
        if path != ROUTES[0] {
            for origin in [None, Some(FOREIGN)] {
                Credentials { origin, ..valid }
                    .request(&app, path)
                    .await
                    .assert_status_forbidden();
            }
        }
    }
}
