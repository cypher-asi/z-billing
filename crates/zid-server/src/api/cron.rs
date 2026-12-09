//! Cleanup trigger for Vercel Cron Jobs.
//!
//! Serverless instances do not live long enough to run the in-process cleanup
//! loop, so on Vercel a cron job (see `vercel.json`) calls `GET /cron/cleanup`
//! on a schedule. Vercel sends `Authorization: Bearer <CRON_SECRET>`.
//!
//! Invariant: while `CRON_SECRET` is unset or empty the endpoint refuses every
//! request, so it is never open by accident.

use axum::{
    extract::State,
    http::{header::AUTHORIZATION, HeaderMap},
    Json,
};
use serde::Serialize;
use std::sync::Arc;

use crate::{error::ApiError, state::AppState};

/// Environment variable holding the shared secret Vercel Cron sends.
pub const CRON_SECRET_ENV: &str = "CRON_SECRET";

/// Counts of expired entries removed by one cleanup run.
#[derive(Debug, Serialize)]
pub struct CleanupResponse {
    nonces_removed: usize,
    challenges_removed: usize,
    oauth_states_removed: usize,
    opaque_login_states_removed: usize,
    wallet_nonces_removed: usize,
    email_tokens_removed: usize,
    rate_limit_rows_removed: usize,
    duration_ms: u64,
}

impl From<zid_methods::CleanupStats> for CleanupResponse {
    fn from(stats: zid_methods::CleanupStats) -> Self {
        Self {
            nonces_removed: stats.nonces_removed,
            challenges_removed: stats.challenges_removed,
            oauth_states_removed: stats.oauth_states_removed,
            opaque_login_states_removed: stats.opaque_login_states_removed,
            wallet_nonces_removed: stats.wallet_nonces_removed,
            email_tokens_removed: stats.email_tokens_removed,
            rate_limit_rows_removed: stats.rate_limit_rows_removed,
            duration_ms: stats.duration_ms,
        }
    }
}

/// Run one cleanup of expired nonces, challenges, OAuth and OPAQUE login states.
///
/// `CRON_SECRET` is read per request so a rotated secret applies without a
/// restart of a long-lived self-hosted process.
pub async fn cleanup(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<CleanupResponse>, ApiError> {
    let secret = std::env::var(CRON_SECRET_ENV).ok();
    if !is_authorized(&headers, secret.as_deref()) {
        return Err(ApiError::Unauthorized);
    }

    let stats = state
        .auth_service
        .cleanup_expired_data()
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("cron cleanup failed: {e}")))?;

    Ok(Json(stats.into()))
}

/// True when the request carries `Bearer <secret>` and a non-empty secret is configured.
fn is_authorized(headers: &HeaderMap, secret: Option<&str>) -> bool {
    let Some(secret) = secret.filter(|s| !s.is_empty()) else {
        return false;
    };
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    match token {
        Some(token) => zid_crypto::constant_time_compare(token.as_bytes(), secret.as_bytes()),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers_with(authorization: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(value) = authorization {
            headers.insert(AUTHORIZATION, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    #[test]
    fn is_authorized_cases() {
        let cases = [
            (Some("Bearer s3cret"), Some("s3cret"), true),
            (Some("Bearer wrong"), Some("s3cret"), false),
            (Some("Bearer s3cre"), Some("s3cret"), false),
            (Some("s3cret"), Some("s3cret"), false),
            (Some("Basic s3cret"), Some("s3cret"), false),
            (None, Some("s3cret"), false),
            (Some("Bearer s3cret"), None, false),
            (Some("Bearer "), Some(""), false),
            (None, None, false),
        ];
        for (authorization, secret, expected) in cases {
            assert_eq!(
                is_authorized(&headers_with(authorization), secret),
                expected,
                "authorization={authorization:?} secret={secret:?}"
            );
        }
    }
}
