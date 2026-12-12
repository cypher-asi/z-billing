//! Signed native Stripe deliveries against a disposable PostgreSQL database.
use axum_test::{TestResponse, TestServer};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use z_billing_core::Plan;
use z_billing_service::config::StripePrices;
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::PgStore;

fn server(db: &PgPool) -> TestServer {
    let config = ServiceConfig {
        stripe_prices: StripePrices { pro: Some("price_fixture_pro".into()), ..StripePrices::default() },
        stripe_api_key: Some("fixture".into()),
        stripe_webhook_secret: Some("fixture-signature".into()),
        ..Default::default()
    };
    TestServer::new(create_router(AppState::new(
        Arc::new(PgStore::new(db.clone())),
        config,
    )))
    .unwrap()
}
async fn deliver(app: &TestServer, event: &Value) -> TestResponse {
    let bytes = event.to_string();
    let t = chrono::Utc::now().timestamp();
    let tag =
        z_billing_service::crypto::hmac_sha256_hex("fixture-signature", &format!("{t}.{bytes}"));
    app.post("/webhooks/stripe")
        .add_header("stripe-signature", format!("t={t},v1={tag}"))
        .text(bytes)
        .await
}
async fn seed(db: &PgPool) -> uuid::Uuid {
    let user = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO accounts(user_id,stripe_customer_id) VALUES ($1,'cus_native')")
        .bind(user)
        .execute(db)
        .await
        .unwrap();
    user
}
// One snapshot checks the account, audit ledger and event/session receipts.
async fn snapshot(db: &PgPool) -> (i64, bool, i64, i64) {
    sqlx::query_as("SELECT balance_cents,last_monthly_grant_at IS NOT NULL,(SELECT count(*) FROM credit_transactions),(SELECT count(*) FROM processed_webhooks) FROM accounts").fetch_one(db).await.unwrap()
}
async fn duplicate(app: &TestServer, event: &Value) {
    let (a, b) = tokio::join!(deliver(app, event), deliver(app, event));
    for response in [a, b] {
        response.assert_status_ok();
        response.assert_json(&json!({"received":true}));
    }
}
#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn invoice_paid_grants_credits_exactly_once(db: PgPool) {
    seed(&db).await;
    let app = server(&db);
    let event = json!({"id":"evt_native","type":"invoice.paid","data":{"object":{"customer":"cus_native","subscription":"sub_native","billing_reason":"subscription_cycle","amount_paid":100,"lines":{"data":[{"amount":100,"price":{"id":"price_fixture_pro"}}]}}}});
    sqlx::query("ALTER TABLE accounts ADD CONSTRAINT fixture_fail_after_grant CHECK (last_monthly_grant_at IS NULL)").execute(&db).await.unwrap();
    assert!(deliver(&app, &event).await.status_code().is_server_error());
    assert_eq!(snapshot(&db).await, (0, false, 0, 0));
    sqlx::query("ALTER TABLE accounts DROP CONSTRAINT fixture_fail_after_grant")
        .execute(&db)
        .await
        .unwrap();
    duplicate(&app, &event).await;
    let expected = (Plan::Pro.monthly_credits(), true, 1, 1);
    assert_eq!(snapshot(&db).await, expected);
    let entry: (String, i64) =
        sqlx::query_as("SELECT transaction_type,amount_cents FROM credit_transactions")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(entry, ("monthly_allowance".into(), expected.0));
    deliver(&app, &event).await.assert_status_ok();
    assert_eq!(snapshot(&db).await, expected);
}
#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn checkout_deduplicates_event_and_session(db: PgPool) {
    let user = seed(&db).await;
    let app = server(&db);
    let mut event = json!({"id":"evt_checkout","type":"checkout.session.completed","data":{"object":{"id":"cs_native","client_reference_id":user,"payment_status":"paid","amount_total":499}}});
    duplicate(&app, &event).await;
    assert_eq!(snapshot(&db).await, (499, false, 1, 2));
    event["id"] = json!("evt_checkout_other");
    deliver(&app, &event).await.assert_status_ok();
    assert_eq!(snapshot(&db).await, (499, false, 1, 3));
}
