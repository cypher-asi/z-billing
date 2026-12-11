//! Billing catalog API: projects, products and product types
//! (docs/billing-catalog.md).
//!
//! Reads under `/v1/catalog` are public: the catalog holds no account data.
//! Writes, and the links that tie billing records to products, live under
//! `/operator/api/catalog` and take the [`Operator`] check first, so callers
//! get the same 401/403/503 answers as the operator console before anything
//! else is read. Operator answers are `Cache-Control: no-store`.

use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use z_billing_store::catalog::{
    Catalog, LinkKey, LinkSource, NewProduct, NewProductLink, NewProductType, NewProject, Product,
    ProductPatch, Project, ProjectPatch, Slug,
};

use crate::error::ApiError;
use crate::operator_access::{no_store, Operator};
use crate::state::AppState;

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/catalog/product-types", get(list_product_types))
        .route("/v1/catalog/projects", get(list_projects))
        .route("/v1/catalog/projects/:slug", get(get_project))
        .route("/v1/catalog/products", get(list_products))
        .route("/v1/catalog/products/:slug", get(get_product))
        .route(
            "/operator/api/catalog/product-types",
            post(create_product_type),
        )
        .route("/operator/api/catalog/projects", post(create_project))
        .route(
            "/operator/api/catalog/projects/:slug",
            patch(update_project),
        )
        .route("/operator/api/catalog/products", post(create_product))
        .route(
            "/operator/api/catalog/products/:slug",
            patch(update_product),
        )
        .route("/operator/api/catalog/links", get(list_links).put(put_link))
        .route(
            "/operator/api/catalog/links/:source/:key",
            delete(delete_link),
        )
        .route("/operator/api/catalog/records", get(record_counts))
}

/// Why a catalog request was refused.
enum Refusal {
    Api(ApiError),
    /// A missing, mistyped or invalid JSON body; keeps axum's status (400,
    /// 415 or 422) with the API's error envelope.
    Body(JsonRejection),
}

