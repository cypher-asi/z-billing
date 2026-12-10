//! Auth Methods service implementation.

use crate::{errors::*, oauth::*, traits::AuthMethods, types::*};
use async_trait::async_trait;
use std::sync::Arc;
use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::Storage;

// Sub-modules
#[cfg(test)]
mod attach_revocation_tests;
mod cleanup;
mod credential_removal;
mod credentials;
#[cfg(test)]
mod credentials_tests;
mod email;
mod email_account;
#[cfg(test)]
mod email_account_tests;
#[cfg(test)]
mod email_hardening_tests;
mod email_index;
#[cfg(test)]
mod email_sign_up_tests;
#[cfg(test)]
mod email_test_support;
mod email_tokens;
#[cfg(test)]
mod hidden_credential_tests;
mod identity_creation;
mod identity_status;
mod login_limits;
mod machine;
#[cfg(test)]
mod machine_tests;
mod oauth;
#[cfg(test)]
mod oauth_epic_tests;
mod oauth_helpers;
mod oauth_index;
mod oauth_link;
#[cfg(test)]
mod oauth_mock_provider;
mod oauth_state;
#[cfg(test)]
mod oauth_test_support;
#[cfg(test)]
mod oauth_tests;
mod password;
mod sign_in_settings;
mod verification;
#[cfg(test)]
mod verification_tests;
mod virtual_machine;
#[cfg(test)]
mod virtual_machine_tests;
mod wallet;
mod wallet_nonce;

// Re-export identity creation types
pub use identity_creation::IdentityCreationResponse;
pub use password::PasswordUpdate;

// Re-export cleanup utilities
pub use cleanup::{start_cleanup_task, CleanupStats, DEFAULT_CLEANUP_INTERVAL_SECS};

// Column families, shared with the storage schema so every name used here
// is one the storage layer accepts.
pub(crate) use zid_storage::column_families::{
    CF_AUTH_CREDENTIALS, CF_CHALLENGES, CF_EMAIL_CREDENTIALS_BY_IDENTITY, CF_OAUTH_LINKS,
    CF_OAUTH_LINKS_BY_IDENTITY, CF_OAUTH_STATES, CF_OPAQUE_LOGIN_STATE, CF_USED_NONCES,
    CF_WALLET_CREDENTIALS, CF_WALLET_CREDENTIALS_BY_IDENTITY, CF_WALLET_NONCES,
};

/// OAuth provider configuration
#[derive(Debug, Clone)]
pub struct OAuthProviderConfig {
    /// OAuth client ID
    pub client_id: String,
    /// OAuth client secret
    pub client_secret: String,
    /// OAuth redirect URI
    pub redirect_uri: String,
}

/// OAuth configurations for all providers
#[derive(Debug, Clone, Default)]
pub struct OAuthConfigs {
    /// Google OAuth configuration
    pub google: Option<OAuthProviderConfig>,
    /// X (Twitter) OAuth configuration
    pub x: Option<OAuthProviderConfig>,
    /// Epic Games OAuth configuration
    pub epic_games: Option<OAuthProviderConfig>,
}

/// Auth Methods service implementation
pub struct AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    pub(self) identity_core: Arc<I>,
    pub(self) policy: Arc<P>,
    pub(self) storage: Arc<S>,
    pub(self) jwks_cache:
        Arc<tokio::sync::RwLock<std::collections::HashMap<OAuthProvider, JwksCacheEntry>>>,
    pub(self) oauth_configs: OAuthConfigs,
    /// Node-local OPAQUE `ServerSetup` shared across all email auth operations.
    pub(self) opaque_server_setup: Arc<opaque_ke::ServerSetup<zid_crypto::ZeroAuthOpaque>>,
    /// Domain, chains and nonce lifetime of wallet sign-in messages.
    pub(self) wallet_auth: crate::wallet_auth::WalletAuthConfig,
    /// Per-email and per-account email login attempt limits.
    pub(self) login_limits: zid_policy::LoginLimitConfig,
    /// Base URL of a local mock provider that replaces real endpoints.
    #[cfg(test)]
    pub(self) test_oauth_endpoint_base: Option<String>,
}

