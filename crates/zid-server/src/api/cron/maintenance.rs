//! The maintenance jobs behind the cron routes and the in-process loop.
//!
//! Both entry points run the same code, so a self-hosted server without
//! `CRON_SECRET` cleans up exactly like the Vercel deployment.
//!
//! | Variable                       | Default  | Meaning                                    |
//! |--------------------------------|----------|--------------------------------------------|
//! | `CLEANUP_BUDGET_SECS`          | 50       | Time one cleanup run may take              |
//! | `REVOKED_TOKEN_RETENTION_SECS` | 604800   | Keep revoked refresh tokens (reuse checks) |
//! | `EVENT_RETENTION_DAYS`         | 30       | Keep events, dedup markers, delivery logs  |
//! | `SIGNING_KEY_ROTATION_DAYS`    | 30       | Age at which the signing key is rotated    |

use serde::Serialize;
use std::time::{Duration, Instant};
use zid_crypto::current_timestamp;
use zid_integrations::IntegrationsCleanupStats;
use zid_sessions::SessionCleanupStats;
use zid_storage::sweep::SweepReport;

use crate::{error::ApiError, state::AppState};

const DAY_SECS: u64 = 86_400;

/// Settings of the maintenance jobs, from the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceSettings {
    /// Wall-clock budget of one cleanup run (below the function limit).
    pub cleanup_budget: Duration,
    /// How long revoked refresh tokens are kept.
    pub revoked_token_retention_secs: u64,
    /// How long events, dedup markers and finished deliveries are kept.
    pub event_retention_secs: u64,
    /// Age at which the signing key is rotated.
    pub signing_key_rotation_secs: u64,
}

impl Default for MaintenanceSettings {
    fn default() -> Self {
        Self {
            cleanup_budget: Duration::from_secs(50),
            revoked_token_retention_secs: 7 * DAY_SECS,
            event_retention_secs: 30 * DAY_SECS,
            signing_key_rotation_secs: 30 * DAY_SECS,
        }
    }
}

impl MaintenanceSettings {
    /// Read the settings; a missing or invalid value keeps its default (and
    /// an invalid one is logged), so a typo cannot stop cleanup.
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    fn from_lookup(var: impl Fn(&str) -> Option<String>) -> Self {
        let defaults = Self::default();
        let number = |name: &str, default: u64| match var(name) {
            None => default,
            Some(raw) => raw.trim().parse::<u64>().unwrap_or_else(|_| {
                tracing::warn!(name, "Invalid number in environment, using the default");
                default
            }),
        };
        Self {
            cleanup_budget: Duration::from_secs(number(
                "CLEANUP_BUDGET_SECS",
                defaults.cleanup_budget.as_secs(),
            )),
            revoked_token_retention_secs: number(
                "REVOKED_TOKEN_RETENTION_SECS",
                defaults.revoked_token_retention_secs,
            ),
            event_retention_secs: number("EVENT_RETENTION_DAYS", 30).saturating_mul(DAY_SECS),
            signing_key_rotation_secs: number("SIGNING_KEY_ROTATION_DAYS", 30)
                .saturating_mul(DAY_SECS),
        }
    }
}

/// Counts of rows removed by one cleanup run, per family.
#[derive(Debug, Serialize)]
pub struct CleanupResponse {
    nonces_removed: usize,
    challenges_removed: usize,
    oauth_states_removed: usize,
    opaque_login_states_removed: usize,
    wallet_nonces_removed: usize,
    email_tokens_removed: usize,
    rate_limit_rows_removed: usize,
    sessions_removed: usize,
    refresh_tokens_removed: usize,
    signing_keys_removed: usize,
    authorization_codes_removed: usize,
    service_sessions_removed: usize,
    webhook_logs_removed: usize,
    events_removed: usize,
    processed_event_ids_removed: usize,
    namespace_invites_removed: usize,
    /// `false` when the budget ran out; the next run continues.
    complete: bool,
    duration_ms: u64,
}

