//! Stripe plan products for integration tests: the plans as Stripe lists
//! them, tagged with `zpay_plan` the way the user tagged the live products
//! (Pro USD 20, Crusader USD 60, Z Sage USD 200 a month).
//!
//! Include with `#[path = "support/stripe_plans.rs"] mod stripe_plans;`.
#![allow(dead_code)]

use serde_json::{json, Value};
use std::sync::Arc;
use z_billing_service::settings::STRIPE_PLANS;
use z_billing_service::stripe::plans::PlanCatalog;

/// The live Z Sage product id.
pub const SAGE_PRODUCT: &str = "prod_UOyJaHPI7slHWV";

/// An active product whose default price is the active monthly USD price
/// `price` of `cents`.
pub fn product(id: &str, name: &str, tag: Option<&str>, price: &str, cents: i64) -> Value {
    let metadata = tag.map_or_else(|| json!({}), |tag| json!({ "zpay_plan": tag }));
    json!({
        "id": id, "object": "product", "active": true, "livemode": true,
        "name": name, "metadata": metadata,
        "default_price": {
            "id": price, "object": "price", "active": true, "livemode": true,
            "product": id, "currency": "usd", "unit_amount": cents,
            "type": "recurring", "billing_scheme": "per_unit",
            "recurring": {"interval": "month", "interval_count": 1, "usage_type": "licensed"}
        }
    })
}

/// The three tagged plan products.
pub fn live_products() -> Vec<Value> {
    vec![
        product("prod_pro", "Pro", Some("pro"), "price_pro_20", 2000),
        product("prod_crusader", "Crusader", Some("crusader"), "price_crusader_60", 6000),
        product(SAGE_PRODUCT, "Z Sage", Some("sage"), "price_sage_200", 20000),
    ]
}

/// Only a Pro product, whose default price is `price`.
pub fn pro_only(price: &str) -> Vec<Value> {
    vec![product("prod_fixture_pro", "Pro", Some("pro"), price, 2000)]
}

/// A catalog that always answers `products` and never calls Stripe.
pub fn fixed(products: &[Value]) -> Arc<PlanCatalog> {
    Arc::new(PlanCatalog::fixed_for_tests(STRIPE_PLANS, products))
}

/// Stripe's `GET /v1/products` answer listing `products`.
pub fn products_page(products: &[Value]) -> Value {
    json!({ "object": "list", "url": "/v1/products", "has_more": false, "data": products })
}
