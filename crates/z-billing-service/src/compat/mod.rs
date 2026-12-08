//! Compatibility with the zero-payments-server HTTP contract.

use crate::state::AppState;
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};

pub(crate) mod auth;
mod autobuy_clock;
pub(crate) mod credits;
pub(crate) mod customers;
mod order_policy;
pub(crate) mod orders;
pub(crate) mod payment_methods;
pub(crate) mod scheduler;
pub(crate) mod stripe_events;
pub(crate) mod subscription_payments;
pub(crate) mod subscriptions;
pub(crate) mod top_og_candidates;
pub(crate) mod wilder_autobuys;

pub(crate) const STRIPE_VERSION: &str = "2025-05-28.basil";

#[derive(Debug)]
pub(crate) struct CompatError(StatusCode, &'static str, String);

impl CompatError {
    pub(crate) fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self(status, code, message.into())
    }
}

impl From<sqlx::Error> for CompatError {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(%error, "payments database operation failed");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Payment data unavailable",
        )
    }
}

impl IntoResponse for CompatError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(serde_json::json!({"error": self.1, "message": self.2})),
        )
            .into_response()
    }
}

pub(crate) fn pool(state: &AppState) -> Result<&sqlx::PgPool, CompatError> {
    state.store.payments_pool().ok_or_else(|| {
        CompatError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "PAYMENTS_UNAVAILABLE",
            "Payment storage unavailable",
        )
    })
}
