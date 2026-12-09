//! Cleanup routines for expired data.
//!
//! This module provides background cleanup functionality for:
//! - Expired used nonces (replay attack prevention)
//! - Expired OAuth states
//! - Expired challenges

use crate::errors::*;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};
use zid_crypto::current_timestamp;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::sweep::{sweep, SweepReport};
use zid_storage::Storage;

use super::{
    AuthMethodsService, CF_CHALLENGES, CF_OAUTH_STATES, CF_OPAQUE_LOGIN_STATE, CF_USED_NONCES,
};

/// Default cleanup interval in seconds (5 minutes)
pub const DEFAULT_CLEANUP_INTERVAL_SECS: u64 = 300;

/// Cleanup statistics
#[derive(Debug, Clone, Default)]
pub struct CleanupStats {
    /// Number of expired nonces removed
    pub nonces_removed: usize,
    /// Number of expired challenges removed
    pub challenges_removed: usize,
    /// Number of expired OAuth states removed
    pub oauth_states_removed: usize,
    /// Number of expired OPAQUE login states removed
    pub opaque_login_states_removed: usize,
    /// Number of expired, unused wallet sign-in nonces removed
    pub wallet_nonces_removed: usize,
    /// Number of expired email verification and password-reset tokens removed
    pub email_tokens_removed: usize,
    /// Number of idle login-attempt rows and ended per-IP windows removed
    pub rate_limit_rows_removed: usize,
    /// Total duration of cleanup in milliseconds
    pub duration_ms: u64,
    /// `false` when the deadline stopped the run before every family was done
    pub complete: bool,
}

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Perform cleanup of expired data with a generous deadline (the
    /// in-process loop and tests); see [`Self::cleanup_expired_data_until`].
    pub async fn cleanup_expired_data(&self) -> Result<CleanupStats> {
        let deadline = Instant::now() + Duration::from_secs(DEFAULT_CLEANUP_INTERVAL_SECS);
        self.cleanup_expired_data_until(deadline).await
    }

    /// Remove expired used nonces, challenges, OAuth and OPAQUE login
    /// states, wallet nonces and email tokens, page by page, until every
    /// family is done or `deadline` passes. Work left over is picked up by
    /// the next run (`complete` is then `false`).
    pub async fn cleanup_expired_data_until(&self, deadline: Instant) -> Result<CleanupStats> {
        let start = Instant::now();
        let now = current_timestamp();
        debug!("Starting cleanup of expired data at timestamp {}", now);

        let nonces = self.sweep_used_nonces(now, deadline).await?;
        let challenges = self.sweep_challenges(now, deadline).await?;
        let oauth_states = self.sweep_oauth_states(now, deadline).await?;
        let opaque_states = self.sweep_opaque_login_states(now, deadline).await?;
        // These families are small and short-lived; they are read whole.
        let small_done = Instant::now() < deadline;
        let (wallet_nonces_removed, email_tokens_removed, rate_limit_rows_removed) = if small_done {
            (
                self.cleanup_expired_wallet_nonces(now).await?,
                self.cleanup_expired_email_tokens(now).await?,
                self.cleanup_rate_limit_rows(now).await?,
            )
        } else {
            (0, 0, 0)
        };

        let stats = CleanupStats {
            nonces_removed: nonces.removed,
            challenges_removed: challenges.removed,
            oauth_states_removed: oauth_states.removed,
            opaque_login_states_removed: opaque_states.removed,
            wallet_nonces_removed,
            email_tokens_removed,
            rate_limit_rows_removed,
            duration_ms: start.elapsed().as_millis() as u64,
            complete: nonces.complete
                && challenges.complete
                && oauth_states.complete
                && opaque_states.complete
                && small_done,
        };
        log_stats(&stats);
        Ok(stats)
    }

    /// Used nonces store their expiry timestamp as the value.
    async fn sweep_used_nonces(&self, now: u64, deadline: Instant) -> Result<SweepReport> {
        let report = sweep(
            &*self.storage,
            CF_USED_NONCES,
            deadline,
            |_, expiry: &u64| (now > *expiry).then(Vec::new),
        );
        report.await.map_err(AuthMethodsError::Storage)
    }

    async fn sweep_challenges(&self, now: u64, deadline: Instant) -> Result<SweepReport> {
        use zid_crypto::Challenge;
        let report = sweep(
            &*self.storage,
            CF_CHALLENGES,
            deadline,
            |_, c: &Challenge| (now > c.exp).then(Vec::new),
        );
        report.await.map_err(AuthMethodsError::Storage)
    }

    /// Rows are read through [`OAuthStateExpiry`], so rows from before and
    /// after the PKCE fields were added are both removed.
    async fn sweep_oauth_states(&self, now: u64, deadline: Instant) -> Result<SweepReport> {
        use super::oauth_state::OAUTH_STATE_TTL_SECS;
        let report = sweep(
            &*self.storage,
            CF_OAUTH_STATES,
            deadline,
            |_, state: &OAuthStateExpiry| {
                (now > state.created_at + OAUTH_STATE_TTL_SECS).then(Vec::new)
            },
        );
        report.await.map_err(AuthMethodsError::Storage)
    }

    /// OPAQUE login states live for 60 seconds. Rows are read through
    /// [`OpaqueLoginStateExpiry`], so every stored version is removed.
    async fn sweep_opaque_login_states(&self, now: u64, deadline: Instant) -> Result<SweepReport> {
        use zid_crypto::OPAQUE_LOGIN_STATE_TTL_SECS;
        let report = sweep(
            &*self.storage,
            CF_OPAQUE_LOGIN_STATE,
            deadline,
            |_, state: &OpaqueLoginStateExpiry| {
                (now > state.created_at + OPAQUE_LOGIN_STATE_TTL_SECS).then(Vec::new)
            },
        );
        report.await.map_err(AuthMethodsError::Storage)
    }
}

