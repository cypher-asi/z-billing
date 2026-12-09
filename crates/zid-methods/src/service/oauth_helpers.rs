//! Helpers for OAuth sign-in: identity and policy checks, new link records.

use crate::{errors::*, oauth::*, types::*};
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::{Identity, IdentityCore, IdentityStatus};
use zid_policy::{Operation, PolicyContext, PolicyEngine};
use zid_storage::Storage;

use super::AuthMethodsService;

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
