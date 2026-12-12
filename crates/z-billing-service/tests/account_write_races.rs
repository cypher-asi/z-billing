//! Account writes never lose a concurrent grant or usage charge.
//!
//! Each test holds a real grant (`add_credits`) or usage charge
//! (`process_usage`) uncommitted with the account row locked, runs one account
//! write path until it blocks on that lock, then commits the competitor. The
//! path used to rewrite the whole row from a copy read before the commit; now
//! the balance and lifetime totals must equal the seed plus the ledger.
//!
//! Runs against a disposable PostgreSQL server named by `DATABASE_URL`. Each
//! test creates and drops its own database. The handlers call the blocking
//! `Store` API, so these use a multi-thread runtime instead of `sqlx::test`.
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::Utc;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, Postgres, Transaction};
use tower::Service;
use z_billing_core::{Account, CreditTransaction, UsageEvent, UsageMetric, UsageSource, UserId};
use z_billing_service::handlers::credits::{try_daily_grant, try_monthly_allowance};
use z_billing_service::handlers::subscriptions::save_stripe_customer;
use z_billing_service::service_access::{ServiceCaller, ServiceCallers};
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::{postgres::conn, PgStore};
#[path = "support/stripe_plans.rs"]
mod stripe_plans;

#[path = "support/zauth.rs"]
mod zauth;

const SEED_CENTS: i64 = 1000;
const GRANT_CENTS: i64 = 300;
const CHARGE_CENTS: i64 = 40;
const JWT_SECRET: &str = "race-test-signing-secret-only";
const ZOS_KID: &str = "jFNXMnFjGrSoDafnLQBohoCNalWcFcTjnKEbkRzWFBHyYJFikdLMHP";
const WEBHOOK_SECRET: &str = "fixture-signature";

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
        let name = format!("zpay_race_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
            .unwrap();
        let options: PgConnectOptions = url.parse().unwrap();
        let pool = PgPoolOptions::new()
            .max_connections(12)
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

/// The concurrent writer whose effect must survive.
#[derive(Clone, Copy, Debug)]
enum Competitor {
    /// A credit such as a webhook's checkout or allowance grant.
    Grant,
    /// A usage charge.
    Usage,
}

impl Competitor {
    const ALL: [Self; 2] = [Self::Grant, Self::Usage];

    /// Apply the competitor's write and return its still-open transaction,
    /// which holds the account row lock. With `create` it first inserts the
    /// seeded account in the same transaction, like a first request would.
    async fn hold(self, db: &PgPool, user: UserId, create: bool) -> Transaction<'static, Postgres> {
        let mut tx = db.begin().await.unwrap();
        if create {
            assert!(conn::create_account(&mut tx, &seeded(user, false))
                .await
                .unwrap());
        }
        match self {
            Self::Grant => {
                let record = CreditTransaction::purchase(user, GRANT_CENTS, 0, "race grant".into());
                conn::add_credits(&mut tx, &user, GRANT_CENTS, &record)
                    .await
                    .unwrap();
            }
            Self::Usage => {
                let event = usage_event(user);
                let record = CreditTransaction::usage(
                    user,
                    CHARGE_CENTS,
                    0,
                    "race charge".into(),
                    json!({}),
                );
                conn::process_usage(&mut tx, &event, &record).await.unwrap();
            }
        }
        tx
    }
}

fn usage_event(user: UserId) -> UsageEvent {
    UsageEvent {
        event_id: format!("race_{}", uuid::Uuid::new_v4()),
        user_id: user,
        agent_id: None,
        source: UsageSource::AuraRuntime,
        metric: UsageMetric::ApiCalls {
            endpoint: "race".into(),
        },
        quantity: 1.0,
        cost_cents: CHARGE_CENTS,
        timestamp: Utc::now(),
        metadata: json!({}),
    }
}

/// An account with the seed balance, optionally past its signup grant so the
/// lazy daily and monthly grants are due.
fn seeded(user: UserId, signed_up: bool) -> Account {
    let mut account = Account::new(user);
    account.balance_cents = SEED_CENTS;
    account.lifetime_purchased_cents = SEED_CENTS;
    if signed_up {
        account.signup_grant_at = Some(Utc::now() - chrono::Duration::days(60));
    }
    account
}

async fn seed(db: &PgPool, signed_up: bool) -> UserId {
    let user = UserId::generate();
    let mut connection = db.acquire().await.unwrap();
    assert!(
        conn::create_account(&mut connection, &seeded(user, signed_up))
            .await
            .unwrap()
    );
    user
}

/// Wait until a statement in this database is blocked on a lock.
async fn wait_until_blocked(db: &PgPool) {
    let blocked = async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(db)
            .await
            .unwrap();
            if waiting > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), blocked)
        .await
        .expect("the write path never waited for the competitor's row lock");
}

/// Hold the competitor, run `path` until it blocks on the competitor's lock,
/// commit the competitor and return the path's result.
async fn race<F>(
    db: &PgPool,
    user: UserId,
    competitor: Competitor,
    create: bool,
    path: F,
) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let held = competitor.hold(db, user, create).await;
    let task = tokio::spawn(path);
    wait_until_blocked(db).await;
    held.commit().await.unwrap();
    task.await.unwrap()
}

