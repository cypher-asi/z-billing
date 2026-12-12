use super::*;
use crate::settings::STRIPE_PLANS;
use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The live Z Sage product (USD 200 a month), as the user created it.
const SAGE_PRODUCT: &str = "prod_UOyJaHPI7slHWV";

fn price(id: &str, cents: i64) -> Value {
    json!({
        "id": id, "object": "price", "active": true, "currency": "usd",
        "unit_amount": cents, "type": "recurring",
        "recurring": {"interval": "month", "interval_count": 1}
    })
}

fn product(id: &str, name: &str, tag: Option<&str>, default_price: Value) -> Value {
    let metadata = tag.map_or_else(|| json!({}), |tag| json!({ "zpay_plan": tag }));
    let mut product = json!({
        "id": id, "object": "product", "active": true, "name": name, "metadata": metadata
    });
    product["default_price"] = default_price;
    product
}

/// The three tagged live products: Pro USD 20, Crusader USD 60, Z Sage USD 200.
fn live_products() -> Vec<Value> {
    vec![
        product("prod_pro", "Pro", Some("pro"), price("price_pro_20", 2000)),
        product("prod_crusader", "Crusader", Some("crusader"), price("price_crusader_60", 6000)),
        product(SAGE_PRODUCT, "Z Sage", Some(" sage "), price("price_sage_200", 20000)),
    ]
}

fn found(map: &PlanMap, key: &str) -> PlanProduct {
    let entry = map.entries().iter().find(|e| e.plan.key == key).unwrap();
    match &entry.resolution {
        Resolution::Found(product) => product.clone(),
        other => panic!("{key}: {other:?}"),
    }
}

#[test]
fn tagged_products_resolve_by_metadata() {
    let map = PlanMap::resolve(STRIPE_PLANS, &live_products());
    assert_eq!(map.checkout_price("pro"), Ok("price_pro_20"));
    assert_eq!(map.checkout_price("crusader"), Ok("price_crusader_60"));
    assert_eq!(map.checkout_price("sage"), Ok("price_sage_200"));
    let sage = found(&map, "sage");
    assert_eq!(sage.id, SAGE_PRODUCT);
    assert_eq!(sage.matched_by, MatchedBy::Metadata);
    // legacy_pro is untagged: unresolved, never sold, blocks nothing.
    assert_eq!(
        map.checkout_price("legacy_pro"),
        Err(PlanUnavailable::NotOffered("legacy_pro".into()))
    );
    let summary = map.summary();
    assert!(summary.contains(&format!("sage -> {SAGE_PRODUCT} \"Z Sage\" (by metadata), price price_sage_200")), "{summary}");
    assert!(summary.contains("legacy_pro -> no product (optional"), "{summary}");
}

#[test]
fn metadata_is_compared_exactly_after_trimming() {
    let products = [
        product("prod_upper", "Something", Some("Pro"), price("price_upper", 2000)),
        product("prod_named", "pro", None, price("price_named", 2000)),
    ];
    let map = PlanMap::resolve(STRIPE_PLANS, &products);
    // "Pro" is not "pro": that product is not the Pro plan, and is reported.
    let pro = found(&map, "pro");
    assert_eq!((pro.id.as_str(), pro.matched_by), ("prod_named", MatchedBy::Name));
    assert!(map.summary().contains("prod_upper has unrecognized zpay_plan=\"Pro\""));
}

#[test]
fn untagged_products_resolve_by_name_ignoring_case() {
    let products = [
        product("prod_sage", "  z SAGE ", None, price("price_sage_200", 20000)),
        product("prod_old_pro", "legacy pro", None, json!("price_old_pro")),
    ];
    let map = PlanMap::resolve(STRIPE_PLANS, &products);
    let sage = found(&map, "sage");
    assert_eq!((sage.id.as_str(), sage.matched_by), ("prod_sage", MatchedBy::Name));
    assert_eq!(map.checkout_price("sage"), Ok("price_sage_200"));
    assert_eq!(found(&map, "legacy_pro").price.as_deref(), Some("price_old_pro"));
}

#[test]
fn a_tagged_product_wins_and_tagged_products_never_match_by_name() {
    let products = [
        product("prod_tagged", "Pro (2025)", Some("pro"), price("price_new", 2000)),
        product("prod_untagged", "Pro", None, price("price_untagged", 2000)),
        // Named "Crusader" but tagged for another plan: not the Crusader product.
        product("prod_sage", "Crusader", Some("sage"), price("price_sage", 20000)),
    ];
    let map = PlanMap::resolve(STRIPE_PLANS, &products);
    assert_eq!(found(&map, "pro").id, "prod_tagged");
    assert_eq!(
        map.checkout_price("crusader"),
        Err(PlanUnavailable::Missing { key: "crusader", name: "Crusader" })
    );
}

