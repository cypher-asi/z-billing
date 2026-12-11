//! The billing catalog API over the real router (docs/billing-catalog.md):
//! public reads, the operator gate on writes and links, and the writes
//! themselves, over the in-memory store and over a disposable PostgreSQL.
//!
//! zero sign in is a wiremock stand-in (tests/support/zauth.rs).

use std::sync::Arc;

use axum::http::{header, StatusCode};
use axum_test::{TestRequest, TestServer};
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use z_billing_service::operator_access::OperatorGrants;
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::{MemoryStore, PgStore, Store};

#[path = "support/zauth.rs"]
mod zauth;
use zauth::{token, MEMBER, OPERATOR};

struct Api {
    server: TestServer,
    zauth: String,
}

impl Api {
    fn new(store: Arc<dyn Store>, zauth: &str) -> Self {
        let config = ServiceConfig {
            auth_base_url: zauth.into(),
            auth_audience: zauth::AUDIENCE.into(),
            operator_grants: OperatorGrants::from_env_value(Some(OPERATOR)),
            ..ServiceConfig::default()
        };
        Self {
            server: TestServer::new(create_router(AppState::new(store, config))).unwrap(),
            zauth: zauth.into(),
        }
    }

    fn as_identity(&self, request: TestRequest, identity: &str) -> TestRequest {
        request.add_header(
            header::AUTHORIZATION,
            format!("Bearer {}", token(&self.zauth, identity)),
        )
    }

    fn operator(&self, request: TestRequest) -> TestRequest {
        self.as_identity(request, OPERATOR)
    }
}

async fn get_json(api: &Api, path: &str) -> Value {
    let response = api.server.get(path).await;
    response.assert_status_ok();
    response.json()
}

fn slugs(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| item["slug"].as_str().unwrap())
        .collect()
}

/// Every operator route, with a body that would succeed for an operator.
fn operator_routes(api: &Api) -> Vec<(&'static str, TestRequest)> {
    let s = &api.server;
    vec![
        (
            "create type",
            s.post("/operator/api/catalog/product-types")
                .json(&json!({"key": "bundle", "name": "Bundle"})),
        ),
        (
            "create project",
            s.post("/operator/api/catalog/projects")
                .json(&json!({"slug": "aura", "name": "AURA"})),
        ),
        (
            "update project",
            s.patch("/operator/api/catalog/projects/zero")
                .json(&json!({"name": "Renamed"})),
        ),
        (
            "create product",
            s.post("/operator/api/catalog/products").json(
                &json!({"project": "zero", "slug": "x", "name": "X", "product_type": "one_time"}),
            ),
        ),
        (
            "update product",
            s.patch("/operator/api/catalog/products/zero-pro")
                .json(&json!({"status": "archived"})),
        ),
        ("list links", s.get("/operator/api/catalog/links")),
        (
            "put link",
            s.put("/operator/api/catalog/links")
                .json(&json!({"source": "stripe_price", "key": "price_x", "product": "zero-pro"})),
        ),
        (
            "delete link",
            s.delete("/operator/api/catalog/links/stripe_price_env/STRIPE_PRICE_PRO"),
        ),
        ("records", s.get("/operator/api/catalog/records")),
    ]
}

async fn public_reads_show_the_seeded_catalog(api: &Api) {
    let types = get_json(api, "/v1/catalog/product-types").await;
    let keys: Vec<_> = types["product_types"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, ["auto_buy", "one_time", "subscription"]);

    let projects = get_json(api, "/v1/catalog/projects").await;
    assert_eq!(slugs(&projects["projects"]), ["wilder-world", "zero"]);

    let zero = get_json(api, "/v1/catalog/projects/zero").await;
    assert_eq!(
        (
            zero["slug"].as_str(),
            zero["name"].as_str(),
            zero["status"].as_str()
        ),
        (Some("zero"), Some("ZERO"), Some("active"))
    );
    assert_eq!(slugs(&zero["products"]), ["zero-credits", "zero-pro"]);

    let products = get_json(api, "/v1/catalog/products").await;
    assert_eq!(slugs(&products["products"]).len(), 4);
    let wilder = get_json(api, "/v1/catalog/products?project=wilder-world").await;
    assert_eq!(
        slugs(&wilder["products"]),
        ["wilder-packs", "wilder-packs-autobuy"]
    );

    let pro = get_json(api, "/v1/catalog/products/zero-pro").await;
    assert_eq!(
        (
            pro["project"].as_str(),
            pro["name"].as_str(),
            pro["product_type"].as_str()
        ),
        (Some("zero"), Some("ZERO Pro"), Some("subscription"))
    );

    for path in [
        "/v1/catalog/projects/nope",
        "/v1/catalog/projects/Not%20A%20Slug",
        "/v1/catalog/products/nope",
        "/v1/catalog/products?project=nope",
    ] {
        let response = api.server.get(path).await;
        response.assert_status(StatusCode::NOT_FOUND);
        assert_eq!(
            response.json::<Value>()["error"]["code"],
            "not_found",
            "{path}"
        );
    }
}

