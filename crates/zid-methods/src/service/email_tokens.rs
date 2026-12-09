//! Issuing, redeeming and expiring email tokens (see [`crate::email_token`]).

use crate::{email_token::*, errors::*};
use tracing::debug;
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::IdentityCore;
use zid_policy::{IpAdmission, IpLimit, IpLimiter, PolicyEngine, PolicyError};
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

/// Daily window of [`EMAIL_TOKEN_DAILY_CAP`].
const DAILY_EMAIL_LIMIT: IpLimit = IpLimit {
    max_requests: EMAIL_TOKEN_DAILY_CAP,
    window_secs: 24 * 60 * 60,
};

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
    /// identity and address. `None` while the resend cooldown runs, once the
    /// address's daily cap is reached, or when a racing request won.
    pub(crate) async fn issue_email_token(
        &self,
        request: TokenRequest<'_>,
    ) -> Result<Option<IssuedEmailToken>> {
        let now = current_timestamp();
        let (purpose, identity_id) = (request.purpose, request.identity_id);
        let active_key = active_token_key(purpose, identity_id, request.email);
        let previous: Option<ActiveEmailToken> = self
            .storage
            .get(CF_EMAIL_TOKENS_BY_ADDRESS, &active_key)
            .await?;
        if previous.as_ref().is_some_and(|p| in_cooldown(p, now)) {
            debug!(purpose = purpose.as_str(), "Email token cooldown");
            return Ok(None);
        }
        let token = generate_token();
        let hash = token_hash(&token);
        if !self.pace_address(purpose, request.email, hash, now).await? {
            debug!(purpose = purpose.as_str(), "Email token cooldown (address)");
            return Ok(None);
        }
        if !self.admit_daily_email(purpose, request.email, now).await? {
            return Ok(None);
        }
        let record = new_token_record(request, now);
        self.store_token(hash, &record).await?;
        let claimed = self
            .claim_active_slot(&active_key, previous.as_ref(), hash, now)
            .await?;
        if !claimed {
            debug!(purpose = purpose.as_str(), "Email token cooldown (raced)");
            self.forget_token(purpose, identity_id, hash).await?;
            return Ok(None);
        }
        if let Some(previous) = previous {
            self.forget_token(purpose, identity_id, previous.token_hash)
                .await?;
        }
        Ok(Some(IssuedEmailToken {
            purpose,
            email: record.email,
            token,
            expires_at: record.expires_at,
        }))
    }

    /// Point the latest-token slot at `token_hash`, only if it still holds
    /// `previous`: of racing requests exactly one claims it.
    async fn claim_active_slot(
        &self,
        active_key: &str,
        previous: Option<&ActiveEmailToken>,
        token_hash: [u8; 32],
        now: u64,
    ) -> Result<bool> {
        let active = ActiveEmailToken {
            token_hash,
            issued_at: now,
        };
        let key = active_key.to_string();
        Ok(self
            .storage
            .compare_and_swap_entry(CF_EMAIL_TOKENS_BY_ADDRESS, &key, previous, Some(&active))
            .await?)
    }

    /// Claim the address-wide cooldown slot of sign-up mail, whose tokens
    /// are keyed per attempt and so never meet each other's cooldown.
    /// `false` while the address's last sign-up email is in its cooldown or
    /// a racing request claimed the slot; always `true` for other purposes,
    /// whose latest-token slot is already per address.
    async fn pace_address(
        &self,
        purpose: EmailTokenPurpose,
        email: &str,
        token_hash: [u8; 32],
        now: u64,
    ) -> Result<bool> {
        if purpose != EmailTokenPurpose::CompleteSignUp {
            return Ok(true);
        }
        let key = address_pace_key(purpose, email);
        let previous: Option<ActiveEmailToken> =
            self.storage.get(CF_EMAIL_TOKENS_BY_ADDRESS, &key).await?;
        if previous.as_ref().is_some_and(|p| in_cooldown(p, now)) {
            return Ok(false);
        }
        self.claim_active_slot(&key, previous.as_ref(), token_hash, now)
            .await
    }

    /// Count one email of `purpose` to `email` against the daily cap;
    /// `false` once it is reached (or the counter stays contended). The
    /// windows are kept with the per-IP ones, keyed by purpose and address.
    async fn admit_daily_email(
        &self,
        purpose: EmailTokenPurpose,
        email: &str,
        now: u64,
    ) -> Result<bool> {
        let class = format!("email_daily:{}", purpose.as_str());
        let admission = IpLimiter::new(self.storage.as_ref())
            .admit(&class, email, DAILY_EMAIL_LIMIT, now)
            .await;
        match admission {
            Ok(IpAdmission::Allowed { .. }) => Ok(true),
            Ok(IpAdmission::Limited { .. }) | Err(PolicyError::RateLimitExceeded(_)) => {
                debug!(purpose = purpose.as_str(), "Daily email cap reached");
                Ok(false)
            }
            Err(e) => Err(AuthMethodsError::Policy(e)),
        }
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

/// Whether an email recorded by `active` is still in its resend cooldown.
fn in_cooldown(active: &ActiveEmailToken, now: u64) -> bool {
    now < active.issued_at + EMAIL_TOKEN_COOLDOWN_SECS
}

/// The stored record of a token issued at `now` for `request`.
fn new_token_record(request: TokenRequest<'_>, now: u64) -> EmailToken {
    EmailToken {
        purpose: request.purpose,
        email: request.email.to_string(),
        identity_id: request.identity_id,
        created_at: now,
        expires_at: now + request.purpose.ttl_secs(),
        consumed: false,
        pending_opaque_record: request.pending_opaque_record,
    }
}
