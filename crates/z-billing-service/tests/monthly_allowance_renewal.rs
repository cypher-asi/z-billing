//! Each subscription period gets its monthly allowance exactly once, whichever
//! of the lazy backstop grant and the renewal's `invoice.paid` lands first.
//! Runs against a disposable PostgreSQL database.
use axum_test::{TestResponse, TestServer};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use z_billing_core::{Account, Plan, Subscription, SubscriptionStatus, UserId};
use z_billing_service::config::StripePrices;
use z_billing_service::handlers::credits::try_monthly_allowance;
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::{postgres::conn, PgStore};

const PRICE: &str = "price_renewal_pro";

fn server(db: &PgPool) -> TestServer {
    let config = ServiceConfig {
        stripe_prices: StripePrices { pro: Some(PRICE.into()), ..StripePrices::default() },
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
    let t = Utc::now().timestamp();
    let tag =
        z_billing_service::crypto::hmac_sha256_hex("fixture-signature", &format!("{t}.{bytes}"));
    app.post("/webhooks/stripe")
        .add_header("stripe-signature", format!("t={t},v1={tag}"))
        .text(bytes)
        .await
}

/// The renewal instant: Stripe rolled the period over an hour ago and its
/// `invoice.paid` has not been processed yet.
fn renewal() -> DateTime<Utc> {
    DateTime::from_timestamp(Utc::now().timestamp() - 3_600, 0).unwrap()
}

/// A Pro subscriber whose 30-day lazy timer has elapsed, with the given stored
/// billing period.
async fn seed(db: &PgPool, customer: &str, period: (DateTime<Utc>, DateTime<Utc>)) -> UserId {
    let now = Utc::now();
    let mut account = Account::new(UserId::generate());
    account.stripe_customer_id = Some(customer.into());
    account.signup_grant_at = Some(now - Duration::days(90));
    account.last_monthly_grant_at = Some(now - Duration::days(31));
    account.subscription = Some(Subscription {
        plan: Plan::Pro,
        status: SubscriptionStatus::Active,
        current_period_start: period.0,
        current_period_end: period.1,
        lago_subscription_id: String::new(),
        stripe_subscription_id: Some(format!("sub_{customer}")),
        created_at: now - Duration::days(90),
    });
    let mut connection = db.acquire().await.unwrap();
    conn::create_account(&mut connection, &account)
        .await
        .unwrap();
    account.user_id
}

/// The renewal invoice for the period starting at `start`.
fn invoice_paid(event_id: &str, customer: &str, start: DateTime<Utc>) -> Value {
    let start = start.timestamp();
    let end = start + 30 * 86_400;
    json!({"id": event_id, "type": "invoice.paid", "data": {"object": {
        "id": format!("in_{customer}"),
        "customer": customer,
        "subscription": format!("sub_{customer}"),
        "billing_reason": "subscription_cycle",
        "amount_paid": 2000,
        "period_start": start - 30 * 86_400,
        "period_end": start,
        "lines": {"data": [{"amount": 2000, "price": {"id": PRICE},
            "period": {"start": start, "end": end}}]},
    }}})
}

/// Run the lazy backstop the way a balance check does.
async fn lazy_grant(db: &PgPool, user: &UserId) -> Option<i64> {
    let store = PgStore::new(db.clone());
    let (balance_tx, _rx) = tokio::sync::broadcast::channel(16);
    let mut connection = db.acquire().await.unwrap();
    let account = conn::get_account(&mut connection, user)
        .await
        .unwrap()
        .unwrap();
    drop(connection);
    try_monthly_allowance(&store, &balance_tx, &account)
        .await
        .unwrap()
}

/// (balance, number of monthly allowance entries, their total) for the user.
async fn allowance(db: &PgPool, user: &UserId) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT a.balance_cents, count(t.id), COALESCE(SUM(t.amount_cents), 0)::BIGINT
         FROM accounts a LEFT JOIN credit_transactions t
           ON t.user_id = a.user_id AND t.transaction_type = 'monthly_allowance'
         WHERE a.user_id = $1 GROUP BY a.balance_cents",
    )
    .bind(user.as_uuid())
    .fetch_one(db)
    .await
    .unwrap()
}

fn once() -> (i64, i64, i64) {
    let credits = Plan::Pro.monthly_credits();
    (credits, 1, credits)
}

#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn lazy_grant_then_invoice_paid_grants_period_once(db: PgPool) {
    let app = server(&db);
    let start = renewal();
    // Before the renewal's subscription.updated is synced the stored period has
    // ended; after it, the new period is open with nothing granted yet. The
    // backstop fires in both, and invoice.paid must then grant nothing.
    let cases = [
        ("cus_ended", (start - Duration::days(30), start)),
        ("cus_synced", (start, start + Duration::days(30))),
    ];
    for (customer, period) in cases {
        let user = seed(&db, customer, period).await;
        assert_eq!(
            lazy_grant(&db, &user).await,
            Some(once().0),
            "{customer}: backstop"
        );
        deliver(
            &app,
            &invoice_paid(&format!("evt_{customer}"), customer, start),
        )
        .await
        .assert_status_ok();
        assert_eq!(allowance(&db, &user).await, once(), "{customer}");
    }
}

#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn invoice_paid_then_lazy_grant_grants_period_once(db: PgPool) {
    let app = server(&db);
    let start = renewal();
    let user = seed(&db, "cus_first", (start - Duration::days(30), start)).await;
    deliver(&app, &invoice_paid("evt_first", "cus_first", start))
        .await
        .assert_status_ok();
    assert_eq!(lazy_grant(&db, &user).await, None);
    assert_eq!(allowance(&db, &user).await, once());
}

#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn duplicate_and_concurrent_deliveries_grant_period_once(db: PgPool) {
    let app = server(&db);
    let start = renewal();
    let user = seed(&db, "cus_dup", (start, start + Duration::days(30))).await;
    let event = invoice_paid("evt_dup", "cus_dup", start);
    // A second event for the same invoice and period, e.g. a resend.
    let resent = invoice_paid("evt_dup_resent", "cus_dup", start);
    let (a, b, c, lazy_a, lazy_b) = tokio::join!(
        deliver(&app, &event),
        deliver(&app, &event),
        deliver(&app, &resent),
        lazy_grant(&db, &user),
        lazy_grant(&db, &user),
    );
    for response in [a, b, c] {
        response.assert_status_ok();
        response.assert_json(&json!({"received": true}));
    }
    assert!(
        lazy_a.is_none() || lazy_b.is_none(),
        "two backstop grants: {lazy_a:?} {lazy_b:?}"
    );
    assert_eq!(allowance(&db, &user).await, once());

    // A later redelivery of either event changes nothing.
    deliver(&app, &event).await.assert_status_ok();
    deliver(&app, &resent).await.assert_status_ok();
    assert_eq!(lazy_grant(&db, &user).await, None);
    assert_eq!(allowance(&db, &user).await, once());
}
