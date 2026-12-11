//! The billing catalog in memory, seeded like migration `0018_billing_catalog.sql`.

use std::collections::BTreeMap;

use chrono::Utc;
use uuid::Uuid;

use super::{MemoryStore, State};
use crate::catalog::{
    Catalog, CatalogStatus, InvalidCatalogValue, LinkKey, LinkSource, LinkedRecordCount, Name,
    NewProduct, NewProductLink, NewProductType, NewProject, Product, ProductLink, ProductPatch,
    ProductType, ProductTypeKey, Project, ProjectPatch, Slug,
};
use crate::error::{Result, StoreError};

/// Seeded product types: `(key, name)`.
const SEED_TYPES: &[(&str, &str)] = &[
    ("one_time", "One-time purchase"),
    ("subscription", "Subscription"),
    ("auto_buy", "Auto-buy"),
];
/// Seeded projects: `(slug, name)`.
const SEED_PROJECTS: &[(&str, &str)] = &[("zero", "ZERO"), ("wilder-world", "Wilder World")];
/// Seeded products: `(project, slug, name, type)`.
const SEED_PRODUCTS: &[(&str, &str, &str, &str)] = &[
    ("zero", "zero-pro", "ZERO Pro", "subscription"),
    ("zero", "zero-credits", "ZERO Credits", "one_time"),
    ("wilder-world", "wilder-packs", "Wilder Packs", "one_time"),
    (
        "wilder-world",
        "wilder-packs-autobuy",
        "Wilder Packs Auto-buy",
        "auto_buy",
    ),
];
/// Seeded links: `(source, key, product)`.
const SEED_LINKS: &[(LinkSource, &str, &str)] = &[
    (LinkSource::StripePriceEnv, "STRIPE_PRICE_PRO", "zero-pro"),
    (LinkSource::NativeSubscriptionPlan, "pro", "zero-pro"),
    (LinkSource::NativeSubscriptionPlan, "standard", "zero-pro"),
    (LinkSource::CompatSubscriptionType, "ZERO", "zero-pro"),
    (
        LinkSource::NativeCreditTransaction,
        "purchase",
        "zero-credits",
    ),
    (
        LinkSource::NativeCreditTransaction,
        "auto_refill",
        "zero-credits",
    ),
    (LinkSource::CompatCreditCheckout, "all", "zero-credits"),
    (LinkSource::CompatOrderProduct, "pack", "wilder-packs"),
    (LinkSource::WilderAutobuy, "all", "wilder-packs-autobuy"),
];

/// Catalog tables. Maps are keyed by the stored strings, so iteration is in
/// byte order, like the `COLLATE "C"` ordering of `PgStore`.
pub(super) struct CatalogState {
    product_types: BTreeMap<String, ProductType>,
    projects: BTreeMap<String, Project>,
    products: BTreeMap<String, Product>,
    links: BTreeMap<(&'static str, String), ProductLink>,
}

impl Default for CatalogState {
    /// The migration's seed rows. The seed constants are checked by tests,
    /// so the empty fallback is never taken.
    fn default() -> Self {
        Self::seeded().unwrap_or_else(|_| Self::empty())
    }
}

impl CatalogState {
    fn empty() -> Self {
        Self {
            product_types: BTreeMap::new(),
            projects: BTreeMap::new(),
            products: BTreeMap::new(),
            links: BTreeMap::new(),
        }
    }

    fn seeded() -> std::result::Result<Self, InvalidCatalogValue> {
        let now = Utc::now();
        let mut state = Self::empty();
        for (key, name) in SEED_TYPES {
            let key = ProductTypeKey::parse(key)?;
            let name = Name::parse(name)?;
            state.product_types.insert(
                key.to_string(),
                ProductType {
                    key,
                    name,
                    created_at: now,
                },
            );
        }
        for (slug, name) in SEED_PROJECTS {
            let project = new_project(Slug::parse(slug)?, Name::parse(name)?);
            state.projects.insert(project.slug.to_string(), project);
        }
        for (project, slug, name, product_type) in SEED_PRODUCTS {
            let product = Product {
                id: Uuid::new_v4(),
                project: Slug::parse(project)?,
                slug: Slug::parse(slug)?,
                name: Name::parse(name)?,
                product_type: ProductTypeKey::parse(product_type)?,
                status: CatalogStatus::Active,
                created_at: now,
                updated_at: now,
            };
            state.products.insert(product.slug.to_string(), product);
        }
        for (source, key, product) in SEED_LINKS {
            let link = ProductLink {
                source: *source,
                key: LinkKey::parse(key)?,
                product: Slug::parse(product)?,
                created_at: now,
            };
            state
                .links
                .insert((source.as_str(), link.key.to_string()), link);
        }
        Ok(state)
    }

