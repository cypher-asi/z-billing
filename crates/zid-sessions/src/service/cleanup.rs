//! Removal of expired sessions (and their service records), refresh tokens,
//! authorization codes and signing keys.
//!
//! Called from a cron job with a deadline: each family is swept page by page
//! and work left when the deadline passes is picked up by the next run.

use crate::{errors::*, types::*, EventPublisher};
use serde::Serialize;
use std::time::Instant;
use zid_identity_core::IdentityCore;
use zid_storage::column_families::*;
use zid_storage::sweep::{key_bytes, sweep, ExtraDeletion};
use zid_storage::Storage;

use super::{index_keys, SessionService};

/// What one [`SessionService::cleanup_expired`] run removed.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SessionCleanupStats {
    /// Sessions removed (with their `sessions_by_identity` rows).
    pub sessions_removed: usize,
    /// Refresh tokens removed (with their `refresh_tokens_by_family` rows).
    pub refresh_tokens_removed: usize,
    /// Signing key rows removed.
    pub signing_keys_removed: usize,
    /// Expired OAuth authorization codes removed.
    pub authorization_codes_removed: usize,
    /// Service session records removed with their expired sessions.
    pub service_sessions_removed: usize,
    /// `false` when the deadline stopped the run before every family was done.
    pub complete: bool,
}

impl<S: Storage, I: IdentityCore, E: EventPublisher> SessionService<S, I, E> {
    /// Remove sessions and refresh tokens expired at `now`, revoked refresh
    /// tokens older than `revoked_token_retention_secs`, and signing keys no
    /// longer valid at `now`, stopping at `deadline`.
    pub async fn cleanup_expired(
        &self,
        now: u64,
        deadline: Instant,
        revoked_token_retention_secs: u64,
    ) -> Result<SessionCleanupStats> {
        let sessions = sweep(&*self.storage, CF_SESSIONS, deadline, |_, session| {
            expired_session_rows(session, now)
        })
        .await?;
        let tokens = sweep(&*self.storage, CF_REFRESH_TOKENS, deadline, |_, record| {
            removable_token_rows(record, now, revoked_token_retention_secs)
        })
        .await?;
        let codes = sweep(
            &*self.storage,
            CF_OAUTH_AUTHORIZATION_CODES,
            deadline,
            |_, record: &AuthorizationCodeRecord| (record.expires_at <= now).then(Vec::new),
        )
        .await?;
        let service_sessions = sweep(
            &*self.storage,
            CF_SERVICE_SESSIONS,
            deadline,
            |_, record: &ServiceSessionRecord| (record.expires_at <= now).then(Vec::new),
        )
        .await?;

        let keys_done = Instant::now() < deadline;
        let signing_keys_removed = if keys_done {
            self.remove_invalid_signing_keys(now).await?
        } else {
            0
        };

        let stats = SessionCleanupStats {
            sessions_removed: sessions.removed,
            refresh_tokens_removed: tokens.removed,
            signing_keys_removed,
            authorization_codes_removed: codes.removed,
            service_sessions_removed: service_sessions.removed,
            complete: sessions.complete
                && tokens.complete
                && codes.complete
                && service_sessions.complete
                && keys_done,
        };
        tracing::info!(?stats, "Session cleanup finished");
        Ok(stats)
    }

    /// Delete every stored key that is neither current nor valid at `now`;
    /// returns the number of rows deleted.
    async fn remove_invalid_signing_keys(&self, now: u64) -> Result<usize> {
        self.reload_key_ring().await?;
        let removable = self
            .key_ring
            .read()
            .await
            .removable_storage_keys(now, self.key_grace_secs());
        if removable.is_empty() {
            return Ok(0);
        }
        let mut batch = self.storage.batch();
        for storage_key in &removable {
            batch.delete_raw(CF_SIGNING_KEYS, storage_key.clone())?;
        }
        batch.commit().await?;
        self.reload_key_ring().await?;
        Ok(removable.len())
    }
}

/// Index rows to delete with an expired session; `None` keeps the session.
fn expired_session_rows(session: &Session, now: u64) -> Option<Vec<ExtraDeletion>> {
    if session.expires_at > now {
        return None;
    }
    let index_key = index_keys::session_index_key(session.identity_id, session.session_id);
    index_row(CF_SESSIONS_BY_IDENTITY, &index_key)
}

/// Index rows to delete with a removable refresh token. Revoked tokens are
/// kept for the retention period so a replayed token is still recognised
/// as reuse instead of as unknown.
fn removable_token_rows(
    record: &RefreshTokenRecord,
    now: u64,
    revoked_token_retention_secs: u64,
) -> Option<Vec<ExtraDeletion>> {
    let expired = record.expires_at <= now;
    let revoked_long_ago = record.revoked
        && record
            .revoked_at
            .unwrap_or(record.created_at)
            .saturating_add(revoked_token_retention_secs)
            <= now;
    if !expired && !revoked_long_ago {
        return None;
    }
    let index_key = index_keys::family_index_key(record.token_family_id, record.generation);
    index_row(CF_REFRESH_TOKENS_BY_FAMILY, &index_key)
}

/// The index row as an extra deletion. If its key cannot be serialized the
/// main row is kept too (`None`), so no index row is left orphaned.
fn index_row(cf: &'static str, index_key: &[u8]) -> Option<Vec<ExtraDeletion>> {
    match key_bytes(&index_key) {
        Ok(bytes) => Some(vec![(cf, bytes)]),
        Err(error) => {
            tracing::warn!(cf, %error, "Skipping row whose index key does not serialize");
            None
        }
    }
}
