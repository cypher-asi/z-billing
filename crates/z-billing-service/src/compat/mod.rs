//! Compatibility with the zero-payments-server HTTP contract.

use crate::state::AppState;
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};

mod auth;
mod autobuy_clock;
mod credits;
mod order_policy;
pub(crate) mod subscription_payments;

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
