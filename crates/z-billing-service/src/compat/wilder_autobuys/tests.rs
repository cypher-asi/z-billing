use super::*;
use axum::http::Method;
use axum_test::{TestRequest, TestResponse, TestServer};
use jsonwebtoken::{encode, EncodingKey, Header};
use wiremock::{
    matchers::{body_string, method, path},
    Mock, MockServer, ResponseTemplate,
};

const BASE: &str = "/api/wilder-packs/autobuys";
fn server(db: &sqlx::PgPool, origin: &str, card: bool) -> TestServer {
    let state = AppState::new(
        Arc::new(z_billing_store::PgStore::new(db.clone())),
        crate::ServiceConfig {
            auth_cookie_secret: Some("fixture".into()),
            stripe_api_key: card.then(|| "sk_fixture".into()),
            ..Default::default()
        },
    );
    TestServer::new(routes_at(origin).with_state(Arc::new(state))).unwrap()
}
fn auth(req: TestRequest, user: &str) -> TestRequest {
    let token = encode(
        &Header {
            kid: Some(crate::auth::SELF_SIGNED_KID.into()),
            ..Header::default()
        },
        &json!({"id": user}),
        &EncodingKey::from_secret(b"fixture"),
    )
    .unwrap();
    req.add_header("authorization", format!("Bearer {token}"))
}
fn error(res: TestResponse, status: StatusCode, code: &str) {
    res.assert_status(status);
    assert_eq!(res.json::<Value>()["error"], code);
}
fn wild() -> Value {
    json!({"walletAddress":format!("0x{}", "ab".repeat(20)), "frequency":"daily", "paymentType":"wild", "packsPerPeriod":2, "zeroUserId":"bob", "email":"ignored@example.com", "budgetUsdCents":150, "paymentMethodId":"pm_ignored"})
}
#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn wild_owner_lifecycle(db: sqlx::PgPool) {
    let stripe = MockServer::start().await;
    let app = server(&db, &stripe.uri(), false);
    app.post(BASE)
        .json(&wild())
        .await
        .assert_status_unauthorized();
    let create = || auth(app.post(BASE), "alice").json(&wild());
    let (a, b) = tokio::join!(async { create().await }, async { create().await });
    let (a, b) = if a.status_code() == StatusCode::CREATED {
        (a, b)
    } else {
        (b, a)
    };
    a.assert_status(StatusCode::CREATED);
    b.assert_status(StatusCode::CONFLICT);
    let initial = a.json::<Value>();
    let record = &initial["autobuy"];
    assert_eq!(record.as_object().unwrap().len(), 15);
    assert_eq!(record["budgetUsdCents"], 0);
    assert_eq!(record["packsPerPeriod"], 2);
    let id = record["id"].as_str().unwrap();
    let url = format!("{BASE}/{id}");
    auth(app.get(&url), "alice").await.assert_json(&initial);
    auth(app.get(BASE), "alice")
        .await
        .assert_json(&json!({"autobuys":[record]}));
    auth(app.get(BASE), "bob")
        .await
        .assert_json(&json!({"autobuys":[]}));
    for (who, item) in [
        ("bob", url.clone()),
        ("alice", format!("{BASE}/{}", Uuid::new_v4())),
    ] {
        for (verb, suffix) in [
            (Method::GET, ""),
            (Method::PATCH, ""),
            (Method::DELETE, ""),
            (Method::POST, "/pause"),
            (Method::POST, "/resume"),
            (Method::POST, "/cancel"),
            (Method::GET, "/runs"),
        ] {
            error(
                auth(app.method(verb, &format!("{item}{suffix}")), who)
                    .json(&json!({}))
                    .await,
                StatusCode::NOT_FOUND,
                "AUTOBUY_NOT_FOUND",
            );
        }
    }
    let action = |s: &str| auth(app.post(&format!("{url}/{s}")), "alice");
    error(
        action("resume").await,
        StatusCode::BAD_REQUEST,
        "AUTOBUY_NOT_PAUSED",
    );
    action("pause").await.assert_status_ok();
    create().await.assert_status(StatusCode::CONFLICT);
    error(
        action("pause").await,
        StatusCode::BAD_REQUEST,
        "AUTOBUY_NOT_ACTIVE",
    );
    let patch=auth(app.patch(&url),"alice").json(&json!({"frequency":"monthly","paymentType":"card","paymentMethodId":"pm_x","budgetUsdCents":999})).await;
    patch.assert_status_ok();
    assert_eq!(patch.json::<Value>()["autobuy"]["paymentType"], "wild");
    action("resume").await.assert_status_ok();
    sqlx::query("UPDATE wilder_packs_autobuys SET status='failed', next_run_at=now()-interval '1 day', consecutive_failures=4,retry_count=3").execute(&db).await.unwrap();
    let other = create().await;
    other.assert_status(StatusCode::CREATED);
    action("resume").await.assert_status(StatusCode::CONFLICT);
    let other = other.json::<Value>();
    auth(
        app.post(&format!(
            "{BASE}/{}/cancel",
            other["autobuy"]["id"].as_str().unwrap()
        )),
        "alice",
    )
    .await
    .assert_status_ok();
    action("resume").await.assert_status_ok();
    assert!(sqlx::query_scalar::<_,bool>("SELECT next_run_at>now() AND consecutive_failures=0 AND retry_count=0 AND paused_at IS NULL AND email IS NULL AND payment_method_id IS NULL AND budget_usd_cents IS NULL AND stripe_customer_id IS NULL FROM wilder_packs_autobuys WHERE id=$1").bind(uuid(id).unwrap()).fetch_one(&db).await.unwrap());
    sqlx::query("INSERT INTO wilder_packs_autobuy_runs(autobuy_id,status,packs_requested,created_at) SELECT $1,'completed',i,now()+i*interval '1 second' FROM generate_series(1,105) i").bind(uuid(id).unwrap()).execute(&db).await.unwrap();
    for (suffix, len) in [("", 50), ("?limit=100", 100)] {
        let res = auth(app.get(&format!("{url}/runs{suffix}")), "alice").await;
        let runs = res.json::<Value>();
        let runs = runs["runs"].as_array().unwrap();
        assert_eq!(runs.len(), len);
        assert_eq!(runs[0]["packsRequested"], 105);
        assert_eq!(runs[0].as_object().unwrap().len(), 11);
    }
    auth(app.get(&format!("{url}/runs?limit=101")), "alice")
        .await
        .assert_status_bad_request();
    auth(app.delete(&url), "alice").await.assert_status_ok();
    error(
        action("cancel").await,
        StatusCode::BAD_REQUEST,
        "AUTOBUY_ALREADY_CANCELLED",
    );
    error(
        auth(app.patch(&url), "alice").json(&json!({})).await,
        StatusCode::BAD_REQUEST,
        "AUTOBUY_CANCELLED",
    );
    create().await.assert_status(StatusCode::CREATED);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM compat_customers WHERE stripe_customer_id IS NOT NULL"
        )
        .fetch_one(&db)
        .await
        .unwrap(),
        0
    );
    assert!(stripe.received_requests().await.unwrap().is_empty());
}
#[sqlx::test(migrations = "../z-billing-store/migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn card_create_replace_and_foreign_rejection(db: sqlx::PgPool) {
    let stripe = MockServer::start().await;
    let app = server(&db, &stripe.uri(), true);
    Mock::given(method("POST"))
        .and(path("/v1/customers"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"cus_a"})))
        .expect(1)
        .mount(&stripe)
        .await;
    for pm in ["pm_new", "pm_replace", "pm_foreign"] {
        Mock::given(method("GET"))
            .and(path(format!("/v1/payment_methods/{pm}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"id":pm,"customer":(pm=="pm_foreign").then_some("cus_other")}),
            ))
            .mount(&stripe)
            .await;
        if pm != "pm_foreign" {
            Mock::given(method("POST"))
                .and(path(format!("/v1/payment_methods/{pm}/attach")))
                .and(body_string("customer=cus_a"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({"id":pm,"customer":"cus_a"})),
                )
                .expect(1)
                .mount(&stripe)
                .await;
        }
    }
    let create = |pm| {
        auth(app.post(BASE),"alice").json(&json!({"walletAddress":wild()["walletAddress"],"frequency":"weekly","email":"a@example.org","budgetUsdCents":101,"packsPerPeriod":4,"paymentMethodId":pm}))
    };
    create("pm_foreign").await.assert_status_not_found();
    let res = create("pm_new").await;
    res.assert_status(StatusCode::CREATED);
    let value = res.json::<Value>();
    assert!(value["autobuy"]["packsPerPeriod"].is_null());
    let url = format!("{BASE}/{}", value["autobuy"]["id"].as_str().unwrap());
    let replace = |pm| {
        auth(app.patch(&url), "alice").json(&json!({"paymentMethodId":pm,"paymentType":"wild"}))
    };
    replace("pm_replace").await.assert_status_ok();
    replace("pm_foreign").await.assert_status_not_found();
    assert!(sqlx::query_scalar::<_,bool>("SELECT payment_method_id='pm_replace' AND payment_type='card' AND stripe_customer_id='cus_a' AND packs_per_period IS NULL FROM wilder_packs_autobuys").fetch_one(&db).await.unwrap());
}
