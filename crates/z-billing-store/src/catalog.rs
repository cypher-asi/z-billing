//! Billing catalog: projects, the products that belong to them, product types,
//! and the links that tie existing billing records to products.
//!
//! See `docs/billing-catalog.md` for the model and its design decisions.
//! Values that have rules ([`Slug`], [`ProductTypeKey`], [`LinkKey`],
//! [`Name`]) are newtypes, parsed once at the boundary.

mod values;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::Result;

pub use values::{InvalidCatalogValue, LinkKey, Name, ProductTypeKey, Slug};

/// Whether a project or product is offered. Archived items stay readable and
/// keep their links; nothing is ever deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogStatus {
    /// Offered.
    Active,
    /// No longer offered.
    Archived,
}

impl CatalogStatus {
    /// The stored and wire form.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Archived => "archived",
        }
    }

    /// Parse the stored form.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "active" => Some(Self::Active),
            "archived" => Some(Self::Archived),
            _ => None,
        }
    }
}

/// Where a linked billing record lives, and so what its link key means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkSource {
    /// A Stripe price configured by environment variable; key is the variable
    /// name, e.g. `STRIPE_PRICE_PRO`.
    StripePriceEnv,
    /// A Stripe price; key is the price id, e.g. `price_123`.
    StripePrice,
    /// Native subscriptions; key is `accounts.subscription->>'plan'`.
    NativeSubscriptionPlan,
    /// Native ledger entries; key is `credit_transactions.transaction_type`.
    NativeCreditTransaction,
    /// zOS-compatible subscriptions; key is `compat_subscriptions.type`.
    CompatSubscriptionType,
    /// zOS-compatible credit checkouts; key is always `all`.
    CompatCreditCheckout,
    /// zOS-compatible orders; key is `compat_orders.product`.
    CompatOrderProduct,
    /// Wilder Packs auto-buys; key is always `all`.
    WilderAutobuy,
}

impl LinkSource {
    /// Every source, in stored-name order.
    pub const ALL: [Self; 8] = [
        Self::CompatCreditCheckout,
        Self::CompatOrderProduct,
        Self::CompatSubscriptionType,
        Self::NativeCreditTransaction,
        Self::NativeSubscriptionPlan,
        Self::StripePrice,
        Self::StripePriceEnv,
        Self::WilderAutobuy,
    ];

    /// The stored and wire form.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StripePriceEnv => "stripe_price_env",
            Self::StripePrice => "stripe_price",
            Self::NativeSubscriptionPlan => "native_subscription_plan",
            Self::NativeCreditTransaction => "native_credit_transaction",
            Self::CompatSubscriptionType => "compat_subscription_type",
            Self::CompatCreditCheckout => "compat_credit_checkout",
            Self::CompatOrderProduct => "compat_order_product",
            Self::WilderAutobuy => "wilder_autobuy",
        }
    }

    /// Parse the stored form.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|source| source.as_str() == raw)
    }
}

/// A kind of product: one-time purchase, subscription, auto-buy, or any key
/// added later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductType {
    /// Stable key, e.g. `subscription`.
    pub key: ProductTypeKey,
    /// Display name.
    pub name: Name,
    /// When the type was added.
    pub created_at: DateTime<Utc>,
}

/// A project that owns products, e.g. ZERO or Wilder World.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Project {
    /// Stable id.
    pub id: Uuid,
    /// Unique address, e.g. `zero`. Never changes.
    pub slug: Slug,
    /// Display name.
    pub name: Name,
    /// Whether the project is offered.
    pub status: CatalogStatus,
    /// When the project was created.
    pub created_at: DateTime<Utc>,
    /// When the project last changed.
    pub updated_at: DateTime<Utc>,
}

/// A product of a project, e.g. ZERO Pro.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Product {
    /// Stable id.
    pub id: Uuid,
    /// The owning project's slug.
    pub project: Slug,
    /// Unique address across all projects, e.g. `zero-pro`. Never changes.
    pub slug: Slug,
    /// Display name.
    pub name: Name,
    /// The product type's key.
    pub product_type: ProductTypeKey,
    /// Whether the product is offered.
    pub status: CatalogStatus,
    /// When the product was created.
    pub created_at: DateTime<Utc>,
    /// When the product last changed.
    pub updated_at: DateTime<Utc>,
}

/// Ties every record of `source` whose discriminator equals `key` to a product.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductLink {
    /// Where the records live.
    pub source: LinkSource,
    /// The discriminator value that selects them.
    pub key: LinkKey,
    /// The product's slug.
    pub product: Slug,
    /// When the link was first made.
    pub created_at: DateTime<Utc>,
}

