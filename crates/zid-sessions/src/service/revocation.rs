//! Revocation of sessions and refresh-token families.
//!
//! A revoked session is the authoritative cut-off: introspection rejects
//! every access token of a revoked session and refresh rejects every refresh
//! token of one, including tokens minted after the revocation. Revoking a
//! token family additionally marks each of its refresh tokens revoked and used.
//!
//! Index layouts are described in [`super::index_keys`].

use crate::{errors::*, types::*, EventPublisher};
use tracing::{info, warn};
use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_storage::{column_families::*, Storage};

use super::{index_keys, SessionService};

/// Attempts to revoke one refresh token record against concurrent writers.
const REVOKE_TOKEN_ATTEMPTS: usize = 5;
const REUSE_REASON: &str = "Refresh token reuse detected";

impl<S: Storage, I: IdentityCore, E: EventPublisher> SessionService<S, I, E> {
    /// Revoke a session at the user's request.
    pub(crate) async fn revoke_session_internal(&self, session_id: Uuid) -> Result<()> {
        self.revoke_session_with_reason(session_id, "Session revoked by user")
            .await
            .map(|_| ())
    }

    /// Mark a session revoked and publish the event; `false` (and no write)
    /// if it was already revoked.
    async fn revoke_session_with_reason(&self, session_id: Uuid, reason: &str) -> Result<bool> {
        let mut session = self.get_session_internal(session_id).await?;
        if session.revoked {
            return Ok(false);
        }
        session.revoked = true;
        session.revoked_at = Some(current_timestamp());
        session.revoked_reason = Some(reason.to_owned());
        self.storage
            .put(CF_SESSIONS, session_id.as_bytes(), &session)
            .await?;

        self.event_publisher
            .publish_revocation_event(RevocationEvent {
                event_type: RevocationEventType::SessionRevoked,
                identity_id: session.identity_id,
                session_id: Some(session_id),
                machine_id: Some(session.machine_id),
                token_family_id: Some(session.token_family_id),
                timestamp: current_timestamp(),
                reason: Some(reason.to_owned()),
            })
            .await?;
        Ok(true)
    }

    /// Revoke every session of an identity.
    ///
    /// Tries every session even if one fails, then fails if any did, so the
    /// caller never reports success while a session is still live.
    pub(crate) async fn revoke_all_sessions_internal(&self, identity_id: Uuid) -> Result<()> {
        let index: Vec<(Vec<u8>, Vec<u8>)> = self
            .storage
            .get_by_prefix(
                CF_SESSIONS_BY_IDENTITY,
                &index_keys::session_index_prefix(identity_id),
            )
            .await?;

        let (mut revoked, mut failed) = (0usize, 0usize);
        for (stored_key, _) in &index {
            let Some(session_id) = index_keys::session_id_from_index_key(stored_key) else {
                warn!(%identity_id, "Malformed sessions_by_identity key");
                failed += 1;
                continue;
            };
            match self
                .revoke_session_with_reason(session_id, "All sessions revoked")
                .await
            {
                Ok(newly_revoked) => revoked += usize::from(newly_revoked),
                Err(e) => {
                    warn!(%identity_id, %session_id, error = %e, "Failed to revoke session");
                    failed += 1;
                }
            }
        }
        info!(%identity_id, revoked, failed, total = index.len(), "Revoked all sessions");
        if failed > 0 {
            return Err(SessionError::Other(format!(
                "failed to revoke {failed} of {} sessions for identity {identity_id}",
                index.len()
            )));
        }

        self.publish_all_sessions_revoked(identity_id, revoked)
            .await
    }

    async fn publish_all_sessions_revoked(&self, identity_id: Uuid, revoked: usize) -> Result<()> {
        self.event_publisher
            .publish_revocation_event(RevocationEvent {
                event_type: RevocationEventType::AllSessionsRevoked,
                identity_id,
                session_id: None,
                machine_id: None,
                token_family_id: None,
                timestamp: current_timestamp(),
                reason: Some(format!("All sessions revoked ({revoked} sessions)")),
            })
            .await?;
        Ok(())
    }

