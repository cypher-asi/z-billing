//! Identity creation service for managed identities.
//!
//! Email identity creation uses OPAQUE (2 round-trips).
//! OAuth creation runs from OAuth sign-in; wallet creation requires a signed
//! sign-up nonce (see `crate::wallet_auth`).

use crate::{
    errors::*,
    oauth::types::OAuthProfile,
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

use super::oauth::oauth_link_key;
use super::oauth_helpers::new_oauth_link;
use super::wallet::new_wallet_credential;
use super::{
    AuthMethodsService, CF_AUTH_CREDENTIALS, CF_OAUTH_LINKS, CF_OAUTH_LINKS_BY_IDENTITY,
    CF_WALLET_CREDENTIALS, CF_WALLET_CREDENTIALS_BY_IDENTITY,
};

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
    I: IdentityCore + 'static,
    P: PolicyEngine + 'static,
    S: Storage + 'static,
{
    // ========================================================================
    // Email Identity Creation (OPAQUE, 2 steps)
    // ========================================================================

    /// Step 1 — server evaluates the blinded registration request.
    ///
    /// Does not look the address up, so it answers the same whether or not
    /// the address is taken; the claim happens atomically in step 2.
    pub async fn create_identity_via_email_init(
        &self,
        request: EmailRegisterInitRequest,
    ) -> Result<EmailRegisterInitResponse> {
        let email_lower = normalize_email(&request.email);
        info!("OPAQUE registration init for email");
        self.opaque_register_init(&email_lower, &request.registration_request)
    }

    /// Step 2 — client sends the `RegistrationUpload`; server creates
    /// the identity and its email credential in one transaction.
    ///
    /// The credential (`auth_credentials[email]`) and the method claim
    /// (`auth_links_by_method["email:.."]`) are inserts, the same keys every
    /// email path claims, so a taken or concurrently claimed address fails
    /// with [`AuthMethodsError::EmailUnavailable`] and writes nothing.
    pub async fn create_identity_via_email_finish(
        &self,
        request: EmailRegisterFinishRequest,
    ) -> Result<IdentityCreationResponse> {
        let email_lower = normalize_email(&request.email);
        info!("OPAQUE registration finish for email");
        let opaque_record = self.opaque_register_finish(&request.registration_upload)?;

        let (mut batch, created) = self.begin_managed_sign_up("email", request.namespace_name)?;
        let identity_id = created.identity.identity_id;
        let now = current_timestamp();
        let credential = EmailCredential {
            identity_id,
            email: email_lower.clone(),
            opaque_record,
            created_at: now,
            updated_at: now,
            email_verified: false,
            verification_token: None,
        };
        batch.insert(CF_AUTH_CREDENTIALS, &email_lower, &credential)?;
        let link = SignUpLink::primary(AuthMethodType::Email, &email_lower, false);
        stage_auth_link(batch.as_mut(), identity_id, link)?;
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
        let auth_method_type = match provider {
            OAuthProvider::Google => AuthMethodType::OAuthGoogle,
            OAuthProvider::X => AuthMethodType::OAuthX,
            OAuthProvider::EpicGames => AuthMethodType::OAuthEpic,
        };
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
        let identity_index_key = format!("{}:{}", identity_id, provider.as_str());
        batch.put(
            CF_OAUTH_LINKS_BY_IDENTITY,
            &identity_index_key,
            &link.link_id,
        )?;
        let auth_link = SignUpLink::primary(auth_method_type, &method_id, true);
        stage_auth_link(batch.as_mut(), identity_id, auth_link)?;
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
            service_master_key: *self.service_master_key,
            method_type: method_type.to_string(),
            namespace_name,
        };
        let created = self
            .identity_core
            .stage_managed_identity(params, batch.as_mut())?;
        Ok((batch, created))
    }

    /// Get auth method count for an identity
    pub async fn get_auth_method_count(&self, identity_id: Uuid) -> Result<usize> {
        let mut count = 0;

        let email_key = format!("{}:{:?}", identity_id, AuthMethodType::Email);
        if self.storage.exists(CF_AUTH_LINKS, &email_key).await? {
            count += 1;
        }

        for method_type in [
            AuthMethodType::OAuthGoogle,
            AuthMethodType::OAuthX,
            AuthMethodType::OAuthEpic,
        ] {
            let key = format!("{}:{:?}", identity_id, method_type);
            if self.storage.exists(CF_AUTH_LINKS, &key).await? {
                count += 1;
            }
        }

        for method_type in [AuthMethodType::WalletEvm, AuthMethodType::WalletSolana] {
            let key = format!("{}:{:?}", identity_id, method_type);
            if self.storage.exists(CF_AUTH_LINKS, &key).await? {
                count += 1;
            }
        }

        Ok(count)
    }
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
