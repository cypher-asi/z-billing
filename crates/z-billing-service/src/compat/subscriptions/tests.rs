use super::*;
use std::sync::Arc;
use wiremock::{
    matchers::{body_string_contains, header, header_exists, method, path},
    Mock, MockServer, ResponseTemplate,
};

#[test]
fn cancel_route_and_controller_contract() {
    assert_eq!(
        serde_json::from_value::<Cancel>(json!({})).unwrap().kind(),
        "ZERO"
    );
    assert_eq!(
        serde_json::from_value::<Cancel>(json!({"type":"WILDER"}))
            .unwrap()
            .kind(),
        "WILDER"
    );
    for value in [json!({"type":"OTHER"}), json!({"type":null})] {
        assert!(serde_json::from_value::<Cancel>(value).is_err());
    }
    let now = Utc::now();
    assert!(active("active", None, now));
    for status in ["cancelled", "canceled"] {
        assert!(active(
            status,
            Some(now + chrono::Duration::seconds(1)),
            now
        ));
        assert!(!active(status, Some(now), now));
        assert!(!active(status, None, now));
    }
    assert!(!active(
        "incomplete",
        Some(now + chrono::Duration::days(1)),
        now
    ));
}

#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn controller_mutations(db: sqlx::PgPool) {
    let state = AppState::new(
        Arc::new(z_billing_store::PgStore::new(db.clone())),
        crate::ServiceConfig {
            stripe_api_key: Some("fixture".into()),
            ..Default::default()
        },
    );
    let mock = MockServer::start().await;
    let origin = mock.uri();
    let customer = sqlx::query(
        "INSERT INTO compat_customers VALUES ('owner','cus_owner'),('other','cus_other')",
    );
    customer.execute(&db).await.unwrap();
    let missing = cancel_at(&state, "unknown", "ZERO", &origin)
        .await
        .unwrap_err();
    assert_eq!(
        (missing.0, missing.1),
        (StatusCode::BAD_REQUEST, "USER_NOT_FOUND")
    );
    for (p, fields, response) in [
        (
            "/v1/payment_methods/pm_card/attach",
            vec!["customer=cus_owner"],
            json!({"id":"pm_card"}),
        ),
        (
            "/v1/customers/cus_owner",
            vec!["invoice_settings%5Bdefault_payment_method%5D=pm_card"],
            json!({"id":"cus_owner"}),
        ),
        (
            "/v1/subscriptions",
            vec![
                "customer=cus_owner",
                "items%5B0%5D%5Bprice%5D=price_pro",
                "default_payment_method=pm_card",
                "payment_behavior=default_incomplete",
                "payment_settings%5Bpayment_method_types%5D%5B0%5D=card",
                "payment_settings%5Bsave_default_payment_method%5D=on_subscription",
            ],
            json!({"id":"sub_one","status":"active","created":1710000000,"items":{"data":[{"current_period_end":1910000000}]}}),
        ),
    ] {
        let mut m = Mock::given(method("POST"))
            .and(path(p))
            .and(header("authorization", "Bearer fixture"))
            .and(header_exists("idempotency-key"));
        for f in fields {
            m = m.and(body_string_contains(f));
        }
        m.respond_with(ResponseTemplate::new(200).set_body_json(response))
            .expect(1)
            .mount(&mock)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/v1/payment_intents/pi_one"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"customer":"cus_owner","client_secret":"secret"})),
        )
        .expect(2)
        .mount(&mock)
        .await;
    let body=serde_json::from_value(json!({"billingDetails":{"email":"other@example.org"},"paymentMethodId":"pm_card","stripeCustomerId":"cus_other","type":"WILDER"})).unwrap();
    let call = || subscribe_at(&state, "owner", &body, &origin, "price_pro");
    let intent = async {
        for _ in 0..100 {
            if sqlx::query("UPDATE compat_subscriptions SET latest_payment_intent_id='pi_one' WHERE stripe_subscription_id='sub_one'").execute(&db).await.unwrap().rows_affected()==1{return}
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("subscription not persisted")
    };
    let (a, b, ()) = tokio::join!(call(), call(), intent);
    for r in [a, b] {
        assert_eq!(
            r.unwrap().0,
            json!({"status":"active","clientSecret":"secret","subscriptionId":"sub_one"})
        );
    }
    Mock::given(method("DELETE"))
        .and(path("/v1/subscriptions/sub_one"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id":"sub_one","status":"canceled","canceled_at":1710000300}),
            ),
        )
        .expect(1)
        .mount(&mock)
        .await;
    for (user, kind) in [
        ("owner", "WILDER"),
        ("other", "ZERO"),
        ("owner", "ZERO"),
        ("owner", "ZERO"),
    ] {
        assert_eq!(
            cancel_at(&state, user, kind, &origin).await.unwrap().0,
            json!({"cancelled":true})
        );
    }
    let row:(String,i64,i64,i64)=sqlx::query_as("SELECT status,extract(epoch from subscribed_at)::bigint,extract(epoch from current_period_end)::bigint,extract(epoch from cancelled_at)::bigint FROM compat_subscriptions WHERE zero_user_id='owner' AND type='ZERO'").fetch_one(&db).await.unwrap();
    assert_eq!(
        row,
        ("cancelled".into(), 1710000000, 1910000000, 1710000300)
    );
}

#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn adding_a_compat_card_does_not_allow_a_second_native_subscription(db: sqlx::PgPool) {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO accounts(user_id,subscription) VALUES ($1,'{\"status\":\"active\"}'::jsonb)",
    )
    .bind(id)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO compat_customers VALUES ($1,'cus_existing')")
        .bind(id.to_string())
        .execute(&db)
        .await
        .unwrap();
    let state = AppState::new(
        Arc::new(z_billing_store::PgStore::new(db)),
        crate::ServiceConfig::default(),
    );
    let mock = MockServer::start().await;
    let body =
        serde_json::from_value(json!({"billingDetails":{},"paymentMethodId":"pm_new"})).unwrap();
    let err = subscribe_at(&state, &id.to_string(), &body, &mock.uri(), "price_pro")
        .await
        .unwrap_err();
    assert_eq!(err.0, StatusCode::CONFLICT);
    assert!(mock.received_requests().await.unwrap().is_empty());
}