async fn operator_writes_shape_the_catalog(api: &Api) {
    let s = &api.server;
    let created = api
        .operator(
            s.post("/operator/api/catalog/projects")
                .json(&json!({"slug": "aura", "name": "AURA"})),
        )
        .await;
    created.assert_status(StatusCode::CREATED);
    assert_eq!(created.header(header::CACHE_CONTROL), "no-store");
    assert_eq!(created.json::<Value>()["status"], "active");
    let again = api
        .operator(
            s.post("/operator/api/catalog/projects")
                .json(&json!({"slug": "aura", "name": "AURA"})),
        )
        .await;
    again.assert_status(StatusCode::CONFLICT);
    assert_eq!(again.header(header::CACHE_CONTROL), "no-store");

    // Bodies are validated at the boundary; the value rule is in the message.
    let bad = api
        .operator(
            s.post("/operator/api/catalog/projects")
                .json(&json!({"slug": "Bad Slug", "name": "x"})),
        )
        .await;
    bad.assert_status(StatusCode::UNPROCESSABLE_ENTITY);
    assert!(bad.json::<Value>()["error"]["message"]
        .as_str()
        .unwrap()
        .contains("invalid slug"));
    let extra = api
        .operator(
            s.post("/operator/api/catalog/projects")
                .json(&json!({"slug": "x", "name": "x", "status": "active"})),
        )
        .await;
    extra.assert_status(StatusCode::UNPROCESSABLE_ENTITY);
    let form = api
        .operator(s.post("/operator/api/catalog/projects").text("slug=x"))
        .await;
    form.assert_status(StatusCode::UNSUPPORTED_MEDIA_TYPE);

    let created = api
        .operator(
            s.post("/operator/api/catalog/product-types")
                .json(&json!({"key": "bundle", "name": "Bundle"})),
        )
        .await;
    created.assert_status(StatusCode::CREATED);
    let product = json!({"project": "aura", "slug": "aura-pro", "name": "AURA Pro", "product_type": "subscription"});
    api.operator(s.post("/operator/api/catalog/products").json(&product))
        .await
        .assert_status(StatusCode::CREATED);
    let unknown_type =
        json!({"project": "aura", "slug": "aura-x", "name": "X", "product_type": "lifetime"});
    let refused = api
        .operator(s.post("/operator/api/catalog/products").json(&unknown_type))
        .await;
    refused.assert_status(StatusCode::NOT_FOUND);
    assert!(refused.json::<Value>()["error"]["message"]
        .as_str()
        .unwrap()
        .contains("product type"));

    let updated = api
        .operator(
            s.patch("/operator/api/catalog/products/aura-pro")
                .json(&json!({"product_type": "bundle", "status": "archived"})),
        )
        .await;
    updated.assert_status_ok();
    let updated: Value = updated.json();
    assert_eq!(
        (updated["product_type"].as_str(), updated["status"].as_str()),
        (Some("bundle"), Some("archived"))
    );
    let renamed = api
        .operator(
            s.patch("/operator/api/catalog/projects/aura")
                .json(&json!({"name": "AURA Labs"})),
        )
        .await;
    renamed.assert_status_ok();
    assert_eq!(
        get_json(api, "/v1/catalog/projects/aura").await["name"],
        "AURA Labs"
    );
    api.operator(
        s.patch("/operator/api/catalog/products/nope")
            .json(&json!({"name": "x"})),
    )
    .await
    .assert_status(StatusCode::NOT_FOUND);
}

