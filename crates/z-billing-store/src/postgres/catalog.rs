//! The billing catalog in PostgreSQL (migration `0018_billing_catalog.sql`).

use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{database_error, wait, PgStore};
use crate::catalog::{
    Catalog, CatalogStatus, InvalidCatalogValue, LinkKey, LinkSource, LinkedRecordCount, Name,
    NewProduct, NewProductLink, NewProductType, NewProject, Product, ProductLink, ProductPatch,
    ProductType, ProductTypeKey, Project, ProjectPatch, Slug,
};
use crate::error::{Result, StoreError};

const PROJECT_COLUMNS: &str = "id, slug, name, status, created_at, updated_at";

const PRODUCT_SELECT: &str = "SELECT pr.id, pj.slug AS project, pr.slug, pr.name, \
    pr.product_type, pr.status, pr.created_at, pr.updated_at \
    FROM billing_products pr JOIN billing_projects pj ON pj.id = pr.project_id";

/// Existing billing records with their link source and key. Ledger entries
/// are filtered to linked types first, so usage rows are never grouped.
const LINKED_RECORD_COUNTS: &str = r#"
    WITH links AS (
        SELECT l.source, l.key, p.slug
        FROM billing_product_links l JOIN billing_products p ON p.id = l.product_id
    ), records (source, key) AS (
        SELECT 'native_subscription_plan', subscription->>'plan'
            FROM accounts WHERE subscription IS NOT NULL
        UNION ALL
        SELECT 'native_credit_transaction', transaction_type FROM credit_transactions
            WHERE transaction_type IN
                (SELECT key FROM links WHERE source = 'native_credit_transaction')
        UNION ALL
        SELECT 'compat_subscription_type', type FROM compat_subscriptions
        UNION ALL
        SELECT 'compat_credit_checkout', 'all' FROM compat_credit_checkouts
        UNION ALL
        SELECT 'compat_order_product', product FROM compat_orders
        UNION ALL
        SELECT 'wilder_autobuy', 'all' FROM wilder_packs_autobuys
    )
    SELECT links.slug AS product, links.source, count(*) AS records
    FROM records JOIN links ON links.source = records.source AND links.key = records.key
    GROUP BY links.slug, links.source
    ORDER BY links.slug COLLATE "C", links.source COLLATE "C"
"#;

/// A stored value that no longer parses means the table was edited around
/// its CHECK constraints.
fn stored<T>(value: std::result::Result<T, InvalidCatalogValue>) -> Result<T> {
    value.map_err(|error| StoreError::Serialization(format!("stored catalog row: {error}")))
}

fn stored_status(raw: &str) -> Result<CatalogStatus> {
    CatalogStatus::parse(raw)
        .ok_or_else(|| StoreError::Serialization(format!("stored catalog status {raw:?}")))
}

fn stored_source(raw: &str) -> Result<LinkSource> {
    LinkSource::parse(raw)
        .ok_or_else(|| StoreError::Serialization(format!("stored link source {raw:?}")))
}

/// A unique violation is a taken slug or key; anything else is a database error.
fn write_error(error: sqlx::Error, entity: &'static str, id: &str) -> StoreError {
    match &error {
        sqlx::Error::Database(db) if db.is_unique_violation() => StoreError::Conflict {
            entity,
            id: id.to_owned(),
        },
        _ => database_error(error),
    }
}

fn not_found(entity: &'static str, id: impl Into<String>) -> StoreError {
    StoreError::NotFound {
        entity,
        id: id.into(),
    }
}

#[derive(sqlx::FromRow)]
struct ProductTypeRow {
    key: String,
    name: String,
    created_at: DateTime<Utc>,
}

impl ProductTypeRow {
    fn into_product_type(self) -> Result<ProductType> {
        Ok(ProductType {
            key: stored(ProductTypeKey::parse(&self.key))?,
            name: stored(Name::parse(&self.name))?,
            created_at: self.created_at,
        })
    }
}

