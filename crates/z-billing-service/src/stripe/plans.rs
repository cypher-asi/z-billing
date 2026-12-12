//! Each plan's Stripe product and price, looked up in Stripe itself.
//!
//! Code keeps no Stripe ids. For every plan in
//! [`crate::settings::STRIPE_PLANS`] zpay lists the account's active products
//! and picks the one whose metadata `zpay_plan` is the plan's key (compared
//! exactly after trimming spaces). When no product carries that metadata, it
//! picks the untagged product with the plan's name, ignoring case. Two
//! matches, or none, leave the plan unresolved: zpay never guesses. The
//! plan's price is the product's active default price, so a new price set as
//! default in the Stripe dashboard is used without a code change.
//!
//! [`PlanCatalog`] caches the result per Stripe account and refreshes it when
//! a request needs it and the copy is older than [`REFRESH_AFTER`]. Nothing
//! is fetched at startup, so startup never waits on Stripe.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::Mutex;
use z_billing_core::Plan;

use super::StripeClient;
use crate::settings::{StripePlan, PLAN_METADATA_KEY};

/// How long a resolved map is used before the next request refreshes it.
pub const REFRESH_AFTER: Duration = Duration::from_secs(5 * 60);
/// After a failed lookup, how long requests wait before Stripe is asked again.
pub const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(30);
/// Longest a lookup may take before it counts as Stripe being unreachable.
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// How a plan's product was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchedBy {
    /// Its metadata `zpay_plan` is the plan's key.
    Metadata,
    /// It is untagged and has the plan's name, ignoring case.
    Name,
}

/// The Stripe product of one plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanProduct {
    /// `prod_...`.
    pub id: String,
    /// The product's name in Stripe.
    pub name: String,
    /// How it was found.
    pub matched_by: MatchedBy,
    /// The product's active default price (`price_...`); `None` when it has
    /// none, which keeps the plan out of checkout.
    pub price: Option<String>,
}

/// What the lookup found for one plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// Exactly one product matched.
    Found(PlanProduct),
    /// No active product matched.
    Missing,
    /// These active products all matched; none is used.
    Ambiguous(Vec<String>),
}

/// One plan and what was found for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanEntry {
    /// The plan, from settings.
    pub plan: StripePlan,
    /// Its product, if exactly one matched.
    pub resolution: Resolution,
}

/// The plans mapped to Stripe products at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanMap {
    entries: Vec<PlanEntry>,
    /// `(product id, zpay_plan value)` of products tagged with a value that
    /// names no plan, such as a typo.
    unknown_tags: Vec<(String, String)>,
}

/// The product and price a Stripe subscription item or invoice line is for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PriceRef<'a> {
    /// `prod_...`, when the payload carries it.
    pub product: Option<&'a str>,
    /// `price_...`, when the payload carries it.
    pub price: Option<&'a str>,
}

impl<'a> PriceRef<'a> {
    /// Read a subscription item or invoice line: `price.product` and
    /// `price.id`, or (API versions from 2025-03) `pricing.price_details`.
    /// `product` may be an id or an expanded product object.
    #[must_use]
    pub fn from_item(item: &'a Value) -> Self {
        let details = &item["pricing"]["price_details"];
        let price = &item["price"];
        let id = |value: &'a Value| value.as_str().or_else(|| value["id"].as_str());
        Self {
            product: id(&price["product"])
                .or_else(|| id(&details["product"]))
                .or_else(|| id(&item["plan"]["product"])),
            price: price["id"]
                .as_str()
                .or_else(|| details["price"].as_str())
                .or_else(|| item["plan"]["id"].as_str()),
        }
    }

    /// Whether the payload named neither a product nor a price.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.product.is_none() && self.price.is_none()
    }
}

/// Why a plan cannot be sold right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanUnavailable {
    /// zpay does not sell a plan with this key.
    NotOffered(String),
    /// No active product matched.
    Missing {
        /// The plan key.
        key: &'static str,
        /// The fallback product name.
        name: &'static str,
    },
    /// Several active products matched.
    Ambiguous {
        /// The plan key.
        key: &'static str,
        /// The matching product ids.
        products: Vec<String>,
    },
    /// The product has no active default price.
    NoPrice {
        /// The plan key.
        key: &'static str,
        /// The product id.
        product: String,
    },
    /// Stripe could not be asked.
    Catalog(CatalogError),
}

