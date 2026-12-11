//! API errors and their JSON answers.
//!
//! Invariant: an answer carries a fixed code and a fixed message chosen in
//! this module or by a handler. Service error text (ids, storage and policy
//! internals) never reaches the client: [`map_service_error`] maps service
//! errors by type, and anything it does not know becomes
//! [`ApiError::Internal`], which is logged and answered with a generic 500.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;

mod service_map;
#[cfg(test)]
mod tests;

pub use service_map::map_service_error;

/// API error response
#[derive(Debug, Serialize)]
pub struct ErrorResponse {
    pub error: ErrorDetails,
}

#[derive(Debug, Serialize)]
pub struct ErrorDetails {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

/// Application error type
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("Invalid request: {0}")]
    InvalidRequest(String),

    #[error("Unauthorized")]
    Unauthorized,

    /// Forbidden access
    #[error("Forbidden: {0}")]
    Forbidden(String),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Conflict: {0}")]
    Conflict(String),

    /// The request body is over the route's size limit
    #[error("Payload too large: {0}")]
    PayloadTooLarge(String),

    /// The request body is not of a type the route accepts
    #[error("Unsupported media type: {0}")]
    UnsupportedMediaType(String),

    /// Too many requests or login attempts; answered with `Retry-After`.
    /// The body never says which limit applied, so a limited login does not
    /// reveal whether an account exists.
    #[error("Rate limited")]
    RateLimited { retry_after_secs: u64 },

    /// A request limit (per identity) is used up: 429 with `Retry-After`
    /// and the `X-RateLimit-*` headers of that limit.
    #[error("Rate limited")]
    RequestLimitExceeded {
        limit: u32,
        reset_at: u64,
        retry_after_secs: u64,
    },

    #[error("Identity frozen")]
    IdentityFrozen,

    #[error("Machine revoked")]
    MachineRevoked,

    /// Challenge or wallet nonce has expired
    #[error("Challenge expired")]
    ChallengeExpired,

    #[error("Invalid signature")]
    InvalidSignature,

    /// The identity's sign-up email must be verified first
    #[error("Email not verified")]
    EmailNotVerified,

    /// The operation needs a sign-in at most `max_age_secs` old
    #[error("Re-authentication required")]
    ReauthRequired { max_age_secs: u64 },

    /// The identity is already self-sovereign
    #[error("Already self-sovereign")]
    AlreadySelfSovereign,

    /// Email verification or password-reset token is unknown, expired or used
    #[error("Invalid or expired token")]
    InvalidToken,

    /// A sign-up link was opened without the pending-sign-up secret of the
    /// client that started the sign-up; nothing was created
    #[error("Sign-up must be completed where it started")]
    SignUpRestartRequired,

    #[error("Internal server error")]
    Internal(#[from] anyhow::Error),
}

impl ApiError {
    /// HTTP status and stable machine-readable code.
    fn status_and_code(&self) -> (StatusCode, &'static str) {
        match self {
            ApiError::InvalidRequest(_) => (StatusCode::BAD_REQUEST, "INVALID_REQUEST"),
            ApiError::Unauthorized => (StatusCode::UNAUTHORIZED, "UNAUTHORIZED"),
            ApiError::Forbidden(_) => (StatusCode::FORBIDDEN, "FORBIDDEN"),
            ApiError::NotFound(_) => (StatusCode::NOT_FOUND, "NOT_FOUND"),
            ApiError::Conflict(_) => (StatusCode::CONFLICT, "CONFLICT"),
            ApiError::PayloadTooLarge(_) => (StatusCode::PAYLOAD_TOO_LARGE, "PAYLOAD_TOO_LARGE"),
            ApiError::UnsupportedMediaType(_) => {
                (StatusCode::UNSUPPORTED_MEDIA_TYPE, "UNSUPPORTED_MEDIA_TYPE")
            }
            ApiError::RateLimited { .. } | ApiError::RequestLimitExceeded { .. } => {
                (StatusCode::TOO_MANY_REQUESTS, "RATE_LIMITED")
            }
            ApiError::IdentityFrozen => (StatusCode::FORBIDDEN, "IDENTITY_FROZEN"),
            ApiError::MachineRevoked => (StatusCode::FORBIDDEN, "MACHINE_REVOKED"),
            ApiError::ChallengeExpired => (StatusCode::BAD_REQUEST, "CHALLENGE_EXPIRED"),
            ApiError::InvalidSignature => (StatusCode::BAD_REQUEST, "INVALID_SIGNATURE"),
            ApiError::EmailNotVerified => (StatusCode::FORBIDDEN, "EMAIL_NOT_VERIFIED"),
            ApiError::InvalidToken => (StatusCode::BAD_REQUEST, "INVALID_TOKEN"),
            ApiError::SignUpRestartRequired => {
                (StatusCode::BAD_REQUEST, "SIGN_UP_RESTART_REQUIRED")
            }
            ApiError::ReauthRequired { .. } => (StatusCode::UNAUTHORIZED, "REAUTH_REQUIRED"),
            ApiError::AlreadySelfSovereign => (StatusCode::CONFLICT, "ALREADY_SELF_SOVEREIGN"),
            ApiError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR"),
        }
    }

