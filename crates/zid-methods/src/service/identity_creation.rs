//! Identity creation service for managed identities.
//!
//! Email identity creation uses OPAQUE (2 round-trips) and completes when
//! the emailed sign-up link is opened.
//! OAuth creation runs from OAuth sign-in; wallet creation requires a signed
//! sign-up nonce (see `crate::wallet_auth`).

use crate::{
    email_token::{EmailToken, EmailTokenPurpose},
    errors::*,
    oauth::types::OAuthProfile,
    pending_sign_up::{PendingSignUp, PendingSignUpSecret, StartedEmailSignUp},
    types::*,
    wallet_auth::{ExpectedProof, VerifiedWallet, WalletNoncePurpose, WalletProof},
};
use tracing::info;
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::{
    CreateManagedIdentityParams, CreateManagedIdentityResult, IdentityCore, IdentityTier,
};
use zid_policy::PolicyEngine;
use zid_storage::Storage;

use super::credential_removal::oauth_method_type;
use super::email_tokens::TokenRequest;
use super::oauth::oauth_link_key;
use super::oauth_helpers::new_oauth_link;
use super::oauth_index::{oauth_index_entry, oauth_index_key};
use super::verification::stage_verification;
use super::wallet::new_wallet_credential;
use super::{
    AuthMethodsService, CF_AUTH_CREDENTIALS, CF_OAUTH_LINKS, CF_OAUTH_LINKS_BY_IDENTITY,
    CF_WALLET_CREDENTIALS, CF_WALLET_CREDENTIALS_BY_IDENTITY,
};
use crate::credentials::{CredentialRef, VerificationMethod};

use zid_storage::column_families::{
    CF_AUTH_LINKS, CF_AUTH_LINKS_BY_METHOD, CF_PRIMARY_AUTH_METHOD,
};
use zid_storage::{traits::BatchExt, Batch, StorageError};