impl fmt::Display for PlanUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOffered(key) => write!(f, "zpay does not sell a plan called '{key}'"),
            Self::Missing { key, name } => write!(
                f,
                "no active Stripe product has metadata {PLAN_METADATA_KEY}={key} or the name \"{name}\""
            ),
            Self::Ambiguous { key, products } => write!(
                f,
                "{} active Stripe products match plan {key} ({}); zpay will not guess which one to sell",
                products.len(),
                products.join(", ")
            ),
            Self::NoPrice { key, product } => write!(
                f,
                "Stripe product {product} of plan {key} has no active default price"
            ),
            Self::Catalog(error) => error.fmt(f),
        }
    }
}

/// Why the products could not be looked up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogError {
    /// No Stripe key for this account.
    NotConfigured,
    /// Stripe failed or did not answer in time.
    Unreachable(String),
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConfigured => {
                f.write_str("Stripe is not configured, so plan products cannot be looked up")
            }
            Self::Unreachable(reason) => {
                write!(f, "Stripe plan products could not be looked up: {reason}")
            }
        }
    }
}

impl PlanMap {
    /// Match `plans` against Stripe `products` (product objects, with
    /// `default_price` expanded or as an id).
    #[must_use]
    pub fn resolve(plans: &[StripePlan], products: &[Value]) -> Self {
        let active: Vec<&Value> = products.iter().filter(|p| is_active(p)).collect();
        let entries = plans
            .iter()
            .map(|plan| PlanEntry {
                plan: plan.clone(),
                resolution: resolve_plan(plan, &active),
            })
            .collect();
        let unknown_tags = active
            .iter()
            .filter_map(|product| {
                let tag = plan_tag(product)?;
                let known = plans.iter().any(|plan| plan.key == tag);
                (!known).then(|| (product_id(product).to_owned(), tag.to_owned()))
            })
            .collect();
        Self { entries, unknown_tags }
    }

    /// Every plan and what was found for it, in settings order.
    #[must_use]
    pub fn entries(&self) -> &[PlanEntry] {
        &self.entries
    }

    /// The price to sell plan `key` with, or why it cannot be sold.
    ///
    /// # Errors
    /// [`PlanUnavailable`] when the plan is not offered at checkout, or its
    /// product is missing, ambiguous or has no active default price.
    pub fn checkout_price(&self, key: &str) -> Result<&str, PlanUnavailable> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.plan.key == key && entry.plan.checkout)
            .ok_or_else(|| PlanUnavailable::NotOffered(key.to_owned()))?;
        let plan_key = entry.plan.key;
        match &entry.resolution {
            Resolution::Found(product) => {
                product.price.as_deref().ok_or_else(|| PlanUnavailable::NoPrice {
                    key: plan_key,
                    product: product.id.clone(),
                })
            }
            Resolution::Missing => Err(PlanUnavailable::Missing {
                key: plan_key,
                name: entry.plan.name,
            }),
            Resolution::Ambiguous(products) => Err(PlanUnavailable::Ambiguous {
                key: plan_key,
                products: products.clone(),
            }),
        }
    }

    /// The plan a subscription on `item` grants, found by its product (so
    /// every price of a plan's product maps to that plan) or, when the
    /// payload has no product, by the products' current default prices.
    ///
    /// An item of any other product is `Mortal`. `None` when no plan has a
    /// product: then nothing can be told apart, and callers must not change
    /// anyone's plan.
    #[must_use]
    pub fn plan_for(&self, item: PriceRef<'_>) -> Option<Plan> {
        let found: Vec<(&StripePlan, &PlanProduct)> = self
            .entries
            .iter()
            .filter_map(|entry| match &entry.resolution {
                Resolution::Found(product) => Some((&entry.plan, product)),
                _ => None,
            })
            .collect();
        if found.is_empty() {
            return None;
        }
        let by_product = item
            .product
            .and_then(|id| found.iter().find(|(_, product)| product.id == id));
        let by_price = || {
            item.price.and_then(|id| {
                found
                    .iter()
                    .find(|(_, product)| product.price.as_deref() == Some(id))
            })
        };
        if let Some((plan, _)) = by_product.or_else(by_price) {
            return Some(plan.plan.clone());
        }
        tracing::warn!(
            product = item.product.unwrap_or(""),
            price = item.price.unwrap_or(""),
            "Stripe price belongs to no zpay plan product, defaulting to Mortal"
        );
        Some(Plan::Mortal)
    }

    /// The mapping in one line, for logs and the operator console.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut parts: Vec<String> = self.entries.iter().map(describe).collect();
        parts.extend(self.unknown_tags.iter().map(|(product, tag)| {
            format!("{product} has unrecognized {PLAN_METADATA_KEY}=\"{tag}\" (ignored)")
        }));
        parts.join("; ")
    }

    /// Log the mapping, and each plan checkout cannot sell as an error. An
    /// unresolved plan that checkout does not offer (`legacy_pro`) is only
    /// a debug line: it is optional.
    fn log(&self, account: &str) {
        tracing::info!(
            stripe_account = account,
            mapping = %self.summary(),
            "Stripe plan products resolved"
        );
        for entry in &self.entries {
            let Err(reason) = self.checkout_price(entry.plan.key) else {
                continue;
            };
            if entry.plan.checkout {
                tracing::error!(
                    stripe_account = account,
                    plan = entry.plan.key,
                    "Plan checkout is off: {reason}"
                );
            } else if !matches!(entry.resolution, Resolution::Found(_)) {
                tracing::debug!(
                    stripe_account = account,
                    plan = entry.plan.key,
                    "Optional plan has no Stripe product"
                );
            }
        }
        for (product, tag) in &self.unknown_tags {
            tracing::warn!(
                stripe_account = account,
                product = %product,
                tag = %tag,
                "Stripe product has a {PLAN_METADATA_KEY} value that names no zpay plan"
            );
        }
    }
}