/// Links tie records to products; only operators see or change them.
async fn operator_links_tie_records_to_products(api: &Api) {
    let s = &api.server;
    let link = json!({"source": "stripe_price", "key": "price_aura_pro", "product": "aura-pro"});
    let put = api
        .operator(s.put("/operator/api/catalog/links").json(&link))
        .await;
    put.assert_status_ok();
    assert_eq!(put.json::<Value>()["product"], "aura-pro");
    let links = api
        .operator(s.get("/operator/api/catalog/links?product=aura-pro"))
        .await;
    links.assert_status_ok();
    assert_eq!(links.header(header::CACHE_CONTROL), "no-store");
    assert_eq!(links.json::<Value>()["links"].as_array().unwrap().len(), 1);
    let all = api
        .operator(s.get("/operator/api/catalog/links"))
        .await
        .json::<Value>();
    assert_eq!(all["links"].as_array().unwrap().len(), 10);
    let bad_source = api
        .operator(
            s.put("/operator/api/catalog/links")
                .json(&json!({"source": "invoice", "key": "x", "product": "aura-pro"})),
        )
        .await;
    bad_source.assert_status(StatusCode::UNPROCESSABLE_ENTITY);

    let path = "/operator/api/catalog/links/stripe_price/price_aura_pro";
    api.operator(s.delete(path))
        .await
        .assert_status(StatusCode::NO_CONTENT);
    api.operator(s.delete(path))
        .await
        .assert_status(StatusCode::NOT_FOUND);
    api.operator(s.delete("/operator/api/catalog/links/invoice/x"))
        .await
        .assert_status(StatusCode::NOT_FOUND);

    let records = api.operator(s.get("/operator/api/catalog/records")).await;
    records.assert_status_ok();
    assert!(records.json::<Value>()["records"].is_array());
}

/// Signed out is 401 and signed in without the grant is 403, before any
/// body is read; nothing changes.
async fn operator_routes_refuse_everyone_else(api: &Api) {
    let before = get_json(api, "/v1/catalog/projects").await;
    for (label, request) in operator_routes(api) {
        let response = request.await;
        response.assert_status(StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.header(header::CACHE_CONTROL),
            "no-store",
            "{label}"
        );
        assert_eq!(
            response.json::<Value>()["error"],
            "not_signed_in",
            "{label}"
        );
    }
    for (label, request) in operator_routes(api) {
        let response = api.as_identity(request, MEMBER).await;
        response.assert_status(StatusCode::FORBIDDEN);
        assert_eq!(
            response.json::<Value>()["error"],
            "not_an_operator",
            "{label}"
        );
    }
    assert_eq!(get_json(api, "/v1/catalog/projects").await, before);
    assert_eq!(
        get_json(api, "/v1/catalog/products/zero-pro").await["status"],
        "active"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catalog_api_over_the_memory_store() {
    let zauth = zauth::zauth().await;
    let api = Api::new(Arc::new(MemoryStore::new()), &zauth.uri());
    public_reads_show_the_seeded_catalog(&api).await;
    operator_routes_refuse_everyone_else(&api).await;
    operator_writes_shape_the_catalog(&api).await;
    operator_links_tie_records_to_products(&api).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn catalog_api_over_postgres() {
    let url =
        std::env::var("DATABASE_URL").expect("DATABASE_URL names a disposable PostgreSQL server");
    let admin = PgPool::connect(&url).await.unwrap();
    let name = format!("zpay_catalog_api_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    let options: PgConnectOptions = url.parse().unwrap();
    let db = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options.database(&name))
        .await
        .unwrap();
    sqlx::migrate!("../z-billing-store/migrations")
        .run(&db)
        .await
        .unwrap();

    let zauth = zauth::zauth().await;
    let api = Api::new(Arc::new(PgStore::new(db.clone())), &zauth.uri());
    public_reads_show_the_seeded_catalog(&api).await;
    operator_routes_refuse_everyone_else(&api).await;
    operator_writes_shape_the_catalog(&api).await;
    operator_links_tie_records_to_products(&api).await;

    // Existing ZERO Pro subscriptions are counted under ZERO Pro.
    sqlx::query(
        "INSERT INTO compat_customers (zero_user_id, stripe_customer_id) VALUES ('u1', 'cus_1')",
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO compat_subscriptions (zero_user_id, type) VALUES ('u1', 'ZERO')")
        .execute(&db)
        .await
        .unwrap();
    let records = api
        .operator(api.server.get("/operator/api/catalog/records"))
        .await
        .json::<Value>();
    assert_eq!(
        records["records"],
        json!([{"product": "zero-pro", "source": "compat_subscription_type", "records": 1}])
    );

    db.close().await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
}
