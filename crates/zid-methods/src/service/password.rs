//! Password reset (by emailed token) and change-password (authenticated),
//! both as OPAQUE re-registration: the server never sees a password.

use crate::{email_token::*, errors::*, types::*};
use tracing::info;
use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::Storage;

use super::email_tokens::TokenRequest;
use super::identity_creation::normalize_email;
use super::{AuthMethodsService, CF_AUTH_CREDENTIALS};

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

    /// Password reset step 2: use up the token and install the new password
    /// file. Proves control of the mailbox, so it also verifies the address.
    /// Unredeemed attach-email links of the identity stop working. Returns
    /// the identity, whose sessions the caller must revoke.
    pub async fn password_reset_finish(
        &self,
        token: &str,
        registration_upload: &[u8],
    ) -> Result<Uuid> {
        let token = self
            .redeemable_token(token, &[EmailTokenPurpose::ResetPassword])
            .await?;
        let opaque_record = self.opaque_register_finish(registration_upload)?;
        self.consume_email_token(&token).await?;
        let (email, identity_id) = (&token.record.email, token.record.identity_id);
        self.update_credential(email, identity_id, |credential| {
            credential.opaque_record = opaque_record.clone();
            credential.email_verified = true;
        })
        .await?;
        self.mark_email_link_verified(identity_id, email).await?;
        self.revoke_pending_email_attachments(identity_id).await?;
        // A new password makes earlier guesses moot; unlock the owner.
        self.clear_login_attempts(email, identity_id).await?;
        info!(identity_id = %identity_id, "Password reset");
        Ok(identity_id)
    }

    /// Change password step 1: OPAQUE login with the current password and
    /// registration of the new one. The address must belong to the caller.
    pub async fn change_password_init(
        &self,
        identity_id: Uuid,
        request: ChangePasswordInitRequest,
    ) -> Result<ChangePasswordInitResponse> {
        let email = normalize_email(&request.email);
        let credential: Option<EmailCredential> =
            self.storage.get(CF_AUTH_CREDENTIALS, &email).await?;
        if credential.map(|c| c.identity_id) != Some(identity_id) {
            return Err(AuthMethodsError::InvalidCredentials);
        }
        let login = self
            .email_login_init(EmailLoginInitRequest {
                email: email.clone(),
                credential_request: request.credential_request,
            })
            .await?;
        let registration = self.opaque_register_init(&email, &request.registration_request)?;
        Ok(ChangePasswordInitResponse {
            credential_response: login.credential_response,
            registration_response: registration.registration_response,
            login_state_id: login.login_state_id,
        })
    }

    /// Change password step 2: the login finalisation proves the current
    /// password, then the new password file replaces the old one and the
    /// identity's unredeemed attach-email links stop working. The caller
    /// must revoke the identity's sessions.
    pub async fn change_password_finish(
        &self,
        identity_id: Uuid,
        request: ChangePasswordFinishRequest,
    ) -> Result<()> {
        let opaque_record = self.opaque_register_finish(&request.registration_upload)?;
        let credential = self
            .finish_opaque_login(request.login_state_id, &request.credential_finalization)
            .await?;
        if credential.identity_id != identity_id {
            return Err(AuthMethodsError::InvalidCredentials);
        }
        self.update_credential(&credential.email, identity_id, |credential| {
            credential.opaque_record = opaque_record.clone();
        })
        .await
        .map_err(|e| match e {
            AuthMethodsError::InvalidEmailToken => AuthMethodsError::InvalidCredentials,
            e => e,
        })?;
        self.revoke_pending_email_attachments(identity_id).await?;
        info!(identity_id = %identity_id, "Password changed");
        Ok(())
    }
}