/// Response from identity creation
#[derive(Debug, Clone)]
pub struct IdentityCreationResponse {
    /// Created identity ID
    pub identity_id: Uuid,
    /// Machine ID for authentication
    pub machine_id: Uuid,
    /// Namespace ID (same as identity_id)
    pub namespace_id: Uuid,
    /// Identity tier (always Managed for these creation methods)
    pub tier: IdentityTier,
    /// Warning message about upgrading
    pub warning: Option<String>,
}

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    // ========================================================================
    // Email Identity Creation (OPAQUE, 2 steps)
    // ========================================================================

    /// Step 1 — server evaluates the blinded registration request.
    ///
    /// Does not look the address up, so it answers the same whether or not
    /// the address is taken; nothing is claimed before the address is
    /// verified (see [`Self::start_email_sign_up`]).
    pub async fn create_identity_via_email_init(
        &self,
        request: EmailRegisterInitRequest,
    ) -> Result<EmailRegisterInitResponse> {
        let email_lower = normalize_email(&request.email);
        info!("OPAQUE registration init for email");
        self.opaque_register_init(&email_lower, &request.registration_request)
    }

    /// Step 2 — client sends the `RegistrationUpload`. Creates nothing yet;
    /// returns the email to send, chosen the same way for every caller, and
    /// the secret the client keeps to complete the sign-up.
    ///
    /// A free address gets a [`EmailTokenPurpose::CompleteSignUp`] link
    /// carrying the password file; opening it together with the secret
    /// creates the identity ([`Self::complete_email_sign_up`]). An address
    /// that already has an account gets an
    /// [`EmailTokenPurpose::AccountExists`] notice instead. The caller cannot
    /// tell the two apart, and nobody can claim an address whose mail they
    /// cannot read, nor hand its owner a link that sets their own password.
    /// No email while the address's cooldown or daily cap holds.
    pub async fn start_email_sign_up(
        &self,
        request: EmailRegisterFinishRequest,
    ) -> Result<StartedEmailSignUp> {
        let email = normalize_email(&request.email);
        let opaque_record = self.opaque_register_finish(&request.registration_upload)?;
        let pending_secret = PendingSignUpSecret::generate();
        let token = if self.email_is_claimed(&email).await? {
            info!("Sign-up for a claimed address; sending an account-exists notice");
            TokenRequest {
                purpose: EmailTokenPurpose::AccountExists,
                email: &email,
                identity_id: Uuid::nil(),
                pending_opaque_record: None,
            }
        } else {
            let pending = PendingSignUp {
                opaque_record,
                namespace_name: request.namespace_name,
                secret_hash: Some(pending_secret.hash()),
            };
            info!("Email sign-up started; waiting for the address to be verified");
            TokenRequest {
                purpose: EmailTokenPurpose::CompleteSignUp,
                email: &email,
                identity_id: Uuid::new_v4(),
                pending_opaque_record: Some(pending.encode()?),
            }
        };
        Ok(StartedEmailSignUp {
            email: self.issue_email_token(token).await?,
            pending_secret,
        })
    }

    /// The pending sign-up of a sign-up token, if `secret` is the one its
    /// starting client was given; checked before the token is consumed, so
    /// a link opened without it creates nothing and stays usable.
    pub(crate) fn unlock_pending_sign_up(
        record: &EmailToken,
        secret: Option<&str>,
    ) -> Result<PendingSignUp> {
        let pending = record
            .pending_opaque_record
            .as_deref()
            .ok_or(AuthMethodsError::InvalidEmailToken)?;
        PendingSignUp::decode(pending)?.unlocked_by(secret)
    }

    /// Create the identity of a redeemed sign-up link; returns its id.
    pub(crate) async fn complete_email_sign_up(
        &self,
        email: &str,
        pending: PendingSignUp,
    ) -> Result<Uuid> {
        let new_identity = NewEmailIdentity {
            email,
            opaque_record: pending.opaque_record,
            namespace_name: pending.namespace_name,
            verified: true,
        };
        Ok(self.commit_email_identity(new_identity).await?.identity_id)
    }

    /// An email identity as sign-ups made it before verification came
    /// first (unverified), for tests of what such legacy accounts may do.
    #[cfg(test)]
    pub(crate) async fn create_unverified_email_identity(
        &self,
        request: EmailRegisterFinishRequest,
    ) -> Result<IdentityCreationResponse> {
        let email = normalize_email(&request.email);
        let new_identity = NewEmailIdentity {
            email: &email,
            opaque_record: self.opaque_register_finish(&request.registration_upload)?,
            namespace_name: request.namespace_name,
            verified: false,
        };
        self.commit_email_identity(new_identity).await
    }

    /// Create an identity and its email credential in one transaction.
    ///
    /// The credential (`auth_credentials[email]`) and the method claim
    /// (`auth_links_by_method["email:.."]`) are inserts, the same keys every
    /// email path claims, so a taken or concurrently claimed address fails
    /// with [`AuthMethodsError::EmailUnavailable`] and writes nothing.
    async fn commit_email_identity(
        &self,
        new_identity: NewEmailIdentity<'_>,
    ) -> Result<IdentityCreationResponse> {
        let NewEmailIdentity {
            email,
            opaque_record,
            namespace_name,
            verified,
        } = new_identity;
        let (mut batch, created) = self.begin_managed_sign_up("email", namespace_name)?;
        let identity_id = created.identity.identity_id;
        let now = current_timestamp();
        let credential = EmailCredential {
            identity_id,
            email: email.to_string(),
            opaque_record,
            created_at: now,
            updated_at: now,
            email_verified: verified,
            verification_token: None,
        };
        batch.insert(CF_AUTH_CREDENTIALS, &email, &credential)?;
        let link = SignUpLink::primary(AuthMethodType::Email, email, verified);
        stage_auth_link(batch.as_mut(), identity_id, link)?;
        if verified {
            let method = CredentialRef::email(email);
            stage_verification(
                batch.as_mut(),
                identity_id,
                &method,
                VerificationMethod::EmailLink,
            )?;
        }
        commit_sign_up(batch, AuthMethodsError::EmailUnavailable).await?;

        info!(identity_id = %identity_id, "Email identity created");
        Ok(creation_response(&created))
    }

    // ========================================================================
    // OAuth Identity Creation
    // ========================================================================

    /// Create a new identity for a provider account with no link yet.
    ///
    /// Called by OAuth sign-in once the state, PKCE and token checks passed.
    pub async fn create_identity_via_oauth(
        &self,
        provider: OAuthProvider,
        profile: &OAuthProfile,
        namespace_name: Option<String>,
    ) -> Result<IdentityCreationResponse> {
        info!(provider = ?provider, "Creating identity via OAuth");

        let method_id = profile.provider_user_id.clone();
        let auth_method_type = oauth_method_type(provider);
        let method_key = format!("{}:{}", auth_method_type.as_str(), method_id);
        if self
            .storage
            .exists(CF_AUTH_LINKS_BY_METHOD, &method_key)
            .await?
        {
            return Err(AuthMethodsError::OAuthAccountLinkedElsewhere);
        }

        let method_type = format!("oauth:{}", provider.as_str());
        let (mut batch, created) = self.begin_managed_sign_up(&method_type, namespace_name)?;
        let identity_id = created.identity.identity_id;

        let link = new_oauth_link(provider, identity_id, profile.clone());
        batch.insert(CF_OAUTH_LINKS, &oauth_link_key(provider, &method_id), &link)?;
        batch.put(
            CF_OAUTH_LINKS_BY_IDENTITY,
            &oauth_index_key(identity_id, provider),
            &oauth_index_entry(&link),
        )?;
        let auth_link = SignUpLink::primary(auth_method_type, &method_id, true);
        stage_auth_link(batch.as_mut(), identity_id, auth_link)?;
        let method = CredentialRef::oauth(provider);
        stage_verification(
            batch.as_mut(),
            identity_id,
            &method,
            VerificationMethod::OAuth(provider),
        )?;
        // A concurrent sign-up for the same account fails here, writing nothing.
        commit_sign_up(batch, AuthMethodsError::OAuthAccountLinkedElsewhere).await?;

        info!(identity_id = %identity_id, provider = ?provider, "OAuth identity created");
        Ok(creation_response(&created))
    }

    // ========================================================================
    // Wallet Identity Creation
    // ========================================================================

    /// Create an identity owned by a wallet: `proof` must be a message signed
    /// over a sign-up nonce. Returns the new identity and the proven wallet.
    pub async fn sign_up_with_wallet(
        &self,
        proof: WalletProof,
        namespace_name: Option<String>,
    ) -> Result<(IdentityCreationResponse, VerifiedWallet)> {
        let expected = ExpectedProof {
            purpose: WalletNoncePurpose::SignUp,
            identity_id: None,
        };
        let wallet = self.verify_wallet_proof(&proof, expected).await?;
        self.ensure_wallet_unlinked(wallet.wallet_type, &wallet.address)
            .await?;
        info!("Creating wallet identity: {:?}", wallet.wallet_type);

        let method_type = format!("wallet:{}", wallet.wallet_type.as_str());
        let (mut batch, created) = self.begin_managed_sign_up(&method_type, namespace_name)?;
        let identity_id = created.identity.identity_id;

        let credential = new_wallet_credential(identity_id, &wallet);
        batch.insert(CF_WALLET_CREDENTIALS, &wallet.address, &credential)?;
        let identity_index_key = format!("{}:{}", identity_id, wallet.address);
        batch.put(CF_WALLET_CREDENTIALS_BY_IDENTITY, &identity_index_key, &())?;
        let auth_method_type = wallet.wallet_type.to_auth_method_type();
        let link = SignUpLink::primary(auth_method_type, &wallet.address, true);
        stage_auth_link(batch.as_mut(), identity_id, link)?;
        let method = CredentialRef::wallet(&wallet.address);
        stage_verification(
            batch.as_mut(),
            identity_id,
            &method,
            VerificationMethod::WalletSignature,
        )?;
        let linked = AuthMethodsError::Other("Wallet already linked to an identity".to_string());
        commit_sign_up(batch, linked).await?;
        info!("Wallet identity created: {}", identity_id);

        Ok((creation_response(&created), wallet))
    }

    // ========================================================================
    // Helpers
    // ========================================================================

    /// A new batch holding a staged managed identity for `method_type`.
    fn begin_managed_sign_up(
        &self,
        method_type: &str,
        namespace_name: Option<String>,
    ) -> Result<(Box<dyn Batch>, CreateManagedIdentityResult)> {
        let mut batch = self.storage.batch();
        let params = CreateManagedIdentityParams {
            method_type: method_type.to_string(),
            namespace_name,
        };
        let created = self
            .identity_core
            .stage_managed_identity(params, batch.as_mut())?;
        Ok((batch, created))
    }

    /// Number of email, OAuth and wallet sign-in methods of an identity.
    pub async fn get_auth_method_count(&self, identity_id: Uuid) -> Result<usize> {
        Ok(self.sign_in_methods(identity_id).await?.len())
    }
}

