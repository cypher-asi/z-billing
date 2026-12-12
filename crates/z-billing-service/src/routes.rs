//! Router configuration.
//!
//! This module sets up the Axum router with all routes and middleware.

use std::sync::Arc;
use std::time::Duration;

use axum::routing::{delete, get, post};
use axum::Router;
use tower::limit::ConcurrencyLimitLayer;
use tower_http::cors::{AllowCredentials, AllowOrigin, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

use crate::handlers::{
    accounts, checkout_pages, credits, health, subscriptions, usage, webhooks, ws,
};
use crate::state::AppState;

// ============================================================================
// Concurrency Limiting Constants
// ============================================================================

/// Maximum concurrent requests for usage endpoints.
/// This prevents overload from high-volume usage reporting.
const USAGE_MAX_CONCURRENT_REQUESTS: usize = 100;

/// Maximum concurrent requests for general API endpoints.
const API_MAX_CONCURRENT_REQUESTS: usize = 50;

/// Create the service router with all routes and middleware.
///
/// # Routes
///
/// ## Public
/// - `GET /health` - Health check
///
/// ## Stripe return pages (public, static HTML)
/// - `GET /checkout/success`, `GET /checkout/cancelled` - Checkout returns
/// - `GET /portal/returned` - Customer Portal return
///
/// ## Accounts (ZID JWT auth)
/// - `POST /v1/accounts` - Create/register account
/// - `GET /v1/accounts/me` - Get current user's account
///
/// ## Credits (ZID JWT auth)
/// - `GET /v1/credits/balance` - Get current balance
/// - `GET /v1/credits/transactions` - List transaction history
/// - `POST /v1/credits/purchase` - Initiate credit purchase
/// - `POST /v1/credits/auto-refill` - Configure auto-refill
///
/// ## Usage (zauth service token from an allowed service caller, rate-limited)
/// - `POST /v1/usage` - Report usage event
/// - `POST /v1/usage/batch` - Report multiple usage events
/// - `POST /v1/usage/quote` - Quote usage cost without debiting an account
/// - `POST /v1/usage/check` - Check a user's balance before a request
///
/// ## Credit grants (zauth service token from an allowed service caller)
/// - `POST /v1/credits/signup-grant`, `/daily-grant`, `/referral-grant`
///
/// ## Webhooks (Signature verification)
/// - `POST /webhooks/stripe` - Stripe webhooks
/// - `POST /webhooks/lago` - Lago webhooks
///
/// ## Operator console (zero sign in + `OPERATOR_IDENTITY_IDS`)
/// - `GET /operator/api/session` - Is the caller an authorized operator?
/// - `POST /operator/api/session` - Exchange a bearer token for the console cookie
/// - `DELETE /operator/api/session` - Clear the console cookie
/// - `GET /operator/api/workflows` - Live workflow catalog
/// - `POST /operator/api/actions/:id` - Run one live workflow
///
/// ## Billing catalog (`docs/billing-catalog.md`)
/// - `GET /v1/catalog/*` - Public reads of projects, products and product types
/// - `/operator/api/catalog/*` - Operator-only writes and product links
pub fn create_router(state: AppState) -> Router {
    // Extract config values before moving state
    let cors_origins = state.config.cors_origins.clone();
    let max_body_bytes = state.config.max_body_bytes;
    let request_timeout_seconds = state.config.request_timeout_seconds;

    // Build CORS layer
    let cors = build_cors_layer(&cors_origins);
    let cookie_origins = Arc::new(cors_origins);

    let state = Arc::new(state);

    // Create concurrency-limited usage routes
    // Usage endpoints handle high-volume traffic from services, so they have
    // a higher concurrency limit but are still protected from overload.
    let usage_routes = Router::new()
        .route("/", post(usage::report_usage))
        .route("/batch", post(usage::report_usage_batch))
        .route("/quote", post(usage::quote_usage))
        .route("/check", post(usage::check_balance))
        .layer(ConcurrencyLimitLayer::new(USAGE_MAX_CONCURRENT_REQUESTS));

    // Create concurrency-limited API routes
    let api_routes = Router::new()
        // Accounts
        .route("/accounts", post(accounts::create_account))
        .route("/accounts/me", get(accounts::get_account))
        .route("/accounts/me", delete(accounts::delete_account))
        // Credits
        .route("/credits/balance", get(credits::get_balance))
        .route("/credits/transactions", get(credits::list_transactions))
        .route("/credits/purchase", post(credits::purchase_credits))
        .route("/credits/auto-refill", post(credits::configure_auto_refill))
        .route("/credits/add", post(credits::admin_add_credits))
        .route("/credits/signup-grant", post(credits::signup_grant))
        .route("/credits/daily-grant", post(credits::daily_grant))
        .route("/credits/referral-grant", post(credits::referral_grant))
        // Subscriptions
        .route("/subscriptions/checkout", post(subscriptions::checkout))
        .route("/subscriptions/portal", post(subscriptions::portal))
        .route("/subscriptions/me", get(subscriptions::status))
        // Payments (Stripe history)
        .route("/payments", get(credits::list_payments))
        // Usage routes (with their own concurrency limit)
        .nest("/usage", usage_routes)
        .layer(ConcurrencyLimitLayer::new(API_MAX_CONCURRENT_REQUESTS));

    // zOS-compatible subscription routes (path-mapped from zos frontend billing module)
    let zos_subscription_routes = crate::compat::subscriptions::mutations();

    Router::new()
        .merge(crate::handlers::operator::routes(&state))
        .merge(crate::handlers::operator_session::routes())
        .merge(crate::handlers::operator_sign_in::routes())
        .merge(crate::handlers::operator_console::routes())
        .merge(crate::handlers::catalog::routes())
        .merge(crate::handlers::stripe_test::routes(&state))
        .merge(crate::compat::orders::routes())
        .merge(crate::compat::scheduler::routes())
        .merge(crate::compat::payment_methods::routes())
        .merge(crate::compat::wilder_autobuys::routes())
        .merge(crate::compat::credits::routes())
        .route("/internal/billing/top-og-candidates", crate::compat::top_og_candidates::get_report("SELECT zero_user_id, type, status, current_period_end, first_subscribed_at FROM compat_subscriptions"))
        .route("/internal/billing/subscription-payments", get(crate::compat::subscription_payments::report))
        // Checkout and Customer Portal return pages (public, served as static HTML)
        .route("/checkout/success", get(checkout_pages::success))
        .route("/checkout/cancelled", get(checkout_pages::cancelled))
        .route(checkout_pages::PORTAL_RETURN_PATH, get(checkout_pages::portal_returned))
        // Health (public, no rate limit)
        .route("/health", get(health::health))
        // WebSocket (JWT auth via query param)
        .route("/ws/balance", get(ws::ws_balance))
        // API v1 routes (rate limited)
        .nest("/v1", api_routes)
        // zOS subscription routes (/api/subscriptions/*)
        .nest("/api/subscriptions", zos_subscription_routes)
        // Webhooks (no rate limit - controlled by external services)
        .route("/webhooks/stripe", post(webhooks::stripe_webhook))
        .route("/webhooks/lago", post(webhooks::lago_webhook))
        // Global middleware
        .layer(TraceLayer::new_for_http())
        .layer(axum::middleware::from_fn(move |request: axum::extract::Request, next: axum::middleware::Next| {
            let origins = Arc::clone(&cookie_origins);
            async move {
                if rejects_cross_site_cookie_write(&request, &origins) {
                    return axum::response::IntoResponse::into_response(axum::http::StatusCode::FORBIDDEN);
                }
                next.run(request).await
            }
        }))
        .layer(cors)
        .layer(RequestBodyLimitLayer::new(max_body_bytes))
        .layer(TimeoutLayer::new(Duration::from_secs(
            request_timeout_seconds,
        )))
        .with_state(state)
}

/// Build the CORS layer from configured origins.
fn build_cors_layer(origins: &[String]) -> CorsLayer {
    use axum::http::header;

    let allowed_headers = vec![
        header::AUTHORIZATION,
        header::CONTENT_TYPE,
        header::ACCEPT,
        header::HeaderName::from_static("x-admin-key"),
        header::HeaderName::from_static("x-internal-token"),
        header::HeaderName::from_static("x-app-platform"),
    ];

    let allowed_methods = vec![
        axum::http::Method::GET,
        axum::http::Method::POST,
        axum::http::Method::PUT,
        axum::http::Method::PATCH,
        axum::http::Method::DELETE,
        axum::http::Method::OPTIONS,
    ];

    // Exact configured origins only. No wildcard: an empty list (CORS_ORIGINS
    // unset) sends no Access-Control-Allow-Origin, so browsers allow same-origin only.
    let origins: Vec<axum::http::HeaderValue> = origins
        .iter()
        .filter(|o| crate::config::is_exact_origin(o))
        .filter_map(|o| o.parse().ok())
        .collect();
    let allowed = Arc::new(origins.clone());
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods(allowed_methods)
        .allow_headers(allowed_headers)
        // Credentials only for a listed origin; nothing for anyone else.
        .allow_credentials(AllowCredentials::predicate(move |origin, _| {
            allowed.iter().any(|o| o == origin)
        }))
}

/// CORS hides responses; it does not prevent simple cross-site form posts.
fn rejects_cross_site_cookie_write(request: &axum::extract::Request, origins: &[String]) -> bool {
    use axum::http::{header, Method};
    let headers = request.headers();
    if matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS)
        || !headers.contains_key(header::COOKIE)
        || headers.get("sec-fetch-site").is_some_and(|v| v == "same-origin") {
        return false;
    }
    match headers.get(header::ORIGIN) {
        Some(value) => !value.to_str().ok().is_some_and(|origin| origin != "null" && origins.iter().any(|o| o != "*" && o == origin)),
        None => headers.get("sec-fetch-site").is_some_and(|v| v == "cross-site"),
    }
}
