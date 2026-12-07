//! Billing function. The runtime owns the transport; migrations are a separate operation.
use std::sync::Arc;

use sqlx::postgres::PgPoolOptions;
use tower::Layer;
use vercel_runtime::{axum::VercelLayer, Error};
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::PgStore;

#[tokio::main]
async fn main() -> Result<(), Error> {
    let config = ServiceConfig::from_env();
    let database_url = config
        .database_url
        .as_deref()
        .ok_or("billing function requires DATABASE_URL")?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(database_url)
        .await?;
    let billing = create_router(AppState::new(Arc::new(PgStore::new(pool)), config));

    // The runtime uses Axum 0.8 and billing uses 0.7. Delegate by Tower service
    // without nesting or rebuilding the URI from client-controlled headers.
    let bridge = axum::Router::new().fallback_service(billing);
    vercel_runtime::run(VercelLayer::new().layer(bridge)).await
}
