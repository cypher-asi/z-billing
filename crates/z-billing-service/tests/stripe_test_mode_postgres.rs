//! Stripe test-mode records against a disposable PostgreSQL database: they are
//! tagged livemode=false, stored once, shown only on the test-mode readback,
//! and never reach live billing tables (docs/operator-stripe-modes.md).
use std::sync::Arc;

use axum_test::{TestResponse, TestServer};
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::PgStore;

const ORIGIN: &str = "https://staging.example.test";
const SIGNING: &str = "stripe-test-mode-signing-secret-only";
const TEST_WHSEC: &str = "whsec_test_fixture";
const LIVE_WHSEC: &str = "whsec_live_fixture";

fn server(db: &PgPool, account: &str) -> TestServer {
    std::env::set_var("BILLING_CHECK_ENABLED", "true");
    std::env::set_var("BILLING_CHECK_ACCOUNT_ID", account);
    std::env::set_var("BILLING_CHECK_ORIGIN", ORIGIN);
    let config = ServiceConfig {
        cors_origins: vec![ORIGIN.into()],
        auth_cookie_secret: Some(SIGNING.into()),
        auth_base_url: "http://127.0.0.1:1".into(),
        stripe_api_key: Some("sk_live_fixture".into()),
        stripe_webhook_secret: Some(LIVE_WHSEC.into()),
        stripe_test_api_key: Some("sk_test_fixture".into()),
        stripe_test_webhook_secret: Some(TEST_WHSEC.into()),
        ..Default::default()
    };
    TestServer::new(create_router(AppState::new(Arc::new(PgStore::new(db.clone())), config))).unwrap()
}

async fn deliver(app: &TestServer, path: &str, secret: &str, event: &Value) -> TestResponse {
    let body = event.to_string();
    let t = chrono::Utc::now().timestamp();
    let tag = z_billing_service::crypto::hmac_sha256_hex(secret, &format!("{t}.{body}"));
    app.post(path)
        .add_header("stripe-signature", format!("t={t},v1={tag}"))
        .text(body)
        .await
}

fn bearer(account: &str) -> String {
    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some("jFNXMnFjGrSoDafnLQBohoCNalWcFcTjnKEbkRzWFBHyYJFikdLMHP".into());
    let token = encode(&header, &json!({ "id": account }), &EncodingKey::from_secret(SIGNING.as_bytes())).unwrap();
    format!("Bearer {token}")
}

fn checkout_completed(id: &str, user: &str, livemode: bool) -> Value {
    json!({
        "id": id, "type": "checkout.session.completed", "livemode": livemode, "created": 1_800_000_000,
        "data": {"object": {"object": "checkout.session", "id": "cs_test_fixture",
            "customer": "cus_test_fixture", "client_reference_id": user,
            "amount_total": 2000, "currency": "usd"}}
    })
}

/// Counts of every live table a Stripe event could otherwise touch.
async fn live_tables(db: &PgPool) -> (Option<String>, i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT stripe_customer_id FROM accounts), (SELECT balance_cents FROM accounts), \
         (SELECT count(*) FROM credit_transactions), (SELECT count(*) FROM processed_webhooks), \
         (SELECT count(*) FROM compat_customers)",
    )
    .fetch_one(db)
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn test_mode_records_stay_apart_from_live_billing() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL names a disposable PostgreSQL server");
    let admin = PgPool::connect(&url).await.unwrap();
    let name = format!("zpay_test_mode_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {name}")).execute(&admin).await.unwrap();
    let options: PgConnectOptions = url.parse().unwrap();
    let db = PgPoolOptions::new().max_connections(8).connect_with(options.database(&name)).await.unwrap();
    sqlx::migrate!("../z-billing-store/migrations").run(&db).await.unwrap();

    let user = uuid::Uuid::new_v4();
    let account = user.to_string();
    sqlx::query("INSERT INTO accounts(user_id, stripe_customer_id) VALUES ($1, 'cus_live_fixture')")
        .bind(user)
        .execute(&db)
        .await
        .unwrap();
    let before = live_tables(&db).await;
    let app = server(&db, &account);

    // Recorded once, tagged livemode=false; a replay is acknowledged, not duplicated.
    let event = checkout_completed("evt_test_one", &account, false);
    for _ in 0..2 {
        let response = deliver(&app, "/webhooks/stripe/test", TEST_WHSEC, &event).await;
        response.assert_status_ok();
        response.assert_json(&json!({"received": true, "livemode": false}));
    }
    // A live-mode event is refused and not stored.
    deliver(&app, "/webhooks/stripe/test", TEST_WHSEC, &checkout_completed("evt_live_one", &account, true))
        .await
        .assert_status_bad_request();
    let rows: Vec<(String, bool, Option<String>, Option<String>, Option<i64>)> = sqlx::query_as(
        "SELECT event_id, livemode, zero_user_id, stripe_customer_id, amount_cents FROM stripe_test_events",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![("evt_test_one".into(), false, Some(account.clone()), Some("cus_test_fixture".into()), Some(2000))]
    );
    let customer: (String, bool) =
        sqlx::query_as("SELECT stripe_customer_id, livemode FROM stripe_test_customers WHERE zero_user_id = $1")
            .bind(&account)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(customer, ("cus_test_fixture".into(), false));

    // Live billing is untouched: same customer, balance, ledger and receipts.
    assert_eq!(live_tables(&db).await, before);
    assert_eq!(before.0.as_deref(), Some("cus_live_fixture"));

    // The test-mode readback shows only the test record, labelled as test mode.
    let response = app
        .post("/operator/billing-check/readback")
        .add_header("authorization", bearer(&account))
        .add_header("origin", ORIGIN)
        .await;
    response.assert_status_ok();
    assert_eq!(response.header("x-zpay-stripe-mode"), "test");
    let html = response.text();
    assert!(html.contains("Mode: TEST") && html.contains("livemode=false"));
    assert!(html.contains("cus_test_fixture") && html.contains("checkout.session.completed"));
    assert!(html.contains("2000 usd"));
    assert!(!html.contains("cus_live_fixture"));

    // The database itself refuses live-mode rows in the test tables.
    assert!(sqlx::query("INSERT INTO stripe_test_events (event_id, livemode, event_type) VALUES ('evt_x', true, 'x')")
        .execute(&db)
        .await
        .is_err());
    assert!(sqlx::query(
        "INSERT INTO stripe_test_customers (zero_user_id, stripe_customer_id, livemode) VALUES ('u', 'cus_x', true)"
    )
    .execute(&db)
    .await
    .is_err());

    db.close().await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)")).execute(&admin).await.unwrap();
}
