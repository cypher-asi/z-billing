//! Email verification, adding an email from settings, and the rule for
//! what an unverified account may do.
//!
//! Email sign-ups create their identity only when the emailed link is
//! opened, already verified. Unverified accounts are those made before
//! that: an identity whose sign-up email is not verified may
//! log in and use the account, but may not add credentials (email, wallet,
//! OAuth), enroll machines or upgrade until it is
//! ([`AuthMethodsService::ensure_email_verified`]). So someone who signs up
//! with another person's address cannot plant a second way into the account
//! before the owner reclaims it with a password reset.
//!
//! Adding an email from settings stores nothing usable until the address is
//! verified: the OPAQUE record waits inside the emailed token, and redeeming
//! the token claims the address in one insert-only transaction.

use crate::{email_token::*, errors::*, types::*};
use tracing::info;
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::column_families::{CF_AUTH_LINKS, CF_AUTH_LINKS_BY_METHOD};
use zid_storage::{traits::BatchExt, Storage};

use super::email_index::stage_attached_email;
use super::email_tokens::{RedeemableToken, TokenRequest};
use super::identity_creation::{
    auth_link_key, commit_sign_up, normalize_email, stage_auth_link, SignUpLink,
};
use super::verification::stage_verification;
use super::{AuthMethodsService, CF_AUTH_CREDENTIALS};
use crate::credentials::{CredentialRef, VerificationMethod};