    /// Revoke every refresh token in a token family.
    pub(crate) async fn revoke_token_family_internal(&self, token_family_id: Uuid) -> Result<()> {
        let revoked = self
            .revoke_family_tokens(token_family_id, "Token family revoked")
            .await?;
        self.event_publisher
            .publish_revocation_event(RevocationEvent {
                event_type: RevocationEventType::TokenFamilyRevoked,
                identity_id: Uuid::nil(),
                session_id: None,
                machine_id: None,
                token_family_id: Some(token_family_id),
                timestamp: current_timestamp(),
                reason: Some(format!("Token family revoked ({revoked} tokens)")),
            })
            .await?;
        Ok(())
    }

    /// Mark every token of the family revoked and used; returns how many
    /// records this call changed. Fails if any token could not be revoked.
    async fn revoke_family_tokens(&self, token_family_id: Uuid, reason: &str) -> Result<usize> {
        let index: Vec<(Vec<u8>, [u8; 32])> = self
            .storage
            .get_by_prefix(
                CF_REFRESH_TOKENS_BY_FAMILY,
                &index_keys::family_index_prefix(token_family_id),
            )
            .await?;

        let mut revoked = 0usize;
        for (_, token_hash) in &index {
            if self.revoke_refresh_token(token_hash, reason).await? {
                revoked += 1;
            }
        }
        info!(%token_family_id, revoked, total = index.len(), "Revoked token family");
        Ok(revoked)
    }

    /// Mark one refresh token revoked and used with a conditional update, so
    /// a concurrent refresh cannot overwrite the revocation. `false` if it
    /// was already revoked or no longer exists.
    async fn revoke_refresh_token(&self, token_hash: &[u8; 32], reason: &str) -> Result<bool> {
        for _ in 0..REVOKE_TOKEN_ATTEMPTS {
            let current = match self.get_refresh_token_record(token_hash).await {
                Ok(record) => record,
                Err(SessionError::RefreshTokenNotFound) => return Ok(false),
                Err(e) => return Err(e),
            };
            if current.revoked {
                return Ok(false);
            }
            let now = current_timestamp();
            let mut revoked = current.clone();
            revoked.used = true;
            revoked.used_at = current.used_at.or(Some(now));
            revoked.revoked = true;
            revoked.revoked_at = Some(now);
            revoked.revoked_reason = Some(reason.to_owned());
            if self.swap_refresh_token_record(&current, &revoked).await? {
                return Ok(true);
            }
        }
        Err(SessionError::Other(format!(
            "refresh token kept changing; not revoked after {REVOKE_TOKEN_ATTEMPTS} attempts"
        )))
    }

    /// A used refresh token was presented again: someone holds a copy.
    ///
    /// Revokes the session and the whole token family so neither the
    /// presenter nor whoever refreshed first keeps a working token.
    pub(super) async fn handle_token_reuse(
        &self,
        token_record: &RefreshTokenRecord,
    ) -> Result<SessionTokens> {
        warn!(
            session_id = %token_record.session_id,
            token_family_id = %token_record.token_family_id,
            generation = token_record.generation,
            "Refresh token reuse detected"
        );
        let session_id = token_record.session_id;
        let identity_id = self.get_session_internal(session_id).await?.identity_id;
        self.revoke_session_with_reason(session_id, REUSE_REASON)
            .await?;
        self.revoke_family_tokens(token_record.token_family_id, REUSE_REASON)
            .await?;
        self.publish_reuse_event(token_record, identity_id).await?;

        Err(SessionError::RefreshTokenReuse {
            token_family_id: token_record.token_family_id,
            generation: token_record.generation,
        })
    }

    async fn publish_reuse_event(
        &self,
        token_record: &RefreshTokenRecord,
        identity_id: Uuid,
    ) -> Result<()> {
        self.event_publisher
            .publish_revocation_event(RevocationEvent {
                event_type: RevocationEventType::TokenFamilyRevoked,
                identity_id,
                session_id: Some(token_record.session_id),
                machine_id: Some(token_record.machine_id),
                token_family_id: Some(token_record.token_family_id),
                timestamp: current_timestamp(),
                reason: Some(REUSE_REASON.to_owned()),
            })
            .await?;
        Ok(())
    }
}