#[test]
fn two_matching_products_are_refused() {
    let by_metadata = [
        product("prod_a", "Pro", Some("pro"), price("price_a", 2000)),
        product("prod_b", "Pro monthly", Some("pro"), price("price_b", 2000)),
    ];
    let by_name = [
        product("prod_a", "Crusader", None, price("price_a", 6000)),
        product("prod_b", "crusader", None, price("price_b", 6000)),
    ];
    for (products, key) in [(&by_metadata, "pro"), (&by_name, "crusader")] {
        let map = PlanMap::resolve(STRIPE_PLANS, products);
        let refused = map.checkout_price(key).unwrap_err();
        assert_eq!(
            refused,
            PlanUnavailable::Ambiguous { key: STRIPE_PLANS.iter().find(|p| p.key == key).unwrap().key, products: vec!["prod_a".into(), "prod_b".into()] }
        );
        assert!(refused.to_string().contains("will not guess"));
        // Neither product maps webhooks either.
        assert_eq!(map.plan_for(PriceRef { product: Some("prod_a"), price: None }), None);
    }
}

#[test]
fn no_matching_product_is_refused() {
    let products = [
        product("prod_other", "Z Credits", None, price("price_credits", 500)),
        json!({"id": "prod_archived", "active": false, "name": "Pro", "metadata": {"zpay_plan": "pro"}, "default_price": "price_old"}),
    ];
    let map = PlanMap::resolve(STRIPE_PLANS, &products);
    let refused = map.checkout_price("pro").unwrap_err();
    assert_eq!(refused, PlanUnavailable::Missing { key: "pro", name: "Pro" });
    assert_eq!(
        refused.to_string(),
        "no active Stripe product has metadata zpay_plan=pro or the name \"Pro\""
    );
    assert_eq!(map.plan_for(PriceRef { product: Some("prod_other"), price: None }), None);
}

#[test]
fn a_product_without_an_active_default_price_is_not_sold_but_still_maps() {
    let mut archived = price("price_old", 2000);
    archived["active"] = json!(false);
    for default_price in [Value::Null, archived] {
        let products = [product("prod_pro", "Pro", Some("pro"), default_price)];
        let map = PlanMap::resolve(STRIPE_PLANS, &products);
        assert_eq!(
            map.checkout_price("pro"),
            Err(PlanUnavailable::NoPrice { key: "pro", product: "prod_pro".into() })
        );
        assert_eq!(map.plan_for(PriceRef { product: Some("prod_pro"), price: Some("price_x") }), Some(Plan::Pro));
    }
}

#[test]
fn prices_map_back_to_plans_by_product() {
    let mut products = live_products();
    products.push(product("prod_old_pro", "Legacy Pro", None, price("price_pro_15", 1500)));
    let map = PlanMap::resolve(STRIPE_PLANS, &products);
    let cases = [
        // An earlier price of the Pro product is still Pro.
        (Some("prod_pro"), Some("price_pro_2023"), Some(Plan::Pro)),
        (Some(SAGE_PRODUCT), Some("price_sage_old"), Some(Plan::Sage)),
        (Some("prod_crusader"), None, Some(Plan::Crusader)),
        (Some("prod_old_pro"), Some("price_pro_15"), Some(Plan::Pro)),
        // Without a product, a current default price still maps.
        (None, Some("price_crusader_60"), Some(Plan::Crusader)),
        (Some("prod_unknown"), Some("price_unknown"), Some(Plan::Mortal)),
        (None, None, Some(Plan::Mortal)),
    ];
    for (product, price, plan) in cases {
        assert_eq!(map.plan_for(PriceRef { product, price }), plan, "{product:?} {price:?}");
    }
}

#[test]
fn price_refs_read_every_payload_shape() {
    let cases = [
        (json!({"price": {"id": "price_a", "product": "prod_a"}}), Some("prod_a"), Some("price_a")),
        (json!({"price": {"id": "price_a", "product": {"id": "prod_a", "object": "product"}}}), Some("prod_a"), Some("price_a")),
        (json!({"pricing": {"price_details": {"price": "price_a", "product": "prod_a"}}}), Some("prod_a"), Some("price_a")),
        (json!({"plan": {"id": "price_a", "product": "prod_a"}}), Some("prod_a"), Some("price_a")),
        (json!({"price": {"id": "price_a"}}), None, Some("price_a")),
        (json!({}), None, None),
    ];
    for (item, product, price) in cases {
        assert_eq!(PriceRef::from_item(&item), PriceRef { product, price }, "{item}");
    }
}

// ---------------------------------------------------------------------------
// The cached catalog against a stand-in Stripe.
// ---------------------------------------------------------------------------

fn client(stripe: &MockServer) -> StripeClient {
    StripeClient::new("sk_live_fixture", None)
        .unwrap()
        .with_base_url_for_tests(stripe.uri())
}

fn page(products: Vec<Value>) -> ResponseTemplate {
    let mut list = json!({ "object": "list", "url": "/v1/products", "has_more": false });
    list["data"] = Value::Array(products);
    ResponseTemplate::new(200).set_body_json(list)
}