/// Attempts at a contended compare-and-swap update of a credential.
const CREDENTIAL_UPDATE_ATTEMPTS: usize = 5;

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Fail with [`AuthMethodsError::EmailNotVerified`] while the identity's
    /// sign-up email is unverified. Identities without one always pass.
    pub async fn ensure_email_verified(&self, identity_id: Uuid) -> Result<()> {
        let link_key = auth_link_key(identity_id, AuthMethodType::Email);
        let link: Option<AuthLinkRecord> = self.storage.get(CF_AUTH_LINKS, &link_key).await?;
        match link {
            Some(link) if link.is_primary && !link.verified => {
                Err(AuthMethodsError::EmailNotVerified)
            }
            _ => Ok(()),
        }
    }

    /// The identity's email address and whether it is verified, if it has one.
    pub async fn email_status(&self, identity_id: Uuid) -> Result<Option<EmailStatus>> {
        let link_key = auth_link_key(identity_id, AuthMethodType::Email);
        let link: Option<AuthLinkRecord> = self.storage.get(CF_AUTH_LINKS, &link_key).await?;
        Ok(link.map(|link| EmailStatus {
            email: link.method_id,
            email_verified: link.verified,
        }))
    }

    /// Token for the verification email sent after an email sign-up.
    pub async fn start_email_verification(
        &self,
        identity_id: Uuid,
        email: &str,
    ) -> Result<Option<IssuedEmailToken>> {
        self.issue_email_token(TokenRequest {
            purpose: EmailTokenPurpose::VerifySignUp,
            email: &normalize_email(email),
            identity_id,
            pending_opaque_record: None,
        })
        .await
    }

    /// New verification token for an unverified address; `None` (and no
    /// email) for unknown or verified addresses and during the cooldown.
    pub async fn resend_email_verification(&self, email: &str) -> Result<Option<IssuedEmailToken>> {
        let email = normalize_email(email);
        let credential: Option<EmailCredential> =
            self.storage.get(CF_AUTH_CREDENTIALS, &email).await?;
        match credential {
            Some(credential) if !credential.email_verified => {
                self.start_email_verification(credential.identity_id, &email)
                    .await
            }
            _ => Ok(None),
        }
    }

    /// Redeem a verification token: verifies a sign-up address, attaches an
    /// address added from settings, or creates the identity of a pending
    /// email sign-up. A sign-up link needs `sign_up_secret`, the secret its
    /// starting client was given; without it nothing is created, the link
    /// is not used up, and the error is
    /// [`AuthMethodsError::SignUpStartedElsewhere`]. Other links ignore it.
    pub async fn verify_email(
        &self,
        token: &str,
        sign_up_secret: Option<&str>,
    ) -> Result<VerifiedEmail> {
        let purposes = [
            EmailTokenPurpose::VerifySignUp,
            EmailTokenPurpose::AttachEmail,
            EmailTokenPurpose::CompleteSignUp,
        ];
        let token = self.redeemable_token(token, &purposes).await?;
        let record = &token.record;
        let pending_sign_up = match record.purpose {
            EmailTokenPurpose::CompleteSignUp => {
                Some(Self::unlock_pending_sign_up(record, sign_up_secret)?)
            }
            _ => None,
        };
        self.consume_email_token(&token).await?;
        let identity_id = match (record.purpose, pending_sign_up) {
            (EmailTokenPurpose::AttachEmail, _) => {
                self.complete_email_attachment(&token).await?;
                record.identity_id
            }
            (_, Some(pending)) => self.complete_email_sign_up(&record.email, pending).await?,
            _ => self.verify_sign_up_address(record).await?,
        };
        info!(identity_id = %identity_id, "Email address verified");
        Ok(VerifiedEmail {
            identity_id,
            email: record.email.clone(),
        })
    }

    /// Mark the sign-up address of a legacy unverified account verified.
    async fn verify_sign_up_address(&self, record: &EmailToken) -> Result<Uuid> {
        let before = self
            .update_credential(&record.email, record.identity_id, |credential| {
                credential.email_verified = true;
            })
            .await?;
        self.mark_email_link_verified(record.identity_id, &record.email)
            .await?;
        if !before.email_verified {
            let method = CredentialRef::email(&record.email);
            self.record_verification(record.identity_id, &method, VerificationMethod::EmailLink)
                .await?;
        }
        Ok(record.identity_id)
    }

    /// Add an email from settings – step 1 (OPAQUE registration start).
    pub(super) async fn email_credential_register_init(
        &self,
        identity_id: Uuid,
        request: EmailRegisterInitRequest,
    ) -> Result<EmailRegisterInitResponse> {
        self.identity_core.get_identity(identity_id).await?;
        self.ensure_email_verified(identity_id).await?;
        let email = normalize_email(&request.email);
        self.opaque_register_init(&email, &request.registration_request)
    }

    /// Add an email from settings – step 2: keep the password file inside a
    /// verification token. Answers the same whether or not the address is
    /// taken; a taken address gets no email.
    pub(super) async fn email_credential_register_finish(
        &self,
        identity_id: Uuid,
        request: EmailRegisterFinishRequest,
    ) -> Result<Option<IssuedEmailToken>> {
        self.identity_core.get_identity(identity_id).await?;
        self.ensure_email_verified(identity_id).await?;
        let email = normalize_email(&request.email);
        let opaque_record = self.opaque_register_finish(&request.registration_upload)?;
        if self.email_is_claimed(&email).await? {
            info!(identity_id = %identity_id, "Address already claimed; no verification email");
            return Ok(None);
        }
        self.issue_email_token(TokenRequest {
            purpose: EmailTokenPurpose::AttachEmail,
            email: &email,
            identity_id,
            pending_opaque_record: Some(opaque_record),
        })
        .await
    }

    /// Whether an identity holds `email` (credential or method claim).
    pub(crate) async fn email_is_claimed(&self, email: &str) -> Result<bool> {
        let method_key = format!("{}:{}", AuthMethodType::Email.as_str(), email);
        Ok(self.storage.exists(CF_AUTH_CREDENTIALS, &email).await?
            || self
                .storage
                .exists(CF_AUTH_LINKS_BY_METHOD, &method_key)
                .await?)
    }

    /// Claim the address of a redeemed attach token for its identity.
    async fn complete_email_attachment(&self, token: &RedeemableToken) -> Result<()> {
        let record = &token.record;
        let identity_id = record.identity_id;
        self.identity_core.get_identity(identity_id).await?;
        let opaque_record = record
            .pending_opaque_record
            .clone()
            .ok_or(AuthMethodsError::InvalidEmailToken)?;
        let now = current_timestamp();
        let credential = EmailCredential {
            identity_id,
            email: record.email.clone(),
            opaque_record,
            created_at: now,
            updated_at: now,
            email_verified: true,
            verification_token: None,
        };
        let mut batch = self.storage.batch();
        batch.insert(CF_AUTH_CREDENTIALS, &record.email, &credential)?;
        stage_attached_email(batch.as_mut(), identity_id, &record.email)?;
        let link_key = auth_link_key(identity_id, AuthMethodType::Email);
        if self.storage.exists(CF_AUTH_LINKS, &link_key).await? {
            // The identity keeps its first email link; this address is
            // claimed through the method index alone.
            let method_key = format!("{}:{}", AuthMethodType::Email.as_str(), record.email);
            batch.insert(CF_AUTH_LINKS_BY_METHOD, &method_key, &identity_id)?;
        } else {
            let link = SignUpLink {
                method_type: AuthMethodType::Email,
                method_id: &record.email,
                is_primary: false,
                verified: true,
            };
            stage_auth_link(batch.as_mut(), identity_id, link)?;
        }
        let method = CredentialRef::email(&record.email);
        stage_verification(
            batch.as_mut(),
            identity_id,
            &method,
            VerificationMethod::EmailLink,
        )?;
        commit_sign_up(batch, AuthMethodsError::EmailUnavailable).await?;
        info!(identity_id = %identity_id, "Email credential attached");
        Ok(())
    }

    /// Set the identity's email link verified if it is for `email`.
    pub(crate) async fn mark_email_link_verified(
        &self,
        identity_id: Uuid,
        email: &str,
    ) -> Result<()> {
        let link_key = auth_link_key(identity_id, AuthMethodType::Email);
        let link: Option<AuthLinkRecord> = self.storage.get(CF_AUTH_LINKS, &link_key).await?;
        if let Some(mut link) = link {
            if link.method_id == email && !link.verified {
                link.verified = true;
                self.storage.put(CF_AUTH_LINKS, &link_key, &link).await?;
            }
        }
        Ok(())
    }

    /// Apply `change` to the credential of `email`, which must belong to
    /// `identity_id`, and return the credential as it was before. Compare-
    /// and-swap, so a concurrent password change or verification is never
    /// overwritten with stale fields.
    pub(crate) async fn update_credential(
        &self,
        email: &str,
        identity_id: Uuid,
        change: impl Fn(&mut EmailCredential),
    ) -> Result<EmailCredential> {
        let key = email.to_string();
        for _ in 0..CREDENTIAL_UPDATE_ATTEMPTS {
            let current: EmailCredential = self
                .storage
                .get(CF_AUTH_CREDENTIALS, &key)
                .await?
                .ok_or(AuthMethodsError::InvalidEmailToken)?;
            if current.identity_id != identity_id {
                return Err(AuthMethodsError::InvalidEmailToken);
            }
            let mut updated = current.clone();
            change(&mut updated);
            updated.updated_at = current_timestamp();
            let swapped = self
                .storage
                .compare_and_swap(CF_AUTH_CREDENTIALS, &key, &current, &updated)
                .await?;
            if swapped {
                return Ok(current);
            }
        }
        Err(AuthMethodsError::Other(
            "email credential is being updated concurrently; try again".to_string(),
        ))
    }
}