impl<I, P, S> Drop for AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    fn drop(&mut self) {
        // Zeroizing will automatically zero the key on drop
    }
}

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Create a new Auth Methods service
    pub fn new(
        identity_core: Arc<I>,
        policy: Arc<P>,
        storage: Arc<S>,
        opaque_server_setup: Arc<opaque_ke::ServerSetup<zid_crypto::ZeroAuthOpaque>>,
    ) -> Self {
        Self::with_oauth_configs(
            identity_core,
            policy,
            storage,
            OAuthConfigs::default(),
            opaque_server_setup,
        )
    }

    /// Create a new Auth Methods service with OAuth configurations
    pub fn with_oauth_configs(
        identity_core: Arc<I>,
        policy: Arc<P>,
        storage: Arc<S>,
        oauth_configs: OAuthConfigs,
        opaque_server_setup: Arc<opaque_ke::ServerSetup<zid_crypto::ZeroAuthOpaque>>,
    ) -> Self {
        Self {
            identity_core,
            policy,
            storage,
            jwks_cache: Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
            oauth_configs,
            opaque_server_setup,
            wallet_auth: crate::wallet_auth::WalletAuthConfig::default(),
            login_limits: zid_policy::LoginLimitConfig::default(),
            #[cfg(test)]
            test_oauth_endpoint_base: None,
        }
    }

    /// Use `config` for wallet sign-in messages instead of the defaults.
    pub fn with_wallet_auth_config(mut self, config: crate::wallet_auth::WalletAuthConfig) -> Self {
        self.wallet_auth = config;
        self
    }

    /// Use `config` for email login attempt limits instead of the defaults.
    pub fn with_login_limits(mut self, config: zid_policy::LoginLimitConfig) -> Self {
        self.login_limits = config;
        self
    }

    /// Email login attempt limits over this service's storage.
    pub(crate) fn login_limiter(&self) -> zid_policy::LoginLimiter<'_, S> {
        zid_policy::LoginLimiter::new(self.storage.as_ref(), &self.login_limits)
    }
}

#[async_trait]
impl<I, P, S> AuthMethods for AuthMethodsService<I, P, S>
where
    I: IdentityCore + 'static,
    P: PolicyEngine + 'static,
    S: Storage + 'static,
{
    async fn create_challenge(&self, request: ChallengeRequest) -> Result<Challenge> {
        self.create_challenge(request).await
    }

    async fn authenticate_machine(
        &self,
        response: ChallengeResponse,
        ip_address: String,
        user_agent: String,
    ) -> Result<AuthResult> {
        self.authenticate_machine(response, ip_address, user_agent)
            .await
    }

    async fn email_login_init(
        &self,
        request: EmailLoginInitRequest,
        ip_address: String,
    ) -> Result<EmailLoginInitResponse> {
        self.email_login_init(request, &ip_address).await
    }

    async fn email_login_finish(
        &self,
        request: EmailLoginFinishRequest,
        ip_address: String,
        user_agent: String,
    ) -> Result<AuthResult> {
        self.email_login_finish(request, ip_address, user_agent)
            .await
    }

    async fn email_credential_register_init(
        &self,
        identity_id: Uuid,
        request: EmailRegisterInitRequest,
    ) -> Result<EmailRegisterInitResponse> {
        self.email_credential_register_init(identity_id, request)
            .await
    }

    async fn email_credential_register_finish(
        &self,
        identity_id: Uuid,
        request: EmailRegisterFinishRequest,
    ) -> Result<Option<crate::email_token::IssuedEmailToken>> {
        self.email_credential_register_finish(identity_id, request)
            .await
    }

    async fn oauth_initiate(
        &self,
        identity_id: Uuid,
        provider: OAuthProvider,
    ) -> Result<OAuthInitiateResponse> {
        self.oauth_initiate(identity_id, provider).await
    }

    async fn oauth_initiate_login(&self, provider: OAuthProvider) -> Result<OAuthInitiateResponse> {
        self.oauth_initiate_login(provider).await
    }

    async fn oauth_complete(
        &self,
        identity_id: Uuid,
        request: OAuthCompleteRequest,
    ) -> Result<Uuid> {
        self.oauth_complete(identity_id, request).await
    }

    async fn authenticate_oauth(
        &self,
        request: OAuthCompleteRequest,
        ip_address: String,
        user_agent: String,
    ) -> Result<AuthResult> {
        self.authenticate_oauth(request, ip_address, user_agent)
            .await
    }

    async fn remove_credential(
        &self,
        identity_id: Uuid,
        credential: &crate::credentials::CredentialRef,
    ) -> Result<()> {
        self.remove_sign_in_method(identity_id, credential).await
    }

    async fn set_primary_credential(
        &self,
        identity_id: Uuid,
        credential: &crate::credentials::CredentialRef,
    ) -> Result<crate::credentials::CredentialRef> {
        self.set_primary_sign_in_method(identity_id, credential)
            .await
    }

    async fn list_credentials(
        &self,
        identity_id: Uuid,
    ) -> Result<Vec<crate::credentials::CredentialInfo>> {
        self.list_sign_in_methods(identity_id).await
    }
}

#[cfg(test)]
#[path = "wallet_tests.rs"]
mod wallet_tests;
