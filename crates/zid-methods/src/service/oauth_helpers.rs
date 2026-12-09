//! Helpers for OAuth sign-in and linking: policy checks and link records.

use crate::{errors::*, oauth::*, types::*};
use tracing::info;
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::{Identity, IdentityCore, IdentityStatus};
use zid_policy::{Operation, PolicyContext, PolicyEngine};
use zid_storage::Storage;

use super::oauth::oauth_link_key;
use super::{AuthMethodsService, CF_OAUTH_LINKS, CF_OAUTH_LINKS_BY_IDENTITY};

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    pub(super) async fn load_active_identity(&self, identity_id: Uuid) -> Result<Identity> {
        let identity = self.identity_core.get_identity(identity_id).await?;
        if identity.status == IdentityStatus::Frozen {
            return Err(AuthMethodsError::IdentityFrozen {
                identity_id,
                reason: identity.frozen_reason,
            });
        }

        Ok(identity)
    }

    pub(super) async fn evaluate_oauth_login(
        &self,
        identity: &Identity,
        identity_id: Uuid,
        machine_id: Uuid,
        ip_address: String,
        user_agent: String,
    ) -> Result<zid_policy::PolicyDecision> {
        let reputation_score = self.policy.get_reputation(identity_id).await.unwrap_or(50);
        let context = PolicyContext {
            identity_id,
            machine_id: Some(machine_id),
            namespace_id: identity.identity_id,
            auth_method: zid_policy::AuthMethod::OAuth,
            operation: Operation::Login,
            resource: None,
            ip_address,
            user_agent,
            timestamp: current_timestamp(),
            reputation_score,
            recent_failed_attempts: 0,
            // Entity states checked separately in auth flow
            identity_status: None,
            machine_revoked: None,
            machine_capabilities: None,
            namespace_active: None,
        };

        self.policy
            .evaluate(context)
            .await
            .map_err(AuthMethodsError::Policy)
    }

    pub(super) fn build_oauth_auth_result(
        &self,
        identity: &Identity,
        identity_id: Uuid,
        machine_id: Uuid,
    ) -> AuthResult {
        AuthResult {
            identity_id,
            machine_id,
            namespace_id: identity.identity_id,
            auth_method: AuthMethod::OAuth,
            warning: Some("Consider enrolling a real device for enhanced security".to_string()),
        }
    }

    /// The link to sign in through, with its last use updated, if any.
    pub(super) async fn touch_oauth_link_for_sign_in(
        &self,
        link_key: &String,
    ) -> Result<Option<OAuthLink>> {
        let Some(mut link) = self
            .storage
            .get::<_, OAuthLink>(CF_OAUTH_LINKS, link_key)
            .await?
        else {
            return Ok(None);
        };
        if link.revoked {
            return Err(AuthMethodsError::OAuthLinkRevoked);
        }

        link.last_auth_at = current_timestamp();
        self.storage.put(CF_OAUTH_LINKS, link_key, &link).await?;
        Ok(Some(link))
    }

    /// Attach the provider account in `profile` to `identity_id`.
    ///
    /// An account already linked to another identity stays where it is.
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

        let link = new_oauth_link(provider, identity_id, profile);
        if !self
            .storage
            .put_if_absent(CF_OAUTH_LINKS, &link_key, &link)
            .await?
        {
            // Another request linked this account first.
            return Err(AuthMethodsError::OAuthAccountLinkedElsewhere);
        }
        self.store_oauth_identity_index(identity_id, provider, link.link_id)
            .await?;

        info!(link_id = %link.link_id, identity_id = %identity_id, "OAuth link created");
        Ok(link)
    }

    async fn refresh_own_oauth_link(
        &self,
        identity_id: Uuid,
        link_key: &String,
        mut link: OAuthLink,
    ) -> Result<OAuthLink> {
        if link.identity_id != identity_id {
            tracing::warn!(
                identity_id = %identity_id,
                "Refused to link an OAuth account owned by another identity"
            );
            return Err(AuthMethodsError::OAuthAccountLinkedElsewhere);
        }
        if link.revoked {
            return Err(AuthMethodsError::OAuthLinkRevoked);
        }

        link.last_auth_at = current_timestamp();
        self.storage.put(CF_OAUTH_LINKS, link_key, &link).await?;
        info!(identity_id = %identity_id, "OAuth link already exists");
        Ok(link)
    }

    pub(super) async fn store_oauth_identity_index(
        &self,
        identity_id: Uuid,
        provider: OAuthProvider,
        link_id: Uuid,
    ) -> Result<()> {
        let identity_index_key = format!("{}:{}", identity_id, provider.as_str());
        self.storage
            .put(CF_OAUTH_LINKS_BY_IDENTITY, &identity_index_key, &link_id)
            .await?;
        Ok(())
    }
}

/// A new, active link record for `profile`.
pub(super) fn new_oauth_link(
    provider: OAuthProvider,
    identity_id: Uuid,
    profile: OAuthProfile,
) -> OAuthLink {
    let now = current_timestamp();
    OAuthLink {
        link_id: Uuid::new_v4(),
        identity_id,
        provider,
        provider_user_id: profile.provider_user_id,
        provider_email: profile.email,
        email_verified: profile.email_verified,
        display_name: profile.display_name,
        linked_at: now,
        last_auth_at: now,
        revoked: false,
        revoked_at: None,
    }
}
