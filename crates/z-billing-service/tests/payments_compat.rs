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
    let user_id: uuid::Uuid =
        sqlx::query_scalar("SELECT billing_id FROM compat_customers WHERE zero_user_id='caller'")
            .fetch_one(&db)
            .await
            .unwrap();
    let (id, created): (uuid::Uuid, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "INSERT INTO compat_subscriptions(zero_user_id,type,stripe_subscription_id)
         VALUES ('caller','ZERO','sub_zero') RETURNING id, created_at",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    // The caller has only a WILDER reservation; the other owner has a real subscription.
    sqlx::query("INSERT INTO compat_subscriptions(zero_user_id,type,stripe_subscription_id) VALUES ('caller','WILDER',NULL),('other','WILDER','sub_private')").execute(&db).await.unwrap();
    let config = ServiceConfig {
        auth_cookie_secret: Some("fixture-secret".into()),
        ..Default::default()
    };
    let app = TestServer::new(create_router(AppState::new(
        Arc::new(PgStore::new(db.clone())),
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
    let millis = |date: chrono::DateTime<chrono::Utc>| {
        date.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    };
    assert_eq!(
        zero.json::<serde_json::Value>(),
        json!({"subscription": {
            "id": id, "userId": user_id, "type": "ZERO", "stripeSubscriptionId": "sub_zero",
            "status": null, "latestPaymentIntentId": null, "currentPeriodEnd": null,
            "firstSubscribedAt": null, "subscribedAt": null, "cancelledAt": null,
            "createdAt": millis(created), "updatedAt": millis(created)
        }})
    );
    let updated: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "UPDATE compat_subscriptions SET stripe_subscription_id=NULL, status='cancelled',
         latest_payment_intent_id='pi_last', current_period_end='2024-06-30T12:00:00+02',
         first_subscribed_at='2023-01-01T00:00:00Z', subscribed_at='2024-06-01T00:00:00Z',
         cancelled_at='2024-06-20T12:34:56.123456Z' WHERE id=$1 RETURNING updated_at",
    )
    .bind(id)
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(updated > created);
    assert_eq!(
        get("/api/subscriptions/status?type=ZERO")
            .await
            .json::<serde_json::Value>(),
        json!({"subscription": {
            "id": id, "userId": user_id, "type": "ZERO", "stripeSubscriptionId": null,
            "status": "cancelled", "latestPaymentIntentId": "pi_last",
            "currentPeriodEnd": "2024-06-30T10:00:00.000Z", "firstSubscribedAt": "2023-01-01T00:00:00.000Z",
            "subscribedAt": "2024-06-01T00:00:00.000Z", "cancelledAt": "2024-06-20T12:34:56.123Z",
            "createdAt": millis(created), "updatedAt": millis(updated)
        }})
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

#[tokio::test]
async fn report_rejects_empty_or_reversed_intervals_without_contacting_stripe() {
    let app = offline_server();
    for (start, end) in [(2, 2), (3, 2)] {
        let response = app
            .get(&format!(
                "/internal/billing/subscription-payments?startTs={start}&endTs={end}"
            ))
            .add_header("X-Internal-Token", "internal-report-token")
            .await;
        response.assert_status_bad_request();
    }
}

#[tokio::test]
async fn scheduler_status_is_a_protected_constant_not_a_provider_check() {
    let app = offline_server();
    let url = "/internal/wilder-packs/scheduler-status";
    app.get(url).await.assert_status_unauthorized();
    let response = app
        .get(url)
        .add_header("X-Internal-Token", "internal-report-token")
        .await;
    response.assert_status_ok();
    response.assert_json(&json!({"status":"ok","schedulerEnabled":true}));
}

#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn signed_paid_order_cannot_overwrite_a_storefront_delivery(db: sqlx::PgPool) {
    let owner: uuid::Uuid = sqlx::query_scalar("INSERT INTO compat_customers(zero_user_id,stripe_customer_id) VALUES ('buyer','cus_buyer') RETURNING billing_id")
        .fetch_one(&db).await.unwrap();
    let config = ServiceConfig {
        stripe_api_key: Some("fixture".into()),
        stripe_webhook_secret: Some("fixture-signature".into()),
        payments_internal_token: Some("orders-only".into()),
        ..Default::default()
    };
    let app = TestServer::new(create_router(AppState::new(
        Arc::new(PgStore::new(db.clone())),
        config,
    )))
    .unwrap();
    let deliver = |event_id, sku| {
        let event=json!({"id":event_id,"type":"payment_intent.succeeded","data":{"object":{"id":"pi_pack","amount":499,"amount_received":1,"customer":"cus_buyer","metadata":{"product":"pack","walletAddress":"WALLET","userId":"untrusted","sku":sku}}}}).to_string();
        let t = chrono::Utc::now().timestamp();
        let tag = z_billing_service::crypto::hmac_sha256_hex(
            "fixture-signature",
            &format!("{t}.{event}"),
        );
        app.post("/webhooks/stripe")
            .add_header("stripe-signature", format!("t={t},v1={tag}"))
            .text(event)
    };
    sqlx::query("ALTER TABLE compat_orders ADD CONSTRAINT fixture_reject_pack CHECK (stripe_payment_intent_id <> 'pi_pack')")
        .execute(&db).await.unwrap();
    let failed = deliver("evt_pack_1", "blue").await;
    assert!(failed.status_code().is_server_error());
    sqlx::query("ALTER TABLE compat_orders DROP CONSTRAINT fixture_reject_pack")
        .execute(&db)
        .await
        .unwrap();
    deliver("evt_pack_1", "blue").await.assert_status_ok();
    let list = || {
        app.get("/internal/orders?zeroUserId=buyer")
            .add_header("X-Internal-Token", "orders-only")
    };
    let initial = list().await.json::<serde_json::Value>();
    let paid = &initial["orders"][0];
    assert_eq!(paid["userId"], json!(owner));
    assert_eq!(paid["amountCents"], 499);
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["walletAddress"], "wallet");
    assert_eq!(paid["details"], json!({"sku":"blue"}));
    // Read the stored row to compare timestamps at full PostgreSQL precision.
    let snapshot = || {
        sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT to_jsonb(o) FROM compat_orders o WHERE stripe_payment_intent_id = 'pi_pack'",
        )
        .fetch_one(&db)
    };
    deliver("evt_pack_2", "red").await.assert_status_ok();
    let newer = snapshot().await.unwrap();
    assert_eq!(newer["status"], "paid");
    assert_eq!(newer["details"], json!({"sku":"red"}));
    let (a, b) = tokio::join!(async { deliver("evt_pack_1", "blue").await }, async {
        deliver("evt_pack_1", "blue").await
    });
    for response in [a, b] {
        response.assert_status_ok();
        response.assert_json(&json!({"received":true}));
    }
    assert_eq!(
        snapshot().await.unwrap(),
        newer,
        "replayed paid event changed the stored order"
    );
    let confirmed=app.post("/internal/orders").add_header("X-Internal-Token","orders-only").json(&json!({"zeroUserId":"buyer","stripePaymentIntentId":"pi_pack","product":"pack","amountCents":499,"walletAddress":"wallet","status":"delivered","transactionHash":"chain-confirmation"})).await;
    confirmed.assert_status_ok();
    let delivered = &confirmed.json::<serde_json::Value>()["order"];
    assert_eq!(delivered["id"], paid["id"]);
    assert_eq!(delivered["status"], "delivered");
    assert!(delivered["deliveredAt"].is_string());
    for id in ["evt_pack_1", "evt_pack_retry"] {
        deliver(id, "blue")
            .await
            .assert_json(&json!({"received":true}));
    }
    list().await.assert_json(&json!({"orders":[delivered]}));
}
