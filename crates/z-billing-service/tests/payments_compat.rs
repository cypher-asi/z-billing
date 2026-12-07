//! Router-level contracts that must hold without external services.
use std::sync::Arc;

use axum_test::TestServer;
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::PgStore;

fn offline_server() -> TestServer {
    // Lazy pool deliberately has no server: invalid requests must not touch storage.
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://fixture:fixture@127.0.0.1:1/unused")
        .unwrap();
    let mut config = ServiceConfig::default();
    config.stripe_api_key = Some("fixture-only".into());
    config.stripe_webhook_secret = Some("whsec_fixture_only".into());
    config.payments_internal_token = Some("internal-report-token".into());
    config.service_api_key = Some("usage-only-key".into());
    config.lago_api_url = None;
    config.lago_api_key = None;
    TestServer::new(create_router(AppState::new(
        Arc::new(PgStore::new(pool)),
        config,
    )))
    .unwrap()
}

#[tokio::test]
async fn missing_or_invalid_stripe_signature_fails_before_json_or_storage() {
    let app = offline_server();
    let missing = app.post("/webhooks/stripe").text("not json").await;
    missing.assert_status_bad_request();
    missing.assert_json(&json!({"error":"Missing signature"}));
    let invalid = app
        .post("/webhooks/stripe")
        .add_header("stripe-signature", "bad")
        .text("not json")
        .await;
    invalid.assert_status_bad_request();
    invalid.assert_json(&json!({"error":"Webhook Error: Invalid webhook signature"}));
}

#[tokio::test]
async fn health_remains_public_and_native_account_route_protected() {
    let app = offline_server();
    let health = app.get("/health").await;
    health.assert_status_ok();
    assert_eq!(health.json::<serde_json::Value>()["status"], "ok");
    app.get("/v1/accounts/me")
        .await
        .assert_status_unauthorized();
}

#[tokio::test]
async fn report_rejects_usage_key_before_reading_any_events() {
    let app = offline_server();
    let url = "/internal/billing/subscription-payments?startTs=1&endTs=1000";
    app.get(url).await.assert_status_unauthorized();
    app.get(url)
        .add_header("X-Internal-Token", "usage-only-key")
        .await
        .assert_status_unauthorized();
    app.get("/internal/billing/subscription-payments?limit=101")
        .add_header("X-Internal-Token", "internal-report-token")
        .await
        .assert_status_bad_request();
}

#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn new_user_has_no_cards_and_cannot_access_anothers_card(db: sqlx::PgPool) {
    use jsonwebtoken::{encode, EncodingKey, Header};
    sqlx::query("INSERT INTO compat_customers (zero_user_id,stripe_customer_id) VALUES ('other','cus_other')")
        .execute(&db).await.unwrap();
    let config = ServiceConfig {
        auth_cookie_secret: Some("fixture-secret".into()),
        ..Default::default()
    };
    let app = TestServer::new(create_router(AppState::new(
        Arc::new(PgStore::new(db)),
        config,
    )))
    .unwrap();
    let header = Header {
        kid: Some("jFNXMnFjGrSoDafnLQBohoCNalWcFcTjnKEbkRzWFBHyYJFikdLMHP".into()),
        ..Default::default()
    };
    let token = encode(
        &header,
        &json!({"id":"new"}),
        &EncodingKey::from_secret(b"fixture-secret"),
    )
    .unwrap();
    let bearer = format!("Bearer {token}");
    app.get("/api/payment-methods")
        .await
        .assert_status_unauthorized();
    let list = app
        .get("/api/payment-methods")
        .add_header("authorization", bearer.as_str())
        .await;
    list.assert_status_ok();
    list.assert_json(&json!({"paymentMethods":[],"stripeCustomerId":null}));
    for request in [
        app.get("/api/payment-methods/pm_other"),
        app.delete("/api/payment-methods/pm_other"),
    ] {
        let response = request.add_header("authorization", bearer.as_str()).await;
        response.assert_status_not_found();
        response.assert_json(
            &json!({"error":"PAYMENT_METHOD_NOT_FOUND","message":"Payment method not found"}),
        );
    }
}