fn describe(entry: &PlanEntry) -> String {
    let PlanEntry { plan, resolution } = entry;
    let key = plan.key;
    match resolution {
        Resolution::Found(product) => {
            let by = match product.matched_by {
                MatchedBy::Metadata => "metadata",
                MatchedBy::Name => "name",
            };
            let price = product
                .price
                .as_deref()
                .unwrap_or("no active default price");
            format!("{key} -> {} \"{}\" (by {by}), price {price}", product.id, product.name)
        }
        Resolution::Missing if !plan.checkout => {
            format!("{key} -> no product (optional; maps existing subscriptions only)")
        }
        Resolution::Missing => format!(
            "{key} -> no active product with {PLAN_METADATA_KEY}={key} or named \"{}\"",
            plan.name
        ),
        Resolution::Ambiguous(products) => {
            format!("{key} -> ambiguous, refused: {}", products.join(", "))
        }
    }
}

fn is_active(product: &Value) -> bool {
    product["active"].as_bool() != Some(false)
        && product["deleted"].as_bool() != Some(true)
        && product["id"].as_str().is_some_and(|id| !id.is_empty())
}

fn product_id(product: &Value) -> &str {
    product["id"].as_str().unwrap_or_default()
}

/// The product's trimmed, non-empty `zpay_plan` metadata.
fn plan_tag(product: &Value) -> Option<&str> {
    product["metadata"][PLAN_METADATA_KEY]
        .as_str()
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
}

fn resolve_plan(plan: &StripePlan, products: &[&Value]) -> Resolution {
    let tagged: Vec<&Value> = products
        .iter()
        .copied()
        .filter(|product| plan_tag(product) == Some(plan.key))
        .collect();
    let (candidates, matched_by) = if tagged.is_empty() {
        let wanted = plan.name.to_lowercase();
        let named = products
            .iter()
            .copied()
            .filter(|product| plan_tag(product).is_none())
            .filter(|product| {
                product["name"]
                    .as_str()
                    .is_some_and(|name| name.trim().to_lowercase() == wanted)
            })
            .collect();
        (named, MatchedBy::Name)
    } else {
        (tagged, MatchedBy::Metadata)
    };
    match candidates.as_slice() {
        [] => Resolution::Missing,
        [product] => Resolution::Found(PlanProduct {
            id: product_id(product).to_owned(),
            name: product["name"].as_str().unwrap_or_default().to_owned(),
            matched_by,
            price: active_default_price(product),
        }),
        many => Resolution::Ambiguous(many.iter().map(|p| product_id(p).to_owned()).collect()),
    }
}

