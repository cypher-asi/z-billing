//! Copies of one signed Stripe event that reach the HTTP endpoint at the same
//! moment grant the credit exactly once.
//!
//! The router is served on a loopback TCP port and every copy is a separate
//! HTTP request from its own task, released together by a barrier, so each
//! one runs the real handler on its own connection and database transaction.
//! The `invoice.paid` fixture carries no billing period, so the monthly
//! allowance has no period-level dedupe: only the event claim, taken in the
//! same transaction as the grant, can stop a second grant.
//!
//! Runs against a disposable PostgreSQL server named by `DATABASE_URL`. The
//! test creates and drops its own database. The handlers call the blocking
//! `Store` API, so this uses a multi-thread runtime instead of `sqlx::test`.
use std::sync::Arc;

use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::sync::Barrier;
use z_billing_core::Plan;
use z_billing_service::crypto::hmac_sha256_hex;
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::PgStore;
#[path = "support/stripe_plans.rs"]
mod stripe_plans;

const WEBHOOK_SECRET: &str = "fixture-signature";
/// Concurrent copies of the same event in one round.
const COPIES: usize = 8;
/// Rounds, each with a fresh account and event ID.
const ROUNDS: usize = 5;

/// A database of its own on the disposable server, dropped by [`Self::finish`].
struct TestDb {
    admin: PgPool,
    name: String,
    pool: PgPool,
}

impl TestDb {
    async fn new() -> Self {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL names a disposable server");
        let admin = PgPool::connect(&url).await.unwrap();
        let name = format!("zpay_webhook_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
            .unwrap();
        let options: PgConnectOptions = url.parse().unwrap();
        let pool = PgPoolOptions::new()
            .max_connections(u32::try_from(COPIES * 2).unwrap())
            .connect_with(options.database(&name))
            .await
            .unwrap();
        sqlx::migrate!("../z-billing-store/migrations")
            .run(&pool)
            .await
            .unwrap();
        Self { admin, name, pool }
    }

    async fn finish(self) {
        self.pool.close().await;
        sqlx::query(&format!("DROP DATABASE {} WITH (FORCE)", self.name))
            .execute(&self.admin)
            .await
            .unwrap();
    }
}

/// Serve the real router on an ephemeral loopback port and return its base URL.
async fn serve(db: &PgPool) -> String {
    let config = ServiceConfig {
        stripe_api_key: Some("fixture".into()),
        stripe_webhook_secret: Some(WEBHOOK_SECRET.into()),
        ..Default::default()
    };
    let mut state = AppState::new(Arc::new(PgStore::new(db.clone())), config);
    // A known plan product makes the renewal's unknown price read as Mortal.
    state.plans = stripe_plans::fixed(&stripe_plans::pro_only("price_fixture_pro"));
    let router = create_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

/// The `stripe-signature` header Stripe would send for this body.
fn signature(body: &str) -> String {
    let timestamp = chrono::Utc::now().timestamp();
    let tag = hmac_sha256_hex(WEBHOOK_SECRET, &format!("{timestamp}.{body}"));
    format!("t={timestamp},v1={tag}")
}

/// A subscription renewal for `customer` with no billing period on it.
fn renewal(event_id: &str, customer: &str) -> Value {
    json!({
        "id": event_id,
        "type": "invoice.paid",
        "data": {"object": {
            "customer": customer,
            "subscription": format!("sub_{customer}"),
            "billing_reason": "subscription_cycle",
            "amount_paid": 100,
            "lines": {"data": [{"amount": 100, "price": {"id": "price_fixture_unknown"}}]},
        }},
    })
}

async fn seed(db: &PgPool, customer: &str) -> uuid::Uuid {
    let user = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO accounts(user_id,stripe_customer_id) VALUES ($1,$2)")
        .bind(user)
        .bind(customer)
        .execute(db)
        .await
        .unwrap();
    user
}

/// Send `COPIES` identical signed deliveries at once; return each status and body.
async fn deliver_concurrently(base: &str, event: &Value) -> Vec<(u16, Value)> {
    let client = reqwest::Client::new();
    let body = event.to_string();
    let header = signature(&body);
    let barrier = Arc::new(Barrier::new(COPIES));
    let deliveries: Vec<_> = (0..COPIES)
        .map(|_| {
            let request = client
                .post(format!("{base}/webhooks/stripe"))
                .header("stripe-signature", header.clone())
                .header("content-type", "application/json")
                .body(body.clone());
            let barrier = Arc::clone(&barrier);
            tokio::spawn(async move {
                barrier.wait().await;
                let response = request.send().await.unwrap();
                let status = response.status().as_u16();
                (
                    status,
                    response.json::<Value>().await.unwrap_or(Value::Null),
                )
            })
        })
        .collect();
    let mut responses = Vec::with_capacity(COPIES);
    for delivery in deliveries {
        responses.push(delivery.await.unwrap());
    }
    responses
}

/// Balance, monthly-allowance ledger entries and receipts for this event.
async fn effects(db: &PgPool, user: uuid::Uuid, event_id: &str) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT balance_cents,
            (SELECT count(*) FROM credit_transactions
                WHERE user_id = $1 AND transaction_type = 'monthly_allowance'),
            (SELECT count(*) FROM processed_webhooks WHERE event_id = $2)
        FROM accounts WHERE user_id = $1",
    )
    .bind(user)
    .bind(event_id)
    .fetch_one(db)
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL"]
async fn concurrent_copies_of_one_event_grant_once() {
    let test = TestDb::new().await;
    let base = serve(&test.pool).await;
    let allowance = Plan::Mortal.monthly_credits();
    for round in 0..ROUNDS {
        let customer = format!("cus_race_{round}");
        let event_id = format!("evt_race_{round}");
        let user = seed(&test.pool, &customer).await;
        let event = renewal(&event_id, &customer);

        let responses = deliver_concurrently(&base, &event).await;
        for (status, body) in &responses {
            assert_eq!(*status, 200, "round {round}: {body}");
            assert_eq!(*body, json!({"received": true}), "round {round}");
        }
        assert_eq!(
            effects(&test.pool, user, &event_id).await,
            (allowance, 1, 1),
            "round {round}: one grant, one ledger entry, one receipt",
        );
    }
    test.finish().await;
}
