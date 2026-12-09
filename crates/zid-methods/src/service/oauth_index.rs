//! The OAuth identity index: `oauth_links_by_identity["{identity}:{provider}"]`
//! names the link of an identity for a provider.
//!
//! Links live in `oauth_links` under `"{provider}:{provider_user_id}"`, so
//! the index stores the provider user id ([`OAuthIdentityIndex`]). Earlier
//! releases stored only a link id (or a bare subject), which cannot name the
//! link; such rows never decode as [`OAuthIdentityIndex`]. They are repaired
//! on first read by finding the identity's link in `oauth_links` (a scan of
//! that family, once per stale row) and rewriting the row.

use tracing::{info, warn};
use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::{Storage, StorageError};

use super::oauth::oauth_link_key;
use super::{AuthMethodsService, CF_OAUTH_LINKS, CF_OAUTH_LINKS_BY_IDENTITY};
use crate::credentials::OAuthIdentityIndex;
use crate::{errors::*, types::*};

/// An identity's active link for one provider, with its storage key.
pub(super) struct FoundOAuthLink {
    /// Key of the link in `oauth_links`
    pub(super) link_key: String,
    /// The link
    pub(super) link: OAuthLink,
}

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// The active link of `identity_id` for `provider`, if any.
    pub(super) async fn oauth_link_of(
        &self,
        identity_id: Uuid,
        provider: OAuthProvider,
    ) -> Result<Option<FoundOAuthLink>> {
        let index_key = oauth_index_key(identity_id, provider);
        let entry = self
            .storage
            .get::<_, OAuthIdentityIndex>(CF_OAUTH_LINKS_BY_IDENTITY, &index_key)
            .await;
        match entry {
            Ok(None) => Ok(None),
            Ok(Some(entry)) => {
                let link_key = oauth_link_key(provider, &entry.provider_user_id);
                let link: Option<OAuthLink> = self.storage.get(CF_OAUTH_LINKS, &link_key).await?;
                Ok(link
                    .filter(|link| is_active_link_of(link, identity_id, provider))
                    .map(|link| FoundOAuthLink { link_key, link }))
            }
            Err(StorageError::Deserialization(_)) => {
                self.repair_legacy_oauth_index(identity_id, provider).await
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Point the index row of `link`'s identity and provider at `link`.
    pub(super) async fn store_oauth_identity_index(&self, link: &OAuthLink) -> Result<()> {
        let index_key = oauth_index_key(link.identity_id, link.provider);
        self.storage
            .put(
                CF_OAUTH_LINKS_BY_IDENTITY,
                &index_key,
                &oauth_index_entry(link),
            )
            .await?;
        Ok(())
    }

    /// Rewrite an index row from an earlier release (see module docs).
    async fn repair_legacy_oauth_index(
        &self,
        identity_id: Uuid,
        provider: OAuthProvider,
    ) -> Result<Option<FoundOAuthLink>> {
        warn!(%identity_id, provider = provider.as_str(), "Repairing legacy OAuth index row");
        let links: Vec<(Vec<u8>, OAuthLink)> = self.storage.scan_all(CF_OAUTH_LINKS).await?;
        let found = links
            .into_iter()
            .map(|(_, link)| link)
            .find(|link| is_active_link_of(link, identity_id, provider));
        let Some(link) = found else {
            let index_key = oauth_index_key(identity_id, provider);
            self.storage
                .delete(CF_OAUTH_LINKS_BY_IDENTITY, &index_key)
                .await?;
            return Ok(None);
        };
        self.store_oauth_identity_index(&link).await?;
        info!(%identity_id, provider = provider.as_str(), "Legacy OAuth index row repaired");
        Ok(Some(FoundOAuthLink {
            link_key: oauth_link_key(provider, &link.provider_user_id),
            link,
        }))
    }
}

/// Key of an identity's index row for `provider`.
pub(super) fn oauth_index_key(identity_id: Uuid, provider: OAuthProvider) -> String {
    format!("{}:{}", identity_id, provider.as_str())
}

/// Index value naming `link`.
pub(super) fn oauth_index_entry(link: &OAuthLink) -> OAuthIdentityIndex {
    OAuthIdentityIndex {
        link_id: link.link_id,
        provider_user_id: link.provider_user_id.clone(),
    }
}

fn is_active_link_of(link: &OAuthLink, identity_id: Uuid, provider: OAuthProvider) -> bool {
    link.identity_id == identity_id && link.provider == provider && !link.revoked
}