impl CleanupResponse {
    fn new(
        methods: zid_methods::CleanupStats,
        sessions: SessionCleanupStats,
        integrations: IntegrationsCleanupStats,
        invites: SweepReport,
        started: Instant,
    ) -> Self {
        Self {
            nonces_removed: methods.nonces_removed,
            challenges_removed: methods.challenges_removed,
            oauth_states_removed: methods.oauth_states_removed,
            opaque_login_states_removed: methods.opaque_login_states_removed,
            wallet_nonces_removed: methods.wallet_nonces_removed,
            email_tokens_removed: methods.email_tokens_removed,
            rate_limit_rows_removed: methods.rate_limit_rows_removed,
            sessions_removed: sessions.sessions_removed,
            refresh_tokens_removed: sessions.refresh_tokens_removed,
            signing_keys_removed: sessions.signing_keys_removed,
            authorization_codes_removed: sessions.authorization_codes_removed,
            service_sessions_removed: sessions.service_sessions_removed,
            webhook_logs_removed: integrations.webhook_logs_removed,
            events_removed: integrations.events_removed,
            processed_event_ids_removed: integrations.processed_event_ids_removed,
            namespace_invites_removed: invites.removed,
            complete: methods.complete
                && sessions.complete
                && integrations.complete
                && invites.complete,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        }
    }
}

/// Result of one scheduled rotation check.
#[derive(Debug, Serialize)]
pub struct RotationResponse {
    /// Whether this call stored a new signing key.
    rotated: bool,
    /// Kid of the new key when `rotated`.
    #[serde(skip_serializing_if = "Option::is_none")]
    kid: Option<String>,
}

fn internal(what: &str, error: impl std::fmt::Display) -> ApiError {
    ApiError::Internal(anyhow::anyhow!("{what} failed: {error}"))
}

/// Remove expired rows of every family, stopping at the budget.
pub async fn run_cleanup(
    state: &AppState,
    settings: &MaintenanceSettings,
) -> Result<CleanupResponse, ApiError> {
    let started = Instant::now();
    let deadline = started + settings.cleanup_budget;
    let now = current_timestamp();
    let methods = state
        .auth_service
        .cleanup_expired_data_until(deadline)
        .await
        .map_err(|e| internal("cleanup of auth method data", e))?;
    let sessions = state
        .session_service
        .cleanup_expired(now, deadline, settings.revoked_token_retention_secs)
        .await
        .map_err(|e| internal("cleanup of sessions", e))?;
    let integrations = state
        .integrations_service
        .cleanup_expired(now, deadline, settings.event_retention_secs)
        .await
        .map_err(|e| internal("cleanup of events", e))?;
    let invites = state
        .identity_service
        .cleanup_expired_namespace_invites(now, deadline)
        .await
        .map_err(|e| internal("cleanup of namespace invites", e))?;
    let response = CleanupResponse::new(methods, sessions, integrations, invites, started);
    tracing::info!(?response, "Cleanup run finished");
    Ok(response)
}

/// Most webhook deliveries one drain attempts.
const MAX_DELIVERIES_PER_DRAIN: usize = 500;

/// Deliver due webhook outbox rows within the cleanup budget.
pub async fn run_webhook_drain(
    state: &AppState,
    settings: &MaintenanceSettings,
) -> Result<zid_integrations::DrainReport, ApiError> {
    let report = state
        .integrations_service
        .drain_webhooks(settings.cleanup_budget, MAX_DELIVERIES_PER_DRAIN)
        .await
        .map_err(|e| internal("webhook drain", e))?;
    if report != zid_integrations::DrainReport::default() {
        tracing::info!(?report, "Webhook drain finished");
    }
    Ok(report)
}

/// Rotate the signing key when it has reached the rotation age.
pub async fn run_rotation(
    state: &AppState,
    settings: &MaintenanceSettings,
) -> Result<RotationResponse, ApiError> {
    let kid = state
        .session_service
        .rotate_signing_key_if_due(settings.signing_key_rotation_secs)
        .await
        .map_err(|e| internal("signing key rotation", e))?;
    Ok(RotationResponse {
        rotated: kid.is_some(),
        kid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn settings(vars: &[(&str, &str)]) -> MaintenanceSettings {
        let vars: HashMap<&str, &str> = vars.iter().copied().collect();
        MaintenanceSettings::from_lookup(|name| vars.get(name).map(|v| v.to_string()))
    }

    #[test]
    fn defaults_apply_without_variables() {
        assert_eq!(settings(&[]), MaintenanceSettings::default());
    }

    #[test]
    fn variables_override_and_invalid_ones_fall_back() {
        let read = settings(&[
            ("CLEANUP_BUDGET_SECS", "20"),
            ("REVOKED_TOKEN_RETENTION_SECS", "60"),
            ("EVENT_RETENTION_DAYS", "2"),
            ("SIGNING_KEY_ROTATION_DAYS", "soon"),
        ]);
        assert_eq!(read.cleanup_budget, Duration::from_secs(20));
        assert_eq!(read.revoked_token_retention_secs, 60);
        assert_eq!(read.event_retention_secs, 2 * DAY_SECS);
        assert_eq!(read.signing_key_rotation_secs, 30 * DAY_SECS);
    }
}
