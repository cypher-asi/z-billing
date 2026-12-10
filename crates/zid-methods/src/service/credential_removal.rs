//! Removing a sign-in method from an identity.
//!
//! Invariant: a managed identity always keeps at least one verified email,
//! OAuth or wallet method; an unverified address does not count. Removal holds the identity's removal lease (see
//! `sign_in_settings`) from the check to the delete, so two concurrent
//! removals cannot each see the other's method and remove both.
//! Self-sovereign identities sign in with their Neural Key, so they may
//! remove their last listed method.
//!
//! Removal deletes the method's records in one batch (credential, identity
//! index, method claim, verification record, and the auth link when it is
//! that method), so the address or account can be linked again later.

use uuid::Uuid;
use zid_identity_core::{IdentityCore, IdentityTier};
use zid_policy::PolicyEngine;
use zid_storage::column_families::{CF_AUTH_LINKS, CF_AUTH_LINKS_BY_METHOD};
use zid_storage::{traits::BatchExt, Batch, Storage};

use super::credentials::{ensure_listed, has_other_verified_method, normalize_reference};
use super::identity_creation::auth_link_key;
use super::oauth_index::oauth_index_key;
use super::verification::stage_verification_removal;
use super::{
    AuthMethodsService, CF_AUTH_CREDENTIALS, CF_EMAIL_CREDENTIALS_BY_IDENTITY, CF_OAUTH_LINKS,
    CF_OAUTH_LINKS_BY_IDENTITY, CF_WALLET_CREDENTIALS, CF_WALLET_CREDENTIALS_BY_IDENTITY,
};
use crate::credentials::{CredentialRef, CredentialType};
use crate::{errors::*, types::*};

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Remove `target` from `identity_id`; refused when it is the managed
    /// identity's last sign-in method.
    pub async fn remove_sign_in_method(
        &self,
        identity_id: Uuid,
        target: &CredentialRef,
    ) -> Result<()> {
        let target = normalize_reference(target)?;
        let identity = self.identity_core.get_identity(identity_id).await?;
        self.acquire_removal_lease(identity_id).await?;
        let removed = self
            .remove_under_lease(identity_id, identity.tier, &target)
            .await;
        let forget = removed.is_ok().then_some(&target);
        let released = self.release_removal_lease(identity_id, forget).await;
        removed?;
        released?;
        tracing::info!(%identity_id, method = target.credential_type.as_str(), "Sign-in method removed");
        Ok(())
    }

    async fn remove_under_lease(
        &self,
        identity_id: Uuid,
        tier: IdentityTier,
        target: &CredentialRef,
    ) -> Result<()> {
        let methods = self.sign_in_methods(identity_id).await?;
        ensure_listed(&methods, target)?;
        // An unverified address is not a way back in, so it does not count.
        if !has_other_verified_method(&methods, target) && tier != IdentityTier::SelfSovereign {
            return Err(AuthMethodsError::LastSignInMethod);
        }
        let mut batch = self.storage.batch();
        match target.credential_type {
            CredentialType::Email => {
                self.stage_email_removal(batch.as_mut(), identity_id, &target.identifier)
                    .await?
            }
            CredentialType::OAuth => {
                self.stage_oauth_removal(batch.as_mut(), identity_id, &target.identifier)
                    .await?
            }
            CredentialType::Wallet => {
                self.stage_wallet_removal(batch.as_mut(), identity_id, &target.identifier)
                    .await?
            }
        }
        stage_verification_removal(batch.as_mut(), identity_id, target)?;
        batch.commit().await?;
        Ok(())
    }

    /// Delete the address's credential, claim and index rows. When it is
    /// the identity's email link, another attached address takes its place.
    async fn stage_email_removal(
        &self,
        batch: &mut dyn Batch,
        identity_id: Uuid,
        email: &str,
    ) -> Result<()> {
        batch.delete(CF_AUTH_CREDENTIALS, &email.to_string())?;
        let rows = self.attached_email_rows(identity_id).await?;
        for (key, _) in rows.iter().filter(|(_, address)| address == email) {
            batch.delete_raw(CF_EMAIL_CREDENTIALS_BY_IDENTITY, key.clone())?;
        }
        self.stage_method_claim_removal(batch, identity_id, AuthMethodType::Email, email)
            .await?;
        let Some(link) = self.email_link(identity_id).await? else {
            return Ok(());
        };
        if link.method_id != email {
            return Ok(());
        }
        let link_key = auth_link_key(identity_id, AuthMethodType::Email);
        let successor = rows.into_iter().find(|(_, address)| address != email);
        match successor {
            Some((_, address)) => {
                let promoted = promoted_email_link(link, address);
                batch.put(CF_AUTH_LINKS, &link_key, &promoted)?;
            }
            None => batch.delete(CF_AUTH_LINKS, &link_key)?,
        }
        Ok(())
    }

    async fn stage_oauth_removal(
        &self,
        batch: &mut dyn Batch,
        identity_id: Uuid,
        provider_name: &str,
    ) -> Result<()> {
        let provider = OAuthProvider::parse(provider_name)
            .ok_or_else(|| AuthMethodsError::Other(format!("unknown provider {provider_name}")))?;
        let found = self
            .oauth_link_of(identity_id, provider)
            .await?
            .ok_or_else(|| AuthMethodsError::Other("OAuth link not found".to_string()))?;
        batch.delete(CF_OAUTH_LINKS, &found.link_key)?;
        batch.delete(
            CF_OAUTH_LINKS_BY_IDENTITY,
            &oauth_index_key(identity_id, provider),
        )?;
        let method_type = oauth_method_type(provider);
        let subject = &found.link.provider_user_id;
        self.stage_method_claim_removal(batch, identity_id, method_type, subject)
            .await?;
        self.stage_auth_link_removal(batch, identity_id, method_type, subject)
            .await
    }

    async fn stage_wallet_removal(
        &self,
        batch: &mut dyn Batch,
        identity_id: Uuid,
        address: &str,
    ) -> Result<()> {
        let credential: WalletCredential = self
            .storage
            .get(CF_WALLET_CREDENTIALS, &address.to_string())
            .await?
            .ok_or_else(|| AuthMethodsError::Other("Wallet credential not found".to_string()))?;
        batch.delete(CF_WALLET_CREDENTIALS, &address.to_string())?;
        let index_key = format!("{identity_id}:{address}");
        batch.delete(CF_WALLET_CREDENTIALS_BY_IDENTITY, &index_key)?;
        let method_type = credential.wallet_type.to_auth_method_type();
        self.stage_method_claim_removal(batch, identity_id, method_type, address)
            .await?;
        self.stage_auth_link_removal(batch, identity_id, method_type, address)
            .await
    }

    /// Delete the method's claim in `auth_links_by_method` if this identity
    /// holds it.
    async fn stage_method_claim_removal(
        &self,
        batch: &mut dyn Batch,
        identity_id: Uuid,
        method_type: AuthMethodType,
        method_id: &str,
    ) -> Result<()> {
        let method_key = format!("{}:{}", method_type.as_str(), method_id);
        let owner: Option<Uuid> = self
            .storage
            .get(CF_AUTH_LINKS_BY_METHOD, &method_key)
            .await?;
        if owner == Some(identity_id) {
            batch.delete(CF_AUTH_LINKS_BY_METHOD, &method_key)?;
        }
        Ok(())
    }

    /// Delete the identity's link record for `method_type` if it is for
    /// `method_id`.
    async fn stage_auth_link_removal(
        &self,
        batch: &mut dyn Batch,
        identity_id: Uuid,
        method_type: AuthMethodType,
        method_id: &str,
    ) -> Result<()> {
        let link_key = auth_link_key(identity_id, method_type);
        let link: Option<AuthLinkRecord> = self.storage.get(CF_AUTH_LINKS, &link_key).await?;
        if link.is_some_and(|link| link.method_id == method_id) {
            batch.delete(CF_AUTH_LINKS, &link_key)?;
        }
        Ok(())
    }
}

/// The email link moved to `address`, an address attached (so verified)
/// from settings. It was not the sign-up method, so it is not primary.
fn promoted_email_link(link: AuthLinkRecord, address: String) -> AuthLinkRecord {
    AuthLinkRecord {
        method_id: address,
        is_primary: false,
        verified: true,
        last_used_at: None,
        ..link
    }
}

/// The `auth_links` method type of an OAuth provider.
pub(super) fn oauth_method_type(provider: OAuthProvider) -> AuthMethodType {
    match provider {
        OAuthProvider::Google => AuthMethodType::OAuthGoogle,
        OAuthProvider::X => AuthMethodType::OAuthX,
        OAuthProvider::EpicGames => AuthMethodType::OAuthEpic,
    }
}
