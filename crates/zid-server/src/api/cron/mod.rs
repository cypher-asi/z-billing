//! Maintenance triggers for Vercel Cron Jobs.
//!
//! Serverless instances do not live long enough to run in-process timers, so
//! on Vercel cron jobs (see `vercel.json`) call these routes on a schedule:
//!
//! - `GET /cron/cleanup`: removes expired rows of every family, paged and
//!   bounded by `CLEANUP_BUDGET_SECS` (see [`maintenance`]).
//! - `GET /cron/webhooks`: delivers due webhook outbox rows (every minute).
//! - `GET /cron/rotate-signing-key`: rotates the JWT signing key once it is
//!   `SIGNING_KEY_ROTATION_DAYS` old; idempotent, so a daily trigger is safe.
//!
//! Vercel sends `Authorization: Bearer <CRON_SECRET>`. Hosts without
//! `CRON_SECRET` run the same jobs from an in-process loop instead.
//!
//! Invariant: while `CRON_SECRET` is unset or empty the routes refuse every
//! request, so they are never open by accident.

pub mod maintenance;

use axum::{
    extract::State,
    http::{header::AUTHORIZATION, HeaderMap},
    Json,
};
use std::sync::Arc;

use crate::{error::ApiError, state::AppState};

/// Environment variable holding the shared secret Vercel Cron sends.
pub const CRON_SECRET_ENV: &str = "CRON_SECRET";

/// Run one cleanup of every family (see [`maintenance::run_cleanup`]).
///
/// `CRON_SECRET` is read per request so a rotated secret applies without a
/// restart of a long-lived self-hosted process.
pub async fn cleanup(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<maintenance::CleanupResponse>, ApiError> {
    authorize(&headers)?;
    let settings = maintenance::MaintenanceSettings::from_env();
    Ok(Json(maintenance::run_cleanup(&state, &settings).await?))
}

/// Deliver due webhooks (see [`maintenance::run_webhook_drain`]).
pub async fn webhooks(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<zid_integrations::DrainReport>, ApiError> {
    authorize(&headers)?;
    let settings = maintenance::MaintenanceSettings::from_env();
    Ok(Json(
        maintenance::run_webhook_drain(&state, &settings).await?,
    ))
}

/// Rotate the signing key if it is due (see [`maintenance::run_rotation`]).
pub async fn rotate_signing_key(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<maintenance::RotationResponse>, ApiError> {
    authorize(&headers)?;
    let settings = maintenance::MaintenanceSettings::from_env();
    Ok(Json(maintenance::run_rotation(&state, &settings).await?))
}

fn authorize(headers: &HeaderMap) -> Result<(), ApiError> {
    let secret = std::env::var(CRON_SECRET_ENV).ok();
    if is_authorized(headers, secret.as_deref()) {
        Ok(())
    } else {
        Err(ApiError::Unauthorized)
    }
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