/// How many existing records of one source resolve to one product.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinkedRecordCount {
    /// The product's slug.
    pub product: Slug,
    /// Where the records live.
    pub source: LinkSource,
    /// Number of records.
    pub records: i64,
}

/// A product type to add.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewProductType {
    /// Stable key.
    pub key: ProductTypeKey,
    /// Display name.
    pub name: Name,
}

/// A project to add. It starts active.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewProject {
    /// Unique address.
    pub slug: Slug,
    /// Display name.
    pub name: Name,
}

/// Changes to a project. Absent fields stay as they are; the slug never changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectPatch {
    /// New display name.
    pub name: Option<Name>,
    /// New status.
    pub status: Option<CatalogStatus>,
}

/// A product to add to an existing project. It starts active.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewProduct {
    /// The owning project's slug.
    pub project: Slug,
    /// Unique address across all projects.
    pub slug: Slug,
    /// Display name.
    pub name: Name,
    /// An existing product type's key.
    pub product_type: ProductTypeKey,
}

/// Changes to a product. Absent fields stay as they are; the slug never changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductPatch {
    /// Move the product to this existing project.
    pub project: Option<Slug>,
    /// New display name.
    pub name: Option<Name>,
    /// An existing product type's key.
    pub product_type: Option<ProductTypeKey>,
    /// New status.
    pub status: Option<CatalogStatus>,
}

/// A link to set. Setting an existing `(source, key)` points it at the new product.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewProductLink {
    /// Where the records live.
    pub source: LinkSource,
    /// The discriminator value that selects them.
    pub key: LinkKey,
    /// The product's slug.
    pub product: Slug,
}

/// Storage operations on the billing catalog.
///
/// Lists are ordered by their keys (byte order), so every backend answers
/// in the same order. Writes that name a missing project, product or type
/// fail with [`crate::StoreError::NotFound`]; a duplicate slug or key fails
/// with [`crate::StoreError::Conflict`].
pub trait Catalog: Send + Sync {
    /// All product types, by key.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn list_product_types(&self) -> Result<Vec<ProductType>>;

    /// Add a product type.
    ///
    /// # Errors
    /// `Conflict` if the key exists.
    fn create_product_type(&self, new: &NewProductType) -> Result<ProductType>;

    /// All projects, by slug.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn list_projects(&self) -> Result<Vec<Project>>;

    /// One project.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn get_project(&self, slug: &Slug) -> Result<Option<Project>>;

    /// Add a project.
    ///
    /// # Errors
    /// `Conflict` if the slug exists.
    fn create_project(&self, new: &NewProject) -> Result<Project>;

    /// Change a project.
    ///
    /// # Errors
    /// `NotFound` if the project does not exist.
    fn update_project(&self, slug: &Slug, patch: &ProjectPatch) -> Result<Project>;

    /// Products by slug, all of them or one project's.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn list_products(&self, project: Option<&Slug>) -> Result<Vec<Product>>;

    /// One product.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn get_product(&self, slug: &Slug) -> Result<Option<Product>>;

    /// Add a product.
    ///
    /// # Errors
    /// `NotFound` for a missing project or type; `Conflict` if the slug exists.
    fn create_product(&self, new: &NewProduct) -> Result<Product>;

    /// Change a product.
    ///
    /// # Errors
    /// `NotFound` for a missing product, project or type.
    fn update_product(&self, slug: &Slug, patch: &ProductPatch) -> Result<Product>;

    /// Links by source and key, all of them or one product's.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn list_product_links(&self, product: Option<&Slug>) -> Result<Vec<ProductLink>>;

    /// Set a link, replacing the product of an existing `(source, key)`.
    ///
    /// # Errors
    /// `NotFound` if the product does not exist.
    fn put_product_link(&self, link: &NewProductLink) -> Result<ProductLink>;

    /// Remove a link.
    ///
    /// # Errors
    /// `NotFound` if there is no such link.
    fn delete_product_link(&self, source: LinkSource, key: &LinkKey) -> Result<()>;

    /// The product a record of `source` with discriminator `key` belongs to.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn product_for_record(&self, source: LinkSource, key: &str) -> Result<Option<Product>>;

    /// For each product and source, how many existing billing records the
    /// links tie to it, by product then source. Records nothing links are left
    /// out, and so are Stripe price sources, which name settings, not records.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn linked_record_counts(&self) -> Result<Vec<LinkedRecordCount>>;
}