/// The stored balance and totals must equal the seed plus every ledger entry,
/// and the competitor's entry must be among them.
async fn assert_nothing_lost(db: &PgPool, user: UserId, competitor: Competitor) {
    let (balance, lifetime_purchased, lifetime_used): (i64, i64, i64) = sqlx::query_as(
        "SELECT balance_cents, lifetime_purchased_cents, lifetime_used_cents
         FROM accounts WHERE user_id = $1",
    )
    .bind(user.as_uuid())
    .fetch_one(db)
    .await
    .unwrap();
    let (total, credited, charged, competitor_entries): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT COALESCE(SUM(amount_cents), 0)::BIGINT,
                COALESCE(SUM(amount_cents) FILTER (WHERE amount_cents > 0), 0)::BIGINT,
                COALESCE(-SUM(amount_cents) FILTER (WHERE amount_cents < 0), 0)::BIGINT,
                count(*) FILTER (WHERE description LIKE 'race %')
         FROM credit_transactions WHERE user_id = $1",
    )
    .bind(user.as_uuid())
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(competitor_entries, 1, "{competitor:?} entry missing");
    assert_eq!(
        (balance, lifetime_purchased, lifetime_used),
        (SEED_CENTS + total, SEED_CENTS + credited, charged),
        "{competitor:?} lost: account disagrees with the ledger",
    );
}

async fn count_entries(db: &PgPool, user: UserId, kind: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM credit_transactions WHERE user_id = $1 AND transaction_type = $2",
    )
    .bind(user.as_uuid())
    .bind(kind)
    .fetch_one(db)
    .await
    .unwrap()
}

fn server(db: &PgPool, with_stripe: bool) -> Router {
    server_with(db, with_stripe, ServiceConfig::default())
}

/// [`server`] whose service endpoints let in aura-gateway's token from `zauth`.
fn gateway_server(db: &PgPool, zauth: &wiremock::MockServer) -> Router {
    let service_callers = ServiceCallers::parse(&[ServiceCaller {
        name: "aura-gateway",
        identity_id: Some(zauth::GATEWAY),
    }])
    .unwrap();
    let base = ServiceConfig {
        auth_base_url: zauth.uri(),
        service_callers,
        ..ServiceConfig::default()
    };
    server_with(db, false, base)
}

fn server_with(db: &PgPool, with_stripe: bool, base: ServiceConfig) -> Router {
    let config = ServiceConfig {
        auth_cookie_secret: Some(JWT_SECRET.into()),
        stripe_api_key: with_stripe.then(|| "fixture".into()),
        stripe_webhook_secret: with_stripe.then(|| WEBHOOK_SECRET.into()),
        ..base
    };
    let mut state = AppState::new(Arc::new(PgStore::new(db.clone())), config);
    state.plans = stripe_plans::fixed(&stripe_plans::pro_only("price_fixture_pro"));
    create_router(state)
}