#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn signed_tagged_checkout_is_bound_to_customer_and_settled_once(db: sqlx::PgPool) {
    sqlx::query("INSERT INTO compat_credit_checkouts(session_id,owner_id,credit_units,amount_minor,currency,stripe_customer_id) VALUES ('cs_01','alice',550000,499,'usd','cus_alice')").execute(&db).await.unwrap();
    let state = AppState::new(
        Arc::new(PgStore::new(db.clone())),
        ServiceConfig {
            stripe_api_key: Some("fixture".into()),
            stripe_webhook_secret: Some("signed-fixture".into()),
            ..Default::default()
        },
    );
    let app = TestServer::new(create_router(state)).unwrap();
    let deliver = |event_id, customer| {
        let body = json!({"id":event_id,"type":"checkout.session.completed","data":{"object":{"object":"checkout.session","id":"cs_01","mode":"payment","status":"complete","payment_status":"paid","payment_intent":"pi_paid","currency":"usd","amount_total":499,"customer":customer,"metadata":{"type":"credits"}}}}).to_string();
        let stamp = chrono::Utc::now().timestamp();
        let tag = z_billing_service::crypto::hmac_sha256_hex(
            "signed-fixture",
            &format!("{stamp}.{body}"),
        );
        app.post("/webhooks/stripe")
            .add_header("stripe-signature", format!("t={stamp},v1={tag}"))
            .text(body)
    };
    deliver("evt_retry", "cus_other")
        .await
        .assert_status(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
    let (a, b) = tokio::join!(async { deliver("evt_retry", "cus_alice").await }, async {
        deliver("evt_other_delivery", "cus_alice").await
    });
    a.assert_status_ok();
    b.assert_status_ok();
    let total: i64 = sqlx::query_scalar(
        "SELECT SUM(credit_units)::bigint FROM compat_credit_ledger WHERE owner_id='alice'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(total, 550000);
    let native_count: i64 = sqlx::query_scalar("SELECT count(*) FROM credit_transactions")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(native_count, 0);
}

#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn top_og_filters_then_limits_and_requires_internal_token(db: sqlx::PgPool) {
    sqlx::query("INSERT INTO compat_customers VALUES ('later','cus_later'),('older','cus_older'),('excluded','cus_no')").execute(&db).await.unwrap();
    sqlx::query("INSERT INTO compat_subscriptions (zero_user_id,type,status,first_subscribed_at,current_period_end) VALUES ('later','ZERO','active','2021-01-01',NULL),('older','ZERO','cancelled','2020-01-01',now()+interval '1 day'),('excluded','WILDER','active','2018-01-01',NULL)").execute(&db).await.unwrap();
    let config = ServiceConfig {
        payments_internal_token: Some("fixture-og".into()),
        ..Default::default()
    };
    let app = TestServer::new(create_router(AppState::new(
        Arc::new(PgStore::new(db)),
        config,
    )))
    .unwrap();
    let url = "/internal/billing/top-og-candidates?limit=1";
    app.get(url).await.assert_status_unauthorized();
    let page = app
        .get(url)
        .add_header("X-Internal-Token", "fixture-og")
        .await;
    page.assert_status_ok();
    let data = page.json::<serde_json::Value>();
    assert_eq!(data["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(data["candidates"][0]["zeroUserId"], "older");
}

#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn debit_binds_owner_and_replay_returns_current_balance(db: sqlx::PgPool) {
    use jsonwebtoken::{encode, EncodingKey, Header};
    sqlx::query("INSERT INTO compat_customers VALUES ('alice','cus_alice'),('bob','cus_bob')")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO compat_credit_ledger(owner_id,credit_units) VALUES ('alice',20),('bob',10)",
    )
    .execute(&db)
    .await
    .unwrap();
    let config = ServiceConfig {
        auth_cookie_secret: Some("fixture-secret".into()),
        payments_internal_token: Some("debit-internal".into()),
        ..Default::default()
    };
    let app = TestServer::new(create_router(AppState::new(
        Arc::new(PgStore::new(db)),
        config,
    )))
    .unwrap();
    let header = Header {
        kid: Some("jFNXMnFjGrSoDafnLQBohoCNalWcFcTjnKEbkRzWFBHyYJFikdLMHP".into()),
        ..Default::default()
    };
    let jwt = encode(
        &header,
        &json!({"id":"alice"}),
        &EncodingKey::from_secret(b"fixture-secret"),
    )
    .unwrap();
    let bearer = format!("Bearer {jwt}");
    let request = |reference| {
        app.post("/api/credits/debit")
            .add_header("authorization", bearer.as_str())
            .json(&json!({"amount":4,"reason":"usage","zeroUserId":"bob","referenceId":reference}))
    };
    let first = request("a").await;
    first.assert_status_ok();
    let first = first.json::<serde_json::Value>();
    assert_eq!(first["balance"], 16);
    request("b").await.assert_status_ok();
    request("a")
        .await
        .assert_json(&json!({"success":true,"balance":12,"transactionId":first["transactionId"]}));
    let internal = |body: serde_json::Value| {
        app.post("/api/credits/debit")
            .add_header("X-Internal-Token", "debit-internal")
            .json(&body)
    };
    internal(json!({"amount":1,"reason":"usage"}))
        .await
        .assert_status_bad_request();
    for (reason, reference) in [
        ("x".repeat(101), "r".into()),
        ("ok".into(), "r".repeat(256)),
    ] {
        internal(json!({"amount":1,"reason":reason,"referenceId":reference,"zeroUserId":"bob"}))
            .await
            .assert_status_bad_request();
    }
    let missing = internal(json!({"amount":1,"reason":"usage"})).await;
    assert_eq!(
        missing.json::<serde_json::Value>()["error"],
        "MISSING_USER_ID"
    );
    let bob =
        internal(json!({"amount":1,"reason":"usage","zeroUserId":"bob","referenceId":"a"})).await;
    bob.assert_status_ok();
    assert_eq!(bob.json::<serde_json::Value>()["balance"], 9);
}

