//! OAuth links: signing in through one and linking an account to an identity.
//!
//! Invariant: every link in `oauth_links` is the one its identity's index
//! row names (see `oauth_index`), and that row is per identity and provider.
//! Listing and removal go through the index, so a link the index does not
//! name would still sign in but be neither listed nor removable. To keep it:
//! - An identity holds at most one link per provider. Linking a second
//!   account of a provider is refused until the first is removed.
//! - A new link and its index row are inserted in one batch: neither exists
//!   without the other, and of two racing links for a provider one wins.
//! - `last_auth_at` updates are compare-and-swap writes, so a removal that
//!   commits between the read and the write is not undone.
//! - Sign-in refuses a link the index does not name (one left by a release
//!   before these rules), so it cannot serve as a hidden credential.

use tracing::{info, warn};
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::{traits::BatchExt, Storage, StorageError};

use super::oauth::oauth_link_key;
use super::oauth_helpers::new_oauth_link;
use super::oauth_index::{oauth_index_entry, oauth_index_key};
use super::verification::stage_verification;
use super::{AuthMethodsService, CF_OAUTH_LINKS, CF_OAUTH_LINKS_BY_IDENTITY};
use crate::credentials::{CredentialRef, OAuthIdentityIndex, VerificationMethod};
use crate::{errors::*, oauth::*, types::*};

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// The link to sign in through, with its last use updated, if any.
    pub(super) async fn touch_oauth_link_for_sign_in(
        &self,
        link_key: &String,
    ) -> Result<Option<OAuthLink>> {
        let Some(link) = self
            .storage
            .get::<_, OAuthLink>(CF_OAUTH_LINKS, link_key)
            .await?
        else {
            return Ok(None);
        };
        if link.revoked {
            return Err(AuthMethodsError::OAuthLinkRevoked);
        }
        if !self.is_listed_oauth_link(link_key, &link).await? {
            warn!(
                identity_id = %link.identity_id,
                provider = link.provider.as_str(),
                "Refused sign-in through an OAuth link missing from the identity index"
            );
            return Err(AuthMethodsError::OAuthLinkRevoked);
        }
        match self.touch_oauth_link(link_key, &link).await? {
            Some(touched) => Ok(Some(touched)),
            // Removed while this sign-in was in flight.
            None => Err(AuthMethodsError::OAuthNotLinked),
        }
    }

    /// Attach the provider account in `profile` to `identity_id`.
    ///
    /// Refused when the identity already has another account of the
    /// provider. An account already linked to another identity stays there.
    pub(super) async fn link_oauth_account(
        &self,
        identity_id: Uuid,
        provider: OAuthProvider,
        profile: OAuthProfile,
    ) -> Result<OAuthLink> {
        let link_key = oauth_link_key(provider, &profile.provider_user_id);
        let existing: Option<OAuthLink> = self.storage.get(CF_OAUTH_LINKS, &link_key).await?;
        if let Some(existing) = existing {
            return self
                .refresh_own_oauth_link(identity_id, &link_key, existing)
                .await;
        }

        self.ensure_provider_unlinked(identity_id, provider).await?;
        let link = new_oauth_link(provider, identity_id, profile);
        self.insert_oauth_link(&link_key, &link).await?;
        info!(link_id = %link.link_id, identity_id = %identity_id, "OAuth link created");
        Ok(link)
    }

    async fn refresh_own_oauth_link(
        &self,
        identity_id: Uuid,
        link_key: &String,
        link: OAuthLink,
    ) -> Result<OAuthLink> {
        if link.identity_id != identity_id {
            warn!(
                identity_id = %identity_id,
                "Refused to link an OAuth account owned by another identity"
            );
            return Err(AuthMethodsError::OAuthAccountLinkedElsewhere);
        }
        if link.revoked {
            return Err(AuthMethodsError::OAuthLinkRevoked);
        }
        if !self.is_listed_oauth_link(link_key, &link).await? {
            // Left out of the index by an earlier release: list it, unless
            // another account of the provider is listed.
            self.ensure_provider_unlinked(identity_id, link.provider)
                .await?;
            self.claim_oauth_index(&link).await?;
        }
        let Some(touched) = self.touch_oauth_link(link_key, &link).await? else {
            // Removed meanwhile: drop an index row claimed for it above.
            self.clear_dangling_oauth_index(identity_id, link.provider)
                .await?;
            return Err(AuthMethodsError::OAuthNotLinked);
        };
        info!(identity_id = %identity_id, "OAuth link already exists");
        Ok(touched)
    }

    /// Record a use of `read`, the link as read from `link_key`. Returns the
    /// link as stored after, or `None` if it was removed since the read.
    pub(super) async fn touch_oauth_link(
        &self,
        link_key: &String,
        read: &OAuthLink,
    ) -> Result<Option<OAuthLink>> {
        let mut touched = read.clone();
        touched.last_auth_at = current_timestamp();
        if self
            .storage
            .compare_and_swap(CF_OAUTH_LINKS, link_key, read, &touched)
            .await?
        {
            return Ok(Some(touched));
        }
        // Lost to a concurrent sign-in through this link, or to a removal.
        let current: Option<OAuthLink> = self.storage.get(CF_OAUTH_LINKS, link_key).await?;
        Ok(current.filter(|current| current.link_id == read.link_id && !current.revoked))
    }

    /// Whether the identity index names `link` (stored under `link_key`).
    async fn is_listed_oauth_link(&self, link_key: &str, link: &OAuthLink) -> Result<bool> {
        let listed = self.oauth_link_of(link.identity_id, link.provider).await?;
        Ok(listed.is_some_and(|found| found.link_key == link_key))
    }

    /// Fail if `identity_id` has a link for `provider`; clear an index row
    /// left naming a link that is gone.
    async fn ensure_provider_unlinked(
        &self,
        identity_id: Uuid,
        provider: OAuthProvider,
    ) -> Result<()> {
        if self.oauth_link_of(identity_id, provider).await?.is_some() {
            return Err(AuthMethodsError::OAuthProviderAlreadyLinked);
        }
        self.clear_dangling_oauth_index(identity_id, provider).await
    }

    /// Delete the identity's index row for `provider` if the link it names
    /// is not an active link of the identity. The delete only applies to
    /// the row as read, so a row written meanwhile stays.
    async fn clear_dangling_oauth_index(
        &self,
        identity_id: Uuid,
        provider: OAuthProvider,
    ) -> Result<()> {
        let index_key = oauth_index_key(identity_id, provider);
        let entry: Option<OAuthIdentityIndex> = self
            .storage
            .get(CF_OAUTH_LINKS_BY_IDENTITY, &index_key)
            .await?;
        let Some(entry) = entry else {
            return Ok(());
        };
        let link_key = oauth_link_key(provider, &entry.provider_user_id);
        let link: Option<OAuthLink> = self.storage.get(CF_OAUTH_LINKS, &link_key).await?;
        if link.is_some_and(|link| link.identity_id == identity_id && !link.revoked) {
            return Ok(());
        }
        self.storage
            .compare_and_swap_entry(CF_OAUTH_LINKS_BY_IDENTITY, &index_key, Some(&entry), None)
            .await?;
        Ok(())
    }

    /// Point the identity's free index row for the provider at `link`.
    async fn claim_oauth_index(&self, link: &OAuthLink) -> Result<()> {
        let index_key = oauth_index_key(link.identity_id, link.provider);
        let entry = oauth_index_entry(link);
        if !self
            .storage
            .put_if_absent(CF_OAUTH_LINKS_BY_IDENTITY, &index_key, &entry)
            .await?
        {
            return Err(AuthMethodsError::OAuthProviderAlreadyLinked);
        }
        Ok(())
    }

    /// Insert `link` and its index row together, or neither, with the
    /// record that the provider's callback just verified the account.
    async fn insert_oauth_link(&self, link_key: &String, link: &OAuthLink) -> Result<()> {
        let index_key = oauth_index_key(link.identity_id, link.provider);
        let mut batch = self.storage.batch();
        batch.insert(CF_OAUTH_LINKS, link_key, link)?;
        batch.insert(
            CF_OAUTH_LINKS_BY_IDENTITY,
            &index_key,
            &oauth_index_entry(link),
        )?;
        stage_verification(
            batch.as_mut(),
            link.identity_id,
            &CredentialRef::oauth(link.provider),
            VerificationMethod::OAuth(link.provider),
        )?;
        match batch.commit().await {
            Ok(()) => Ok(()),
            Err(StorageError::AlreadyExists) => {
                Err(self.oauth_link_conflict(link_key, link.identity_id).await?)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Why inserting a link of `identity_id` under `link_key` lost a race.
    async fn oauth_link_conflict(
        &self,
        link_key: &String,
        identity_id: Uuid,
    ) -> Result<AuthMethodsError> {
        let winner: Option<OAuthLink> = self.storage.get(CF_OAUTH_LINKS, link_key).await?;
        Ok(match winner {
            Some(winner) if winner.identity_id != identity_id => {
                AuthMethodsError::OAuthAccountLinkedElsewhere
            }
            _ => AuthMethodsError::OAuthProviderAlreadyLinked,
        })
    }
}
