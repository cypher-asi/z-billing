//! Issuing, redeeming and expiring email tokens (see [`crate::email_token`]).

use crate::{email_token::*, errors::*};
use tracing::debug;
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::column_families::{
    CF_EMAIL_TOKENS, CF_EMAIL_TOKENS_BY_ADDRESS, CF_PENDING_EMAIL_ATTACHMENTS,
};
use zid_storage::{traits::BatchExt, Storage};

use super::AuthMethodsService;

/// What to issue: purpose, recipient, identity and, for an attachment, the
/// password file to install once the address is verified.
pub(crate) struct TokenRequest<'a> {
    pub(crate) purpose: EmailTokenPurpose,
    pub(crate) email: &'a str,
    pub(crate) identity_id: Uuid,
    pub(crate) pending_opaque_record: Option<Vec<u8>>,
}

/// A token found valid by [`AuthMethodsService::redeemable_token`].
pub(crate) struct RedeemableToken {
    pub(crate) hash: [u8; 32],
    pub(crate) record: EmailToken,
}

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Issue a token, replacing any earlier one for the same purpose,
    /// identity and address. `None` while the resend cooldown runs.
    pub(crate) async fn issue_email_token(
        &self,
        request: TokenRequest<'_>,
    ) -> Result<Option<IssuedEmailToken>> {
        let now = current_timestamp();
        let active_key = active_token_key(request.purpose, request.identity_id, request.email);
        let previous: Option<ActiveEmailToken> = self
            .storage
            .get(CF_EMAIL_TOKENS_BY_ADDRESS, &active_key)
            .await?;
        if let Some(previous) = &previous {
            if now < previous.issued_at + EMAIL_TOKEN_COOLDOWN_SECS {
                debug!(purpose = request.purpose.as_str(), "Email token cooldown");
                return Ok(None);
            }
        }

        let token = generate_token();
        let hash = token_hash(&token);
        let expires_at = now + request.purpose.ttl_secs();
        let record = EmailToken {
            purpose: request.purpose,
            email: request.email.to_string(),
            identity_id: request.identity_id,
            created_at: now,
            expires_at,
            consumed: false,
            pending_opaque_record: request.pending_opaque_record,
        };
        self.store_token(hash, &record).await?;
        let active = ActiveEmailToken {
            token_hash: hash,
            issued_at: now,
        };
        self.storage
            .put(CF_EMAIL_TOKENS_BY_ADDRESS, &active_key, &active)
            .await?;
        if let Some(previous) = previous {
            let (purpose, identity_id) = (request.purpose, request.identity_id);
            self.forget_token(purpose, identity_id, previous.token_hash)
                .await?;
        }
        Ok(Some(IssuedEmailToken {
            purpose: request.purpose,
            email: request.email.to_string(),
            token,
            expires_at,
        }))
    }

    /// Store a token record; an attach token is first indexed under its
    /// identity, so a reset never misses one that exists.
    async fn store_token(&self, token_hash: [u8; 32], record: &EmailToken) -> Result<()> {
        if record.purpose == EmailTokenPurpose::AttachEmail {
            let pending = PendingEmailAttachment {
                token_hash,
                expires_at: record.expires_at,
            };
            let key = (record.identity_id, token_hash);
            self.storage
                .put(CF_PENDING_EMAIL_ATTACHMENTS, &key, &pending)
                .await?;
        }
        self.storage
            .put(CF_EMAIL_TOKENS, &token_hash, record)
            .await?;
        Ok(())
    }

    /// Delete a token replaced by a newer one for the same request.
    async fn forget_token(
        &self,
        purpose: EmailTokenPurpose,
        identity_id: Uuid,
        token_hash: [u8; 32],
    ) -> Result<()> {
        self.storage.delete(CF_EMAIL_TOKENS, &token_hash).await?;
        if purpose == EmailTokenPurpose::AttachEmail {
            let key = (identity_id, token_hash);
            self.storage
                .delete(CF_PENDING_EMAIL_ATTACHMENTS, &key)
                .await?;
        }
        Ok(())
    }

    /// Delete every unredeemed attach-email token of the identity, in one
    /// batch. Run on a password reset or change: an address someone added
    /// while holding a session then never attaches. Returns how many.
    pub async fn revoke_pending_email_attachments(&self, identity_id: Uuid) -> Result<usize> {
        let rows: Vec<(Vec<u8>, PendingEmailAttachment)> = self
            .storage
            .get_by_prefix(CF_PENDING_EMAIL_ATTACHMENTS, &identity_id)
            .await?;
        if rows.is_empty() {
            return Ok(0);
        }
        let mut batch = self.storage.batch();
        for (key, pending) in &rows {
            batch.delete(CF_EMAIL_TOKENS, &pending.token_hash)?;
            batch.delete_raw(CF_PENDING_EMAIL_ATTACHMENTS, key.clone())?;
        }
        batch.commit().await?;
        debug!(identity_id = %identity_id, count = rows.len(), "Pending email attachments revoked");
        Ok(rows.len())
    }

    /// The record of `token` if it may be redeemed now for one of
    /// `purposes`; does not consume it.
    pub(crate) async fn redeemable_token(
        &self,
        token: &str,
        purposes: &[EmailTokenPurpose],
    ) -> Result<RedeemableToken> {
        let hash = token_hash(token);
        let record: EmailToken = self
            .storage
            .get(CF_EMAIL_TOKENS, &hash)
            .await?
            .ok_or(AuthMethodsError::InvalidEmailToken)?;
        let usable = purposes.contains(&record.purpose)
            && !record.consumed
            && current_timestamp() < record.expires_at;
        if !usable {
            return Err(AuthMethodsError::InvalidEmailToken);
        }
        let active_key = active_token_key(record.purpose, record.identity_id, &record.email);
        let active: Option<ActiveEmailToken> = self
            .storage
            .get(CF_EMAIL_TOKENS_BY_ADDRESS, &active_key)
            .await?;
        match active {
            Some(active) if active.token_hash == hash => Ok(RedeemableToken { hash, record }),
            _ => Err(AuthMethodsError::InvalidEmailToken),
        }
    }

    /// Mark the token used. Of racing redemptions exactly one succeeds; the
    /// others get [`AuthMethodsError::InvalidEmailToken`].
    pub(crate) async fn consume_email_token(&self, token: &RedeemableToken) -> Result<()> {
        let mut consumed = token.record.clone();
        consumed.consumed = true;
        let won = self
            .storage
            .compare_and_swap(CF_EMAIL_TOKENS, &token.hash, &token.record, &consumed)
            .await?;
        if !won {
            return Err(AuthMethodsError::InvalidEmailToken);
        }
        Ok(())
    }

    /// Remove expired token records and the latest-token entries past every
    /// token lifetime, in one batch. Returns how many records were removed.
    pub(crate) async fn cleanup_expired_email_tokens(&self, now: u64) -> Result<usize> {
        let mut batch = self.storage.batch();
        let mut removed = 0;
        let tokens: Vec<(Vec<u8>, EmailToken)> = self.storage.scan_all(CF_EMAIL_TOKENS).await?;
        for (key, record) in tokens {
            if record.expires_at <= now {
                batch.delete_raw(CF_EMAIL_TOKENS, key)?;
                removed += 1;
            }
        }
        let pending: Vec<(Vec<u8>, PendingEmailAttachment)> =
            self.storage.scan_all(CF_PENDING_EMAIL_ATTACHMENTS).await?;
        for (key, row) in pending {
            if row.expires_at <= now {
                batch.delete_raw(CF_PENDING_EMAIL_ATTACHMENTS, key)?;
                removed += 1;
            }
        }
        let max_ttl = VERIFY_TOKEN_TTL_SECS.max(RESET_TOKEN_TTL_SECS);
        let active: Vec<(Vec<u8>, ActiveEmailToken)> =
            self.storage.scan_all(CF_EMAIL_TOKENS_BY_ADDRESS).await?;
        for (key, entry) in active {
            if entry.issued_at + max_ttl <= now {
                batch.delete_raw(CF_EMAIL_TOKENS_BY_ADDRESS, key)?;
                removed += 1;
            }
        }
        if removed > 0 {
            batch.commit().await?;
        } else {
            batch.rollback();
        }
        Ok(removed)
    }
}