#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn subscription_status_never_substitutes_another_product_or_owner(db: sqlx::PgPool) {
    use jsonwebtoken::{encode, EncodingKey, Header};
    sqlx::query("INSERT INTO compat_customers VALUES ('caller','cus_a'),('other','cus_other')")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO compat_subscriptions(zero_user_id,type,status,stripe_subscription_id) VALUES ('caller','ZERO','active','sub_zero'),('other','WILDER','active','sub_private')").execute(&db).await.unwrap();
    let config = ServiceConfig {
        auth_cookie_secret: Some("fixture-secret".into()),
        ..Default::default()
    };
    let app = TestServer::new(create_router(AppState::new(
        Arc::new(PgStore::new(db)),
        config,
    )))
    .unwrap();
    let header = Header {
        kid: Some("jFNXMnFjGrSoDafnLQBohoCNalWcFcTjnKEbkRzWFBHyYJFikdLMHP".into()),
        ..Default::default()
    };
    let jwt = encode(
        &header,
        &json!({"id":"caller"}),
        &EncodingKey::from_secret(b"fixture-secret"),
    )
    .unwrap();
    let bearer = format!("Bearer {jwt}");
    let get = |url| app.get(url).add_header("authorization", bearer.as_str());
    let zero = get("/api/subscriptions/status").await;
    zero.assert_status_ok();
    assert_eq!(
        zero.json::<serde_json::Value>()["subscription"]["stripeSubscriptionId"],
        "sub_zero"
    );
    get("/api/subscriptions/status?type=WILDER&zeroUserId=other")
        .await
        .assert_json(&json!({"subscription":null}));
    get("/api/subscriptions/status?type=OTHER")
        .await
        .assert_status_bad_request();
}

#[tokio::test]
async fn wildcard_cors_does_not_authorize_credentialed_reads_or_cross_origin_cookie_mutations() {
    let app = offline_server();
    let response = app
        .get("/health")
        .add_header("origin", "https://untrusted.invalid")
        .await;
    response.assert_status_ok();
    assert!(!response
        .headers()
        .contains_key("access-control-allow-credentials"));
    app.post("/api/subscriptions/cancel")
        .add_header("origin", "https://untrusted.invalid")
        .add_header("cookie", "access_token=invalid")
        .text("{}")
        .await
        .assert_status_forbidden();
}

#[tokio::test]
async fn scheduler_requires_dedicated_internal_identity() {
    let app = offline_server();
    let url = "/internal/wilder-packs/run-scheduler";
    app.post(url).await.assert_status_unauthorized();
    app.post(url)
        .add_header("X-Internal-Token", "usage-only-key")
        .await
        .assert_status_unauthorized();
}
