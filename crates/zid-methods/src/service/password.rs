//! Password reset (by emailed token) and change-password (authenticated),
//! both as OPAQUE re-registration: the server never sees a password.
//!
//! Finishing either is two calls: `*_prepare` checks the proof (token or
//! current password) and builds the new password file without writing
//! anything; [`AuthMethodsService::apply_password_update`] writes it. The
//! caller revokes the identity's sessions between the two, so a failure at
//! any step never leaves the new password installed with old sessions
//! alive: either nothing changed, or the sessions are already gone.

use crate::{email_token::*, errors::*, types::*};
use tracing::info;
use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::Storage;

use super::email_tokens::{RedeemableToken, TokenRequest};
use super::identity_creation::normalize_email;
use super::{AuthMethodsService, CF_AUTH_CREDENTIALS};
use crate::credentials::{CredentialRef, VerificationMethod};

/// A password reset or change whose proof passed, with the new password
/// file ready; nothing is written until
/// [`AuthMethodsService::apply_password_update`].
pub struct PasswordUpdate {
    identity_id: Uuid,
    email: String,
    opaque_record: Vec<u8>,
    /// The reset token to use up; `None` for a change.
    reset_token: Option<RedeemableToken>,
}

impl PasswordUpdate {
    /// The identity whose sessions the caller must revoke before applying.
    pub fn identity_id(&self) -> Uuid {
        self.identity_id
    }
}

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Token for a password-reset email; `None` (and no email) for unknown
    /// addresses and during the cooldown. Callers answer the same either way.
    pub async fn request_password_reset(&self, email: &str) -> Result<Option<IssuedEmailToken>> {
        let email = normalize_email(email);
        let credential: Option<EmailCredential> =
            self.storage.get(CF_AUTH_CREDENTIALS, &email).await?;
        let Some(credential) = credential else {
            return Ok(None);
        };
        self.issue_email_token(TokenRequest {
            purpose: EmailTokenPurpose::ResetPassword,
            email: &email,
            identity_id: credential.identity_id,
            pending_opaque_record: None,
        })
        .await
    }

    /// Password reset step 1: OPAQUE registration start for the token's
    /// address. Checks the token without using it up.
    pub async fn password_reset_init(
        &self,
        token: &str,
        registration_request: &[u8],
    ) -> Result<EmailRegisterInitResponse> {
        let token = self
            .redeemable_token(token, &[EmailTokenPurpose::ResetPassword])
            .await?;
        self.opaque_register_init(&token.record.email, registration_request)
    }

    /// Password reset step 2: check the token and build the new password
    /// file. Writes nothing; see [`Self::apply_password_update`].
    pub async fn password_reset_prepare(
        &self,
        token: &str,
        registration_upload: &[u8],
    ) -> Result<PasswordUpdate> {
        let token = self
            .redeemable_token(token, &[EmailTokenPurpose::ResetPassword])
            .await?;
        let opaque_record = self.opaque_register_finish(registration_upload)?;
        Ok(PasswordUpdate {
            identity_id: token.record.identity_id,
            email: token.record.email.clone(),
            opaque_record,
            reset_token: Some(token),
        })
    }

    /// Change password step 1: OPAQUE login with the current password and
    /// registration of the new one. The address must belong to the caller;
    /// the login is counted from the client IP bucket of `ip_address`.
    pub async fn change_password_init(
        &self,
        identity_id: Uuid,
        request: ChangePasswordInitRequest,
        ip_address: &str,
    ) -> Result<ChangePasswordInitResponse> {
        let email = normalize_email(&request.email);
        let credential: Option<EmailCredential> =
            self.storage.get(CF_AUTH_CREDENTIALS, &email).await?;
        if credential.map(|c| c.identity_id) != Some(identity_id) {
            return Err(AuthMethodsError::InvalidCredentials);
        }
        let login_request = EmailLoginInitRequest {
            email: email.clone(),
            credential_request: request.credential_request,
        };
        let login = self.email_login_init(login_request, ip_address).await?;
        let registration = self.opaque_register_init(&email, &request.registration_request)?;
        Ok(ChangePasswordInitResponse {
            credential_response: login.credential_response,
            registration_response: registration.registration_response,
            login_state_id: login.login_state_id,
        })
    }

    /// Change password step 2: the login finalisation proves the current
    /// password and the new password file is built. Uses up the login;
    /// writes nothing else (see [`Self::apply_password_update`]).
    pub async fn change_password_prepare(
        &self,
        identity_id: Uuid,
        request: ChangePasswordFinishRequest,
    ) -> Result<PasswordUpdate> {
        let opaque_record = self.opaque_register_finish(&request.registration_upload)?;
        let credential = self
            .finish_opaque_login(request.login_state_id, &request.credential_finalization)
            .await?;
        if credential.identity_id != identity_id {
            return Err(AuthMethodsError::InvalidCredentials);
        }
        Ok(PasswordUpdate {
            identity_id,
            email: credential.email,
            opaque_record,
            reset_token: None,
        })
    }

    /// Install a prepared password file. Call only after revoking the
    /// identity's sessions. A reset uses up its token (of racing resets one
    /// wins), verifies the address and clears the login attempts of the
    /// client IP bucket of `ip_address`. Either way the identity's
    /// unredeemed attach-email links stop working.
    pub async fn apply_password_update(
        &self,
        update: PasswordUpdate,
        ip_address: &str,
    ) -> Result<()> {
        let PasswordUpdate {
            identity_id,
            email,
            opaque_record,
            reset_token,
        } = update;
        let is_reset = reset_token.is_some();
        if let Some(token) = &reset_token {
            self.consume_email_token(token).await?;
        }
        let before = self
            .update_credential(&email, identity_id, |credential| {
                credential.opaque_record = opaque_record.clone();
                credential.email_verified |= is_reset;
            })
            .await
            .map_err(|e| match e {
                AuthMethodsError::InvalidEmailToken if !is_reset => {
                    AuthMethodsError::InvalidCredentials
                }
                e => e,
            })?;
        if is_reset {
            self.mark_reset_address_verified(identity_id, &email, before.email_verified)
                .await?;
        }
        self.revoke_pending_email_attachments(identity_id).await?;
        if is_reset {
            // A new password makes earlier guesses moot; unlock the owner.
            let client = zid_policy::client_bucket(ip_address);
            self.clear_login_attempts(&email, identity_id, &client)
                .await?;
        }
        info!(identity_id = %identity_id, reset = is_reset, "Password replaced");
        Ok(())
    }

    /// A completed reset proves the address: verify its link and, when it
    /// was unverified, record the proof (an address verified before keeps
    /// its earlier proof).
    async fn mark_reset_address_verified(
        &self,
        identity_id: Uuid,
        email: &str,
        was_verified: bool,
    ) -> Result<()> {
        self.mark_email_link_verified(identity_id, email).await?;
        if was_verified {
            return Ok(());
        }
        let method = CredentialRef::email(email);
        self.record_verification(identity_id, &method, VerificationMethod::EmailLink)
            .await
    }
}