/// The product's default price id, when it is set and active. An unexpanded
/// id is taken as active: Stripe does not archive a product's default price.
fn active_default_price(product: &Value) -> Option<String> {
    match &product["default_price"] {
        Value::String(id) if !id.is_empty() => Some(id.clone()),
        Value::Object(price) if price.get("active") == Some(&Value::Bool(true)) => {
            price.get("id").and_then(Value::as_str).map(str::to_owned)
        }
        _ => None,
    }
}

/// The cached [`PlanMap`] of one Stripe account.
#[derive(Debug)]
pub struct PlanCatalog {
    plans: &'static [StripePlan],
    /// `live` or `test`, for logs.
    account: &'static str,
    /// A map that is never refreshed (tests).
    fixed: bool,
    cache: Mutex<Cache>,
}

#[derive(Debug, Default)]
struct Cache {
    map: Option<Arc<PlanMap>>,
    fetched_at: Option<Instant>,
    failure: Option<(Instant, CatalogError)>,
}

impl PlanCatalog {
    /// An empty catalog for `plans` in the `account` (`live` or `test`)
    /// Stripe account. Nothing is fetched until a request needs it.
    #[must_use]
    pub fn new(plans: &'static [StripePlan], account: &'static str) -> Self {
        Self {
            plans,
            account,
            fixed: false,
            cache: Mutex::new(Cache::default()),
        }
    }

    /// A catalog that always answers the map of `products` and never calls
    /// Stripe. For tests that do not stand in for Stripe's API.
    #[doc(hidden)]
    #[must_use]
    pub fn fixed_for_tests(plans: &'static [StripePlan], products: &[Value]) -> Self {
        let map = Arc::new(PlanMap::resolve(plans, products));
        Self {
            plans,
            account: "fixed",
            fixed: true,
            cache: Mutex::new(Cache {
                map: Some(map),
                ..Cache::default()
            }),
        }
    }

    /// The current map, refreshed from Stripe through `client` when it is
    /// older than [`REFRESH_AFTER`].
    ///
    /// # Errors
    /// [`CatalogError`] when there is no client, or Stripe fails and no
    /// earlier map exists. With an earlier map, a failed refresh keeps it.
    pub async fn current(&self, client: Option<&StripeClient>) -> Result<Arc<PlanMap>, CatalogError> {
        self.current_at(client, Instant::now()).await
    }

    /// [`Self::current`] with the clock given, for tests.
    pub(crate) async fn current_at(
        &self,
        client: Option<&StripeClient>,
        now: Instant,
    ) -> Result<Arc<PlanMap>, CatalogError> {
        // Held across the fetch so concurrent requests share one lookup.
        let mut cache = self.cache.lock().await;
        if self.fixed {
            return cache.map.clone().ok_or(CatalogError::NotConfigured);
        }
        let fresh = cache
            .fetched_at
            .is_some_and(|at| now.saturating_duration_since(at) < REFRESH_AFTER);
        if let (true, Some(map)) = (fresh, &cache.map) {
            return Ok(map.clone());
        }
        if let Some((failed_at, error)) = &cache.failure {
            if now.saturating_duration_since(*failed_at) < RETRY_AFTER_FAILURE {
                return cache.map.clone().ok_or_else(|| error.clone());
            }
        }
        let Some(client) = client else {
            return Err(CatalogError::NotConfigured);
        };
        match self.fetch(client).await {
            Ok(map) => {
                map.log(self.account);
                let map = Arc::new(map);
                *cache = Cache {
                    map: Some(map.clone()),
                    fetched_at: Some(now),
                    failure: None,
                };
                Ok(map)
            }
            Err(error) => {
                cache.failure = Some((now, error.clone()));
                if let Some(map) = &cache.map {
                    tracing::warn!(
                        stripe_account = self.account,
                        %error,
                        "Keeping the last Stripe plan mapping"
                    );
                    return Ok(map.clone());
                }
                tracing::error!(
                    stripe_account = self.account,
                    %error,
                    "No Stripe plan mapping: plan checkout and subscription webhooks wait for Stripe"
                );
                Err(error)
            }
        }
    }

    async fn fetch(&self, client: &StripeClient) -> Result<PlanMap, CatalogError> {
        let products = tokio::time::timeout(FETCH_TIMEOUT, client.list_active_products())
            .await
            .map_err(|_| CatalogError::Unreachable("Stripe did not answer in time".into()))?
            .map_err(|error| CatalogError::Unreachable(error.to_string()))?;
        Ok(PlanMap::resolve(self.plans, &products))
    }
}

#[cfg(test)]
mod tests;