impl From<ApiError> for Refusal {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

impl From<z_billing_store::StoreError> for Refusal {
    fn from(error: z_billing_store::StoreError) -> Self {
        Self::Api(error.into())
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        match self {
            Self::Api(error) => error.into_response(),
            Self::Body(rejection) => (
                rejection.status(),
                Json(json!({"error": {"code": "bad_request", "message": rejection.body_text()}})),
            )
                .into_response(),
        }
    }
}

type Answer = Result<Response, Refusal>;

fn catalog(state: &AppState) -> Result<&dyn Catalog, Refusal> {
    state
        .store
        .catalog()
        .ok_or_else(|| ApiError::Unavailable("the billing catalog is not available".into()).into())
}

fn body<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, Refusal> {
    body.map(|Json(value)| value).map_err(Refusal::Body)
}

/// A path slug. One that breaks the slug rule cannot exist, so it is 404.
fn path_slug(entity: &str, raw: &str) -> Result<Slug, Refusal> {
    Slug::parse(raw).map_err(|_| ApiError::NotFound(format!("{entity} not found: {raw}")).into())
}

fn missing(entity: &str, slug: &Slug) -> Refusal {
    ApiError::NotFound(format!("{entity} not found: {slug}")).into()
}

/// An operator answer: private and uncacheable.
fn operator_answer(status: StatusCode, value: &impl Serialize) -> Response {
    no_store((status, Json(value)).into_response())
}

// ---------------------------------------------------------------------------
// Public reads
// ---------------------------------------------------------------------------

async fn list_product_types(State(state): State<Arc<AppState>>) -> Answer {
    let product_types = catalog(&state)?.list_product_types()?;
    Ok(Json(json!({ "product_types": product_types })).into_response())
}

async fn list_projects(State(state): State<Arc<AppState>>) -> Answer {
    let projects = catalog(&state)?.list_projects()?;
    Ok(Json(json!({ "projects": projects })).into_response())
}

/// A project with its products.
#[derive(Serialize)]
struct ProjectDetail {
    #[serde(flatten)]
    project: Project,
    products: Vec<Product>,
}

async fn get_project(State(state): State<Arc<AppState>>, Path(slug): Path<String>) -> Answer {
    let catalog = catalog(&state)?;
    let slug = path_slug("project", &slug)?;
    let project = catalog
        .get_project(&slug)?
        .ok_or_else(|| missing("project", &slug))?;
    let products = catalog.list_products(Some(&slug))?;
    Ok(Json(ProjectDetail { project, products }).into_response())
}

#[derive(Deserialize)]
struct ProductFilter {
    project: Option<String>,
}

async fn list_products(
    State(state): State<Arc<AppState>>,
    Query(filter): Query<ProductFilter>,
) -> Answer {
    let catalog = catalog(&state)?;
    let project = match filter.project.as_deref() {
        Some(raw) => {
            let slug = path_slug("project", raw)?;
            catalog
                .get_project(&slug)?
                .ok_or_else(|| missing("project", &slug))?;
            Some(slug)
        }
        None => None,
    };
    let products = catalog.list_products(project.as_ref())?;
    Ok(Json(json!({ "products": products })).into_response())
}

async fn get_product(State(state): State<Arc<AppState>>, Path(slug): Path<String>) -> Answer {
    let catalog = catalog(&state)?;
    let slug = path_slug("product", &slug)?;
    let product = catalog
        .get_product(&slug)?
        .ok_or_else(|| missing("product", &slug))?;
    Ok(Json(product).into_response())
}

// ---------------------------------------------------------------------------
// Operator writes and link reads
// ---------------------------------------------------------------------------

/// An operator refusal: private and uncacheable, like operator answers.
struct Private(Refusal);

impl From<Refusal> for Private {
    fn from(refusal: Refusal) -> Self {
        Self(refusal)
    }
}

impl From<ApiError> for Private {
    fn from(error: ApiError) -> Self {
        Self(error.into())
    }
}

impl From<z_billing_store::StoreError> for Private {
    fn from(error: z_billing_store::StoreError) -> Self {
        Self(error.into())
    }
}

impl IntoResponse for Private {
    fn into_response(self) -> Response {
        no_store(self.0.into_response())
    }
}

type OperatorAnswer = Result<Response, Private>;

async fn create_product_type(
    operator_id: Operator,
    State(state): State<Arc<AppState>>,
    new: Result<Json<NewProductType>, JsonRejection>,
) -> OperatorAnswer {
    let new = body(new)?;
    let created = catalog(&state)?.create_product_type(&new)?;
    tracing::info!(operator = %operator_id.identity_id, key = %created.key, "catalog product type created");
    Ok(operator_answer(StatusCode::CREATED, &created))
}

async fn create_project(
    operator_id: Operator,
    State(state): State<Arc<AppState>>,
    new: Result<Json<NewProject>, JsonRejection>,
) -> OperatorAnswer {
    let new = body(new)?;
    let created = catalog(&state)?.create_project(&new)?;
    tracing::info!(operator = %operator_id.identity_id, project = %created.slug, "catalog project created");
    Ok(operator_answer(StatusCode::CREATED, &created))
}

async fn update_project(
    operator_id: Operator,
    State(state): State<Arc<AppState>>,
    Path(slug): Path<String>,
    changes: Result<Json<ProjectPatch>, JsonRejection>,
) -> OperatorAnswer {
    let slug = path_slug("project", &slug)?;
    let changes = body(changes)?;
    let updated = catalog(&state)?.update_project(&slug, &changes)?;
    tracing::info!(operator = %operator_id.identity_id, project = %slug, "catalog project updated");
    Ok(operator_answer(StatusCode::OK, &updated))
}

async fn create_product(
    operator_id: Operator,
    State(state): State<Arc<AppState>>,
    new: Result<Json<NewProduct>, JsonRejection>,
) -> OperatorAnswer {
    let new = body(new)?;
    let created = catalog(&state)?.create_product(&new)?;
    tracing::info!(operator = %operator_id.identity_id, product = %created.slug, "catalog product created");
    Ok(operator_answer(StatusCode::CREATED, &created))
}

async fn update_product(
    operator_id: Operator,
    State(state): State<Arc<AppState>>,
    Path(slug): Path<String>,
    changes: Result<Json<ProductPatch>, JsonRejection>,
) -> OperatorAnswer {
    let slug = path_slug("product", &slug)?;
    let changes = body(changes)?;
    let updated = catalog(&state)?.update_product(&slug, &changes)?;
    tracing::info!(operator = %operator_id.identity_id, product = %slug, "catalog product updated");
    Ok(operator_answer(StatusCode::OK, &updated))
}

#[derive(Deserialize)]
struct LinkFilter {
    product: Option<String>,
}

async fn list_links(
    _operator: Operator,
    State(state): State<Arc<AppState>>,
    Query(filter): Query<LinkFilter>,
) -> OperatorAnswer {
    let catalog = catalog(&state)?;
    let product = match filter.product.as_deref() {
        Some(raw) => {
            let slug = path_slug("product", raw)?;
            catalog
                .get_product(&slug)?
                .ok_or_else(|| missing("product", &slug))?;
            Some(slug)
        }
        None => None,
    };
    let links = catalog.list_product_links(product.as_ref())?;
    Ok(operator_answer(StatusCode::OK, &json!({ "links": links })))
}

async fn put_link(
    operator_id: Operator,
    State(state): State<Arc<AppState>>,
    link: Result<Json<NewProductLink>, JsonRejection>,
) -> OperatorAnswer {
    let link = body(link)?;
    let stored = catalog(&state)?.put_product_link(&link)?;
    tracing::info!(
        operator = %operator_id.identity_id,
        source = stored.source.as_str(),
        key = %stored.key,
        product = %stored.product,
        "catalog link set"
    );
    Ok(operator_answer(StatusCode::OK, &stored))
}

async fn delete_link(
    operator_id: Operator,
    State(state): State<Arc<AppState>>,
    Path((source, key)): Path<(String, String)>,
) -> OperatorAnswer {
    let not_found = || ApiError::NotFound(format!("product link not found: {source}/{key}"));
    let parsed_source = LinkSource::parse(&source).ok_or_else(not_found)?;
    let parsed_key = LinkKey::parse(&key).map_err(|_| not_found())?;
    catalog(&state)?.delete_product_link(parsed_source, &parsed_key)?;
    tracing::info!(operator = %operator_id.identity_id, source = %source, key = %key, "catalog link deleted");
    Ok(no_store(StatusCode::NO_CONTENT.into_response()))
}

async fn record_counts(_operator: Operator, State(state): State<Arc<AppState>>) -> OperatorAnswer {
    let records = catalog(&state)?.linked_record_counts()?;
    Ok(operator_answer(
        StatusCode::OK,
        &json!({ "records": records }),
    ))
}