    /// Structured details for the client, for errors that have any.
    fn details(&self) -> Option<serde_json::Value> {
        match self {
            ApiError::ReauthRequired { max_age_secs } => {
                Some(serde_json::json!({ "max_age_seconds": max_age_secs }))
            }
            _ => None,
        }
    }

    /// The message sent to the client.
    fn into_message(self) -> String {
        let fixed = match self {
            ApiError::InvalidRequest(message)
            | ApiError::Forbidden(message)
            | ApiError::NotFound(message)
            | ApiError::Conflict(message)
            | ApiError::PayloadTooLarge(message)
            | ApiError::UnsupportedMediaType(message) => return message,
            ApiError::Unauthorized => "Missing or invalid credentials",
            ApiError::RateLimited { .. } | ApiError::RequestLimitExceeded { .. } => {
                "Too many requests"
            }
            ApiError::IdentityFrozen => "Identity is frozen. Contact support to unfreeze.",
            ApiError::MachineRevoked => "Machine key has been revoked",
            ApiError::ChallengeExpired => "Challenge has expired",
            ApiError::InvalidSignature => "Cryptographic signature is invalid",
            ApiError::EmailNotVerified => "Verify your email address first",
            ApiError::InvalidToken => "This link is invalid, expired or already used",
            ApiError::SignUpRestartRequired => {
                "This sign-up link only works in the browser where the sign-up was started. \
                 Open it there, or sign up again."
            }
            ApiError::ReauthRequired { max_age_secs } => {
                return format!(
                    "Sign in again: this needs a sign-in from the last {max_age_secs} seconds"
                );
            }
            ApiError::AlreadySelfSovereign => "This identity is already self-custody",
            ApiError::Internal(error) => {
                tracing::error!("Internal error: {error:?}");
                "An internal error occurred"
            }
        };
        fixed.to_string()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = self.status_and_code();
        let details = self.details();
        let retry_after = match &self {
            ApiError::RateLimited { retry_after_secs }
            | ApiError::RequestLimitExceeded {
                retry_after_secs, ..
            } => Some(*retry_after_secs),
            _ => None,
        };
        let limit_headers = match &self {
            ApiError::RequestLimitExceeded {
                limit, reset_at, ..
            } => Some((*limit, *reset_at)),
            _ => None,
        };
        let body = Json(ErrorResponse {
            error: ErrorDetails {
                code: code.to_string(),
                message: self.into_message(),
                details,
            },
        });
        let mut response = (status, body).into_response();
        if let Some(secs) = retry_after {
            response
                .headers_mut()
                .insert(axum::http::header::RETRY_AFTER, secs.max(1).into());
        }
        if let Some((limit, reset_at)) = limit_headers {
            let headers = response.headers_mut();
            headers.insert("X-RateLimit-Limit", limit.into());
            headers.insert("X-RateLimit-Remaining", 0u32.into());
            headers.insert("X-RateLimit-Reset", reset_at.into());
        }
        response
    }
}

/// Trait extension for concise error mapping in API handlers.
///
/// Instead of `.map_err(|e| map_service_error(anyhow::anyhow!(e)))?`
/// you can use `.map_svc_err()?`
pub trait MapServiceErr<T> {
    fn map_svc_err(self) -> Result<T, ApiError>;
}

impl<T, E: std::error::Error + Send + Sync + 'static> MapServiceErr<T> for Result<T, E> {
    fn map_svc_err(self) -> Result<T, ApiError> {
        self.map_err(|e| map_service_error(anyhow::anyhow!(e)))
    }
}