    fn project_mut(&mut self, slug: &Slug) -> Result<&mut Project> {
        self.projects
            .get_mut(slug.as_str())
            .ok_or_else(|| not_found("project", slug.as_str()))
    }

    fn require_project(&self, slug: &Slug) -> Result<()> {
        if self.projects.contains_key(slug.as_str()) {
            Ok(())
        } else {
            Err(not_found("project", slug.as_str()))
        }
    }

    fn require_product_type(&self, key: &ProductTypeKey) -> Result<()> {
        if self.product_types.contains_key(key.as_str()) {
            Ok(())
        } else {
            Err(not_found("product type", key.as_str()))
        }
    }

    fn linked_product(&self, source: LinkSource, key: &str) -> Option<&Slug> {
        self.links
            .get(&(source.as_str(), key.to_owned()))
            .map(|link| &link.product)
    }
}

fn new_project(slug: Slug, name: Name) -> Project {
    let now = Utc::now();
    Project {
        id: Uuid::new_v4(),
        slug,
        name,
        status: CatalogStatus::Active,
        created_at: now,
        updated_at: now,
    }
}

fn not_found(entity: &'static str, id: impl Into<String>) -> StoreError {
    StoreError::NotFound {
        entity,
        id: id.into(),
    }
}

fn conflict(entity: &'static str, id: &str) -> StoreError {
    StoreError::Conflict {
        entity,
        id: id.to_owned(),
    }
}

/// The stored string of a serde unit enum, e.g. `Plan::Pro` is `pro`.
fn wire_name<T: serde::Serialize>(value: &T) -> Option<String> {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(name)) => Some(name),
        _ => None,
    }
}

/// Native records (the only ones this store holds) with their source and key.
fn native_records(state: &State) -> impl Iterator<Item = (LinkSource, String)> + '_ {
    let plans = state
        .accounts
        .values()
        .filter_map(|account| account.subscription.as_ref())
        .filter_map(|subscription| wire_name(&subscription.plan))
        .map(|plan| (LinkSource::NativeSubscriptionPlan, plan));
    let ledger = state
        .transactions
        .values()
        .filter_map(|tx| wire_name(&tx.transaction_type))
        .map(|kind| (LinkSource::NativeCreditTransaction, kind));
    plans.chain(ledger)
}

impl Catalog for MemoryStore {
    fn list_product_types(&self) -> Result<Vec<ProductType>> {
        Ok(self
            .lock()?
            .catalog
            .product_types
            .values()
            .cloned()
            .collect())
    }

    fn create_product_type(&self, new: &NewProductType) -> Result<ProductType> {
        let mut state = self.lock()?;
        let types = &mut state.catalog.product_types;
        if types.contains_key(new.key.as_str()) {
            return Err(conflict("product type", new.key.as_str()));
        }
        let product_type = ProductType {
            key: new.key.clone(),
            name: new.name.clone(),
            created_at: Utc::now(),
        };
        types.insert(new.key.to_string(), product_type.clone());
        Ok(product_type)
    }

    fn list_projects(&self) -> Result<Vec<Project>> {
        Ok(self.lock()?.catalog.projects.values().cloned().collect())
    }

    fn get_project(&self, slug: &Slug) -> Result<Option<Project>> {
        Ok(self.lock()?.catalog.projects.get(slug.as_str()).cloned())
    }

    fn create_project(&self, new: &NewProject) -> Result<Project> {
        let mut state = self.lock()?;
        let projects = &mut state.catalog.projects;
        if projects.contains_key(new.slug.as_str()) {
            return Err(conflict("project", new.slug.as_str()));
        }
        let project = new_project(new.slug.clone(), new.name.clone());
        projects.insert(new.slug.to_string(), project.clone());
        Ok(project)
    }

    fn update_project(&self, slug: &Slug, patch: &ProjectPatch) -> Result<Project> {
        let mut state = self.lock()?;
        let project = state.catalog.project_mut(slug)?;
        if let Some(name) = &patch.name {
            project.name = name.clone();
        }
        if let Some(status) = patch.status {
            project.status = status;
        }
        project.updated_at = Utc::now();
        Ok(project.clone())
    }