/// What [`AuthMethodsService::commit_email_identity`] creates.
struct NewEmailIdentity<'a> {
    email: &'a str,
    opaque_record: Vec<u8>,
    namespace_name: Option<String>,
    verified: bool,
}

/// Lowercased, trimmed email: the key of the credential and of its claim.
pub(crate) fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

fn creation_response(created: &CreateManagedIdentityResult) -> IdentityCreationResponse {
    IdentityCreationResponse {
        identity_id: created.identity.identity_id,
        machine_id: created.machine_id,
        namespace_id: created.namespace_id,
        tier: created.identity.tier,
        warning: Some(
            "Consider upgrading to self-sovereign identity for enhanced security".to_string(),
        ),
    }
}

/// The auth link a sign-up or attachment records for its method.
pub(crate) struct SignUpLink<'a> {
    pub(crate) method_type: AuthMethodType,
    pub(crate) method_id: &'a str,
    pub(crate) is_primary: bool,
    pub(crate) verified: bool,
}

impl<'a> SignUpLink<'a> {
    pub(crate) fn primary(method_type: AuthMethodType, method_id: &'a str, verified: bool) -> Self {
        Self {
            method_type,
            method_id,
            is_primary: true,
            verified,
        }
    }
}

/// Stage the link records of a method; the method claim
/// (`auth_links_by_method`) is an insert, so a taken method fails the batch.
pub(crate) fn stage_auth_link(
    batch: &mut dyn Batch,
    identity_id: Uuid,
    link: SignUpLink<'_>,
) -> Result<()> {
    let now = current_timestamp();
    let record = AuthLinkRecord {
        identity_id,
        method_type: link.method_type,
        method_id: link.method_id.to_string(),
        linked_at: now,
        is_primary: link.is_primary,
        verified: link.verified,
        last_used_at: Some(now),
    };
    let link_key = auth_link_key(identity_id, link.method_type);
    batch.put(CF_AUTH_LINKS, &link_key, &record)?;
    let method_key = format!("{}:{}", link.method_type.as_str(), link.method_id);
    batch.insert(CF_AUTH_LINKS_BY_METHOD, &method_key, &identity_id)?;
    if link.is_primary {
        batch.put(CF_PRIMARY_AUTH_METHOD, &identity_id, &link.method_type)?;
    }
    Ok(())
}

/// Key of an identity's link record for `method_type`.
pub(crate) fn auth_link_key(identity_id: Uuid, method_type: AuthMethodType) -> String {
    format!("{}:{:?}", identity_id, method_type)
}

/// Commit a sign-up batch; a taken claim becomes `conflict`.
pub(crate) async fn commit_sign_up(
    batch: Box<dyn Batch>,
    conflict: AuthMethodsError,
) -> Result<()> {
    match batch.commit().await {
        Ok(()) => Ok(()),
        Err(StorageError::AlreadyExists) => Err(conflict),
        Err(e) => Err(e.into()),
    }
}