fn log_stats(stats: &CleanupStats) {
    let removed = stats.nonces_removed
        + stats.challenges_removed
        + stats.oauth_states_removed
        + stats.opaque_login_states_removed
        + stats.wallet_nonces_removed
        + stats.email_tokens_removed
        + stats.rate_limit_rows_removed;
    if removed > 0 || !stats.complete {
        info!(
            nonces = stats.nonces_removed,
            challenges = stats.challenges_removed,
            oauth_states = stats.oauth_states_removed,
            opaque_login_states = stats.opaque_login_states_removed,
            wallet_nonces = stats.wallet_nonces_removed,
            email_tokens = stats.email_tokens_removed,
            rate_limit_rows = stats.rate_limit_rows_removed,
            duration_ms = stats.duration_ms,
            complete = stats.complete,
            "Cleanup completed"
        );
    } else {
        debug!(
            duration_ms = stats.duration_ms,
            "Cleanup completed with no expired entries"
        );
    }
}

/// The leading fields of a stored `OAuthState`, shared by every version.
///
/// bincode reads fields in order and ignores trailing bytes, so this decodes
/// any stored state regardless of the fields that follow.
#[derive(serde::Deserialize)]
struct OAuthStateExpiry {
    _state: String,
    _nonce: String,
    _identity_id: Option<uuid::Uuid>,
    _provider: crate::types::OAuthProvider,
    created_at: u64,
}

/// The leading fields of a stored `OpaqueLoginState`, shared by every
/// version (see [`OAuthStateExpiry`] for why trailing fields are ignored).
#[derive(serde::Deserialize)]
struct OpaqueLoginStateExpiry {
    _server_login_bytes: Vec<u8>,
    _email: String,
    created_at: u64,
}

/// Start a background cleanup task that runs periodically.
///
/// This function spawns a tokio task that periodically calls `cleanup_expired_data`
/// on the provided service.
///
/// # Arguments
///
/// * `service` - The auth methods service to perform cleanup on
/// * `interval_secs` - Cleanup interval in seconds (use `DEFAULT_CLEANUP_INTERVAL_SECS` for default)
///
/// # Returns
///
/// A `tokio::task::JoinHandle` for the background task
pub fn start_cleanup_task<I, P, S>(
    service: std::sync::Arc<AuthMethodsService<I, P, S>>,
    interval_secs: u64,
) -> tokio::task::JoinHandle<()>
where
    I: IdentityCore + 'static,
    P: PolicyEngine + 'static,
    S: Storage + 'static,
{
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(interval_secs));

        // Skip the first immediate tick
        interval.tick().await;

        info!(
            interval_secs = interval_secs,
            "Started nonce cleanup background task"
        );

        loop {
            interval.tick().await;

            match service.cleanup_expired_data().await {
                Ok(_stats) => {
                    // Stats are logged inside cleanup_expired_data
                }
                Err(e) => {
                    warn!("Cleanup task error: {}", e);
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cleanup_stats_default() {
        let stats = CleanupStats::default();
        assert_eq!(stats.nonces_removed, 0);
        assert_eq!(stats.challenges_removed, 0);
        assert_eq!(stats.oauth_states_removed, 0);
        assert_eq!(stats.duration_ms, 0);
    }
}