async fn products_answer(stripe: &MockServer, products: Vec<Value>) -> wiremock::MockGuard {
    Mock::given(method("GET"))
        .and(path("/products"))
        .and(query_param("active", "true"))
        .and(query_param("expand[]", "data.default_price"))
        .respond_with(page(products))
        .mount_as_scoped(stripe)
        .await
}

#[tokio::test]
async fn catalog_resolves_prices_from_stripe_and_caches_them() {
    let stripe = MockServer::start().await;
    let client = client(&stripe);
    let catalog = PlanCatalog::new(STRIPE_PLANS, "live");
    let start = Instant::now();
    let _answer = products_answer(&stripe, live_products()).await;

    let map = catalog.current_at(Some(&client), start).await.unwrap();
    assert_eq!(map.checkout_price("sage"), Ok("price_sage_200"));
    // Within the refresh window Stripe is not asked again.
    let again = catalog.current_at(Some(&client), start + REFRESH_AFTER / 2).await.unwrap();
    assert_eq!(again, map);
    assert_eq!(stripe.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn catalog_follows_product_pages() {
    let stripe = MockServer::start().await;
    let products = live_products();
    Mock::given(method("GET"))
        .and(path("/products"))
        .and(query_param("starting_after", "prod_pro"))
        .respond_with(page(products[1..].to_vec()))
        .mount(&stripe)
        .await;
    Mock::given(method("GET"))
        .and(path("/products"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list", "has_more": true, "data": [products[0].clone()]
        })))
        .mount(&stripe)
        .await;
    let map = PlanCatalog::new(STRIPE_PLANS, "live").current(Some(&client(&stripe))).await.unwrap();
    for key in ["pro", "crusader", "sage"] {
        assert!(map.checkout_price(key).is_ok(), "{key}");
    }
}

#[tokio::test]
async fn catalog_picks_up_a_new_default_price_after_the_refresh_window() {
    let stripe = MockServer::start().await;
    let client = client(&stripe);
    let catalog = PlanCatalog::new(STRIPE_PLANS, "live");
    let start = Instant::now();

    let before = products_answer(&stripe, live_products()).await;
    let map = catalog.current_at(Some(&client), start).await.unwrap();
    assert_eq!(map.checkout_price("pro"), Ok("price_pro_20"));
    drop(before);

    // The Pro price is changed in the dashboard: a new default price.
    let mut changed = live_products();
    changed[0]["default_price"] = price("price_pro_25", 2500);
    let _after = products_answer(&stripe, changed).await;
    let cached = catalog.current_at(Some(&client), start + Duration::from_secs(60)).await.unwrap();
    assert_eq!(cached.checkout_price("pro"), Ok("price_pro_20"));
    let refreshed = catalog.current_at(Some(&client), start + REFRESH_AFTER).await.unwrap();
    assert_eq!(refreshed.checkout_price("pro"), Ok("price_pro_25"));
    // Subscriptions still on the old price keep mapping to Pro by product.
    assert_eq!(
        refreshed.plan_for(PriceRef { product: Some("prod_pro"), price: Some("price_pro_20") }),
        Some(Plan::Pro)
    );
}

#[tokio::test]
async fn unreachable_stripe_refuses_until_it_answers_and_keeps_a_known_mapping() {
    let stripe = MockServer::start().await;
    let client = client(&stripe);
    let catalog = PlanCatalog::new(STRIPE_PLANS, "live");
    let start = Instant::now();

    let down = Mock::given(method("GET"))
        .and(path("/products"))
        .respond_with(ResponseTemplate::new(503))
        .mount_as_scoped(&stripe)
        .await;
    let error = catalog.current_at(Some(&client), start).await.unwrap_err();
    assert!(matches!(error, CatalogError::Unreachable(_)), "{error:?}");
    assert!(error.to_string().starts_with("Stripe plan products could not be looked up"));
    // Within the retry window the failure is answered without asking Stripe.
    let again = catalog.current_at(Some(&client), start + Duration::from_secs(1)).await;
    assert_eq!(again.unwrap_err(), error);
    assert_eq!(stripe.received_requests().await.unwrap().len(), 1);
    drop(down);

    // Stripe answers again after the retry window.
    let up = products_answer(&stripe, live_products()).await;
    let later = start + RETRY_AFTER_FAILURE;
    let map = catalog.current_at(Some(&client), later).await.unwrap();
    assert_eq!(map.checkout_price("pro"), Ok("price_pro_20"));
    drop(up);

    // A later outage keeps the known mapping instead of failing.
    let _down = Mock::given(method("GET"))
        .and(path("/products"))
        .respond_with(ResponseTemplate::new(500))
        .mount_as_scoped(&stripe)
        .await;
    let kept = catalog.current_at(Some(&client), later + REFRESH_AFTER).await.unwrap();
    assert_eq!(kept, map);
}

#[tokio::test]
async fn catalog_without_a_stripe_key_is_unavailable_and_sends_nothing() {
    let catalog = PlanCatalog::new(STRIPE_PLANS, "test");
    assert_eq!(catalog.current(None).await.unwrap_err(), CatalogError::NotConfigured);
}