    fn list_products(&self, project: Option<&Slug>) -> Result<Vec<Product>> {
        Ok(self
            .lock()?
            .catalog
            .products
            .values()
            .filter(|product| project.is_none() || project == Some(&product.project))
            .cloned()
            .collect())
    }

    fn get_product(&self, slug: &Slug) -> Result<Option<Product>> {
        Ok(self.lock()?.catalog.products.get(slug.as_str()).cloned())
    }

    fn create_product(&self, new: &NewProduct) -> Result<Product> {
        let mut state = self.lock()?;
        let catalog = &mut state.catalog;
        catalog.require_project(&new.project)?;
        catalog.require_product_type(&new.product_type)?;
        if catalog.products.contains_key(new.slug.as_str()) {
            return Err(conflict("product", new.slug.as_str()));
        }
        let now = Utc::now();
        let product = Product {
            id: Uuid::new_v4(),
            project: new.project.clone(),
            slug: new.slug.clone(),
            name: new.name.clone(),
            product_type: new.product_type.clone(),
            status: CatalogStatus::Active,
            created_at: now,
            updated_at: now,
        };
        catalog
            .products
            .insert(new.slug.to_string(), product.clone());
        Ok(product)
    }

    fn update_product(&self, slug: &Slug, patch: &ProductPatch) -> Result<Product> {
        let mut state = self.lock()?;
        let catalog = &mut state.catalog;
        if let Some(project) = &patch.project {
            catalog.require_project(project)?;
        }
        if let Some(product_type) = &patch.product_type {
            catalog.require_product_type(product_type)?;
        }
        let product = catalog
            .products
            .get_mut(slug.as_str())
            .ok_or_else(|| not_found("product", slug.as_str()))?;
        if let Some(project) = &patch.project {
            product.project = project.clone();
        }
        if let Some(name) = &patch.name {
            product.name = name.clone();
        }
        if let Some(product_type) = &patch.product_type {
            product.product_type = product_type.clone();
        }
        if let Some(status) = patch.status {
            product.status = status;
        }
        product.updated_at = Utc::now();
        Ok(product.clone())
    }

    fn list_product_links(&self, product: Option<&Slug>) -> Result<Vec<ProductLink>> {
        Ok(self
            .lock()?
            .catalog
            .links
            .values()
            .filter(|link| product.is_none() || product == Some(&link.product))
            .cloned()
            .collect())
    }

    fn put_product_link(&self, link: &NewProductLink) -> Result<ProductLink> {
        let mut state = self.lock()?;
        let catalog = &mut state.catalog;
        if !catalog.products.contains_key(link.product.as_str()) {
            return Err(not_found("product", link.product.as_str()));
        }
        let stored = catalog
            .links
            .entry((link.source.as_str(), link.key.to_string()))
            .and_modify(|existing| existing.product = link.product.clone())
            .or_insert_with(|| ProductLink {
                source: link.source,
                key: link.key.clone(),
                product: link.product.clone(),
                created_at: Utc::now(),
            });
        Ok(stored.clone())
    }

    fn delete_product_link(&self, source: LinkSource, key: &LinkKey) -> Result<()> {
        self.lock()?
            .catalog
            .links
            .remove(&(source.as_str(), key.to_string()))
            .map(|_| ())
            .ok_or_else(|| not_found("product link", format!("{}/{key}", source.as_str())))
    }

    fn product_for_record(&self, source: LinkSource, key: &str) -> Result<Option<Product>> {
        let state = self.lock()?;
        let catalog = &state.catalog;
        Ok(catalog
            .linked_product(source, key)
            .and_then(|slug| catalog.products.get(slug.as_str()))
            .cloned())
    }

    fn linked_record_counts(&self) -> Result<Vec<LinkedRecordCount>> {
        let state = self.lock()?;
        // Slugs and source names compare by bytes, like `COLLATE "C"`.
        let mut counts: BTreeMap<(Slug, &'static str), (LinkSource, i64)> = BTreeMap::new();
        for (source, key) in native_records(&state) {
            if let Some(product) = state.catalog.linked_product(source, &key) {
                counts
                    .entry((product.clone(), source.as_str()))
                    .or_insert((source, 0))
                    .1 += 1;
            }
        }
        Ok(counts
            .into_iter()
            .map(|((product, _), (source, records))| LinkedRecordCount {
                product,
                source,
                records,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests;