#[derive(sqlx::FromRow)]
struct ProjectRow {
    id: Uuid,
    slug: String,
    name: String,
    status: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl ProjectRow {
    fn into_project(self) -> Result<Project> {
        Ok(Project {
            id: self.id,
            slug: stored(Slug::parse(&self.slug))?,
            name: stored(Name::parse(&self.name))?,
            status: stored_status(&self.status)?,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

#[derive(sqlx::FromRow)]
struct ProductRow {
    id: Uuid,
    project: String,
    slug: String,
    name: String,
    product_type: String,
    status: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl ProductRow {
    fn into_product(self) -> Result<Product> {
        Ok(Product {
            id: self.id,
            project: stored(Slug::parse(&self.project))?,
            slug: stored(Slug::parse(&self.slug))?,
            name: stored(Name::parse(&self.name))?,
            product_type: stored(ProductTypeKey::parse(&self.product_type))?,
            status: stored_status(&self.status)?,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

#[derive(sqlx::FromRow)]
struct LinkRow {
    source: String,
    key: String,
    product: String,
    created_at: DateTime<Utc>,
}

impl LinkRow {
    fn into_link(self) -> Result<ProductLink> {
        Ok(ProductLink {
            source: stored_source(&self.source)?,
            key: stored(LinkKey::parse(&self.key))?,
            product: stored(Slug::parse(&self.product))?,
            created_at: self.created_at,
        })
    }
}

#[derive(sqlx::FromRow)]
struct CountRow {
    product: String,
    source: String,
    records: i64,
}

impl CountRow {
    fn into_count(self) -> Result<LinkedRecordCount> {
        Ok(LinkedRecordCount {
            product: stored(Slug::parse(&self.product))?,
            source: stored_source(&self.source)?,
            records: self.records,
        })
    }
}

async fn fetch_project(conn: &mut PgConnection, slug: &Slug) -> Result<Option<Project>> {
    sqlx::query_as::<_, ProjectRow>(&format!(
        "SELECT {PROJECT_COLUMNS} FROM billing_projects WHERE slug = $1"
    ))
    .bind(slug.as_str())
    .fetch_optional(conn)
    .await
    .map_err(database_error)?
    .map(ProjectRow::into_project)
    .transpose()
}

async fn fetch_product(conn: &mut PgConnection, slug: &Slug) -> Result<Option<Product>> {
    sqlx::query_as::<_, ProductRow>(&format!("{PRODUCT_SELECT} WHERE pr.slug = $1"))
        .bind(slug.as_str())
        .fetch_optional(conn)
        .await
        .map_err(database_error)?
        .map(ProductRow::into_product)
        .transpose()
}

async fn project_id(conn: &mut PgConnection, slug: &Slug) -> Result<Uuid> {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM billing_projects WHERE slug = $1")
        .bind(slug.as_str())
        .fetch_optional(conn)
        .await
        .map_err(database_error)?
        .ok_or_else(|| not_found("project", slug.as_str()))
}

async fn require_product_type(conn: &mut PgConnection, key: &ProductTypeKey) -> Result<()> {
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM billing_product_types WHERE key = $1)",
    )
    .bind(key.as_str())
    .fetch_one(conn)
    .await
    .map_err(database_error)?;
    if exists {
        Ok(())
    } else {
        Err(not_found("product type", key.as_str()))
    }
}

impl Catalog for PgStore {
    fn list_product_types(&self) -> Result<Vec<ProductType>> {
        wait(async {
            sqlx::query_as::<_, ProductTypeRow>(
                r#"SELECT key, name, created_at FROM billing_product_types ORDER BY key COLLATE "C""#,
            )
            .fetch_all(self.pool())
            .await
            .map_err(database_error)?
            .into_iter()
            .map(ProductTypeRow::into_product_type)
            .collect()
        })
    }

    fn create_product_type(&self, new: &NewProductType) -> Result<ProductType> {
        wait(async {
            sqlx::query_as::<_, ProductTypeRow>(
                "INSERT INTO billing_product_types (key, name) VALUES ($1, $2) \
                 RETURNING key, name, created_at",
            )
            .bind(new.key.as_str())
            .bind(new.name.as_str())
            .fetch_one(self.pool())
            .await
            .map_err(|e| write_error(e, "product type", new.key.as_str()))?
            .into_product_type()
        })
    }

    fn list_projects(&self) -> Result<Vec<Project>> {
        wait(async {
            sqlx::query_as::<_, ProjectRow>(&format!(
                r#"SELECT {PROJECT_COLUMNS} FROM billing_projects ORDER BY slug COLLATE "C""#
            ))
            .fetch_all(self.pool())
            .await
            .map_err(database_error)?
            .into_iter()
            .map(ProjectRow::into_project)
            .collect()
        })
    }

    fn get_project(&self, slug: &Slug) -> Result<Option<Project>> {
        wait(async {
            let mut db = self.pool().acquire().await.map_err(database_error)?;
            fetch_project(&mut db, slug).await
        })
    }

    fn create_project(&self, new: &NewProject) -> Result<Project> {
        wait(async {
            sqlx::query_as::<_, ProjectRow>(&format!(
                "INSERT INTO billing_projects (slug, name) VALUES ($1, $2) RETURNING {PROJECT_COLUMNS}"
            ))
            .bind(new.slug.as_str())
            .bind(new.name.as_str())
            .fetch_one(self.pool())
            .await
            .map_err(|e| write_error(e, "project", new.slug.as_str()))?
            .into_project()
        })
    }

    fn update_project(&self, slug: &Slug, patch: &ProjectPatch) -> Result<Project> {
        wait(async {
            sqlx::query_as::<_, ProjectRow>(&format!(
                "UPDATE billing_projects SET name = coalesce($2, name), \
                 status = coalesce($3, status), updated_at = now() \
                 WHERE slug = $1 RETURNING {PROJECT_COLUMNS}"
            ))
            .bind(slug.as_str())
            .bind(patch.name.as_ref().map(Name::as_str))
            .bind(patch.status.map(CatalogStatus::as_str))
            .fetch_optional(self.pool())
            .await
            .map_err(database_error)?
            .ok_or_else(|| not_found("project", slug.as_str()))?
            .into_project()
        })
    }

    fn list_products(&self, project: Option<&Slug>) -> Result<Vec<Product>> {
        wait(async {
            sqlx::query_as::<_, ProductRow>(&format!(
                r#"{PRODUCT_SELECT} WHERE ($1::text IS NULL OR pj.slug = $1) ORDER BY pr.slug COLLATE "C""#
            ))
            .bind(project.map(Slug::as_str))
            .fetch_all(self.pool())
            .await
            .map_err(database_error)?
            .into_iter()
            .map(ProductRow::into_product)
            .collect()
        })
    }

    fn get_product(&self, slug: &Slug) -> Result<Option<Product>> {
        wait(async {
            let mut db = self.pool().acquire().await.map_err(database_error)?;
            fetch_product(&mut db, slug).await
        })
    }

    fn create_product(&self, new: &NewProduct) -> Result<Product> {
        wait(async {
            let mut tx = self.pool().begin().await.map_err(database_error)?;
            let project = project_id(&mut tx, &new.project).await?;
            require_product_type(&mut tx, &new.product_type).await?;
            sqlx::query(
                "INSERT INTO billing_products (project_id, slug, name, product_type) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(project)
            .bind(new.slug.as_str())
            .bind(new.name.as_str())
            .bind(new.product_type.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| write_error(e, "product", new.slug.as_str()))?;
            let product = fetch_product(&mut tx, &new.slug)
                .await?
                .ok_or_else(|| not_found("product", new.slug.as_str()))?;
            tx.commit().await.map_err(database_error)?;
            Ok(product)
        })
    }

    fn update_product(&self, slug: &Slug, patch: &ProductPatch) -> Result<Product> {
        wait(async {
            let mut tx = self.pool().begin().await.map_err(database_error)?;
            let project = match &patch.project {
                Some(project) => Some(project_id(&mut tx, project).await?),
                None => None,
            };
            if let Some(product_type) = &patch.product_type {
                require_product_type(&mut tx, product_type).await?;
            }
            let updated = sqlx::query(
                "UPDATE billing_products SET project_id = coalesce($2, project_id), \
                 name = coalesce($3, name), product_type = coalesce($4, product_type), \
                 status = coalesce($5, status), updated_at = now() WHERE slug = $1",
            )
            .bind(slug.as_str())
            .bind(project)
            .bind(patch.name.as_ref().map(Name::as_str))
            .bind(patch.product_type.as_ref().map(ProductTypeKey::as_str))
            .bind(patch.status.map(CatalogStatus::as_str))
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
            if updated.rows_affected() == 0 {
                return Err(not_found("product", slug.as_str()));
            }
            let product = fetch_product(&mut tx, slug)
                .await?
                .ok_or_else(|| not_found("product", slug.as_str()))?;
            tx.commit().await.map_err(database_error)?;
            Ok(product)
        })
    }

    fn list_product_links(&self, product: Option<&Slug>) -> Result<Vec<ProductLink>> {
        wait(async {
            sqlx::query_as::<_, LinkRow>(
                r#"SELECT l.source, l.key, p.slug AS product, l.created_at
                   FROM billing_product_links l JOIN billing_products p ON p.id = l.product_id
                   WHERE ($1::text IS NULL OR p.slug = $1)
                   ORDER BY l.source COLLATE "C", l.key COLLATE "C""#,
            )
            .bind(product.map(Slug::as_str))
            .fetch_all(self.pool())
            .await
            .map_err(database_error)?
            .into_iter()
            .map(LinkRow::into_link)
            .collect()
        })
    }

    fn put_product_link(&self, link: &NewProductLink) -> Result<ProductLink> {
        wait(async {
            let created_at = sqlx::query_scalar::<_, DateTime<Utc>>(
                "INSERT INTO billing_product_links (source, key, product_id) \
                 SELECT $1, $2, id FROM billing_products WHERE slug = $3 \
                 ON CONFLICT (source, key) DO UPDATE SET product_id = EXCLUDED.product_id \
                 RETURNING created_at",
            )
            .bind(link.source.as_str())
            .bind(link.key.as_str())
            .bind(link.product.as_str())
            .fetch_optional(self.pool())
            .await
            .map_err(database_error)?
            .ok_or_else(|| not_found("product", link.product.as_str()))?;
            Ok(ProductLink {
                source: link.source,
                key: link.key.clone(),
                product: link.product.clone(),
                created_at,
            })
        })
    }

    fn delete_product_link(&self, source: LinkSource, key: &LinkKey) -> Result<()> {
        wait(async {
            let deleted =
                sqlx::query("DELETE FROM billing_product_links WHERE source = $1 AND key = $2")
                    .bind(source.as_str())
                    .bind(key.as_str())
                    .execute(self.pool())
                    .await
                    .map_err(database_error)?;
            if deleted.rows_affected() == 0 {
                return Err(not_found(
                    "product link",
                    format!("{}/{key}", source.as_str()),
                ));
            }
            Ok(())
        })
    }

    fn product_for_record(&self, source: LinkSource, key: &str) -> Result<Option<Product>> {
        wait(async {
            sqlx::query_as::<_, ProductRow>(&format!(
                "{PRODUCT_SELECT} JOIN billing_product_links l ON l.product_id = pr.id \
                 WHERE l.source = $1 AND l.key = $2"
            ))
            .bind(source.as_str())
            .bind(key)
            .fetch_optional(self.pool())
            .await
            .map_err(database_error)?
            .map(ProductRow::into_product)
            .transpose()
        })
    }

    fn linked_record_counts(&self) -> Result<Vec<LinkedRecordCount>> {
        wait(async {
            sqlx::query_as::<_, CountRow>(LINKED_RECORD_COUNTS)
                .fetch_all(self.pool())
                .await
                .map_err(database_error)?
                .into_iter()
                .map(CountRow::into_count)
                .collect()
        })
    }
}