/// POST `body` to `path` with one extra header and return the status and JSON reply.
async fn post(
    mut app: Router,
    path: &str,
    header: (&str, String),
    body: String,
) -> (StatusCode, Value) {
    let request = Request::post(path)
        .header("content-type", "application/json")
        .header(header.0, header.1)
        .body(Body::from(body))
        .unwrap();
    // A Router is always ready, so call it directly.
    let response = app.call(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn user_header(user: UserId) -> String {
    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some(ZOS_KID.into());
    let claims = json!({"id": user.to_string()});
    let token = encode(
        &header,
        &claims,
        &EncodingKey::from_secret(JWT_SECRET.as_bytes()),
    )
    .unwrap();
    format!("Bearer {token}")
}

fn balance_tx() -> tokio::sync::broadcast::Sender<String> {
    tokio::sync::broadcast::channel(16).0
}

/// The caller's unlocked snapshot, read before the competitor commits.
async fn snapshot(db: &PgPool, user: UserId) -> Account {
    let mut connection = db.acquire().await.unwrap();
    conn::get_account(&mut connection, &user)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL"]
async fn lazy_daily_grant_keeps_concurrent_grant_and_charge() {
    let test = TestDb::new().await;
    for competitor in Competitor::ALL {
        let user = seed(&test.pool, true).await;
        let account = snapshot(&test.pool, user).await;
        let store = PgStore::new(test.pool.clone());
        let granted = race(&test.pool, user, competitor, false, async move {
            try_daily_grant(&store, &balance_tx(), &account)
                .await
                .unwrap()
        })
        .await;
        assert!(granted.is_some(), "{competitor:?}: daily grant");
        assert_eq!(count_entries(&test.pool, user, "daily_grant").await, 1);
        assert_nothing_lost(&test.pool, user, competitor).await;
    }
    test.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL"]
async fn lazy_monthly_grant_keeps_concurrent_grant_and_charge() {
    let test = TestDb::new().await;
    for competitor in Competitor::ALL {
        let user = seed(&test.pool, true).await;
        let account = snapshot(&test.pool, user).await;
        let store = PgStore::new(test.pool.clone());
        let granted = race(&test.pool, user, competitor, false, async move {
            try_monthly_allowance(&store, &balance_tx(), &account)
                .await
                .unwrap()
        })
        .await;
        assert!(granted.is_some(), "{competitor:?}: monthly grant");
        assert_eq!(
            count_entries(&test.pool, user, "monthly_allowance").await,
            1
        );
        assert_nothing_lost(&test.pool, user, competitor).await;
    }
    test.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL"]
async fn signup_grant_keeps_concurrent_grant_and_charge() {
    let test = TestDb::new().await;
    let zauth = zauth::zauth().await;
    let gateway = format!("Bearer {}", zauth::token(&zauth.uri(), zauth::GATEWAY));
    let app = gateway_server(&test.pool, &zauth);
    for competitor in Competitor::ALL {
        let user = seed(&test.pool, false).await;
        let body = json!({"user_id": user.to_string(), "is_zero_pro": true}).to_string();
        let request = post(
            app.clone(),
            "/v1/credits/signup-grant",
            ("authorization", gateway.clone()),
            body,
        );
        let (status, reply) = race(&test.pool, user, competitor, false, request).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(reply["granted"], json!(true));
        assert_eq!(count_entries(&test.pool, user, "signup_grant").await, 1);
        let account = snapshot(&test.pool, user).await;
        assert!(account.signup_grant_at.is_some() && account.is_zero_pro);
        assert_nothing_lost(&test.pool, user, competitor).await;
    }
    test.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL"]
async fn auto_refill_settings_keep_concurrent_grant_and_charge() {
    let test = TestDb::new().await;
    let app = server(&test.pool, false);
    for competitor in Competitor::ALL {
        let user = seed(&test.pool, true).await;
        let body = json!({"enabled": true, "trigger_below_cents": 200}).to_string();
        let request = post(
            app.clone(),
            "/v1/credits/auto-refill",
            ("authorization", user_header(user)),
            body,
        );
        let (status, reply) = race(&test.pool, user, competitor, false, request).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let refill = snapshot(&test.pool, user).await.auto_refill.unwrap();
        assert!(refill.enabled && refill.trigger_below_cents == 200);
        assert_nothing_lost(&test.pool, user, competitor).await;
    }
    test.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL"]
async fn subscription_setup_keeps_concurrent_grant_and_charge() {
    let test = TestDb::new().await;
    for competitor in Competitor::ALL {
        let user = seed(&test.pool, true).await;
        let store = PgStore::new(test.pool.clone());
        // The write subscribe_zero_pro makes once Stripe returns the customer.
        let saved = race(&test.pool, user, competitor, false, async move {
            save_stripe_customer(&store, &user, "cus_race").unwrap()
        })
        .await;
        assert_eq!(saved.stripe_customer_id.as_deref(), Some("cus_race"));
        assert_nothing_lost(&test.pool, user, competitor).await;
    }
    test.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL"]
async fn subscription_webhook_keeps_concurrent_grant_and_charge() {
    let test = TestDb::new().await;
    let app = server(&test.pool, true);
    for competitor in Competitor::ALL {
        let user = seed(&test.pool, true).await;
        let now = Utc::now().timestamp();
        let event = json!({"id": format!("evt_{user}"), "type": "customer.subscription.updated",
            "data": {"object": {"id": format!("sub_{user}"), "customer": "cus_hook",
                "status": "active", "metadata": {"user_id": user.to_string()},
                "current_period_start": now, "current_period_end": now + 30 * 86_400,
                "items": {"data": [{"price": {"id": "price_unknown"}}]}}}})
        .to_string();
        let tag =
            z_billing_service::crypto::hmac_sha256_hex(WEBHOOK_SECRET, &format!("{now}.{event}"));
        let signature = ("stripe-signature", format!("t={now},v1={tag}"));
        let request = post(app.clone(), "/webhooks/stripe", signature, event);
        let (status, reply) = race(&test.pool, user, competitor, false, request).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let account = snapshot(&test.pool, user).await;
        assert!(account.subscription.is_some());
        assert_eq!(account.stripe_customer_id.as_deref(), Some("cus_hook"));
        assert_nothing_lost(&test.pool, user, competitor).await;
    }
    test.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL"]
async fn account_creation_keeps_concurrent_first_grant_and_charge() {
    let test = TestDb::new().await;
    let app = server(&test.pool, false);
    for competitor in Competitor::ALL {
        // The competitor creates the account and moves its balance; the
        // creation request saw no account and inserts once it may.
        let user = UserId::generate();
        let request = post(
            app.clone(),
            "/v1/accounts",
            ("authorization", user_header(user)),
            "{}".into(),
        );
        let (status, reply) = race(&test.pool, user, competitor, true, request).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let stored = snapshot(&test.pool, user).await;
        assert_eq!(reply["balance_cents"], json!(stored.balance_cents));
        assert_nothing_lost(&test.pool, user, competitor).await;
    }
    test.finish().await;
}
