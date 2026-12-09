//! Auth Methods service implementation.

use crate::{errors::*, oauth::*, traits::AuthMethods, types::*};
use async_trait::async_trait;
use std::sync::Arc;
use tracing::info;
use uuid::Uuid;
use zid_crypto::MachineKeyCapabilities;
use zid_crypto::{current_timestamp, hkdf_derive_32};
use zid_identity_core::{IdentityCore, MachineKey};
use zid_policy::PolicyEngine;
use zid_storage::Storage;

// Sub-modules
mod cleanup;
mod email;
mod email_account;
#[cfg(test)]
mod email_account_tests;
mod email_tokens;
mod identity_creation;
mod machine;
#[cfg(test)]
mod machine_tests;
mod oauth;
#[cfg(test)]
mod oauth_epic_tests;
mod oauth_helpers;
#[cfg(test)]
mod oauth_mock_provider;
mod oauth_state;
#[cfg(test)]
mod oauth_test_support;
#[cfg(test)]
mod oauth_tests;
mod password;
mod wallet;
mod wallet_nonce;

// Re-export identity creation types
pub use identity_creation::IdentityCreationResponse;

// Re-export cleanup utilities
pub use cleanup::{start_cleanup_task, CleanupStats, DEFAULT_CLEANUP_INTERVAL_SECS};

// Column families, shared with the storage schema so every name used here
// is one the storage layer accepts.
pub(crate) use zid_storage::column_families::{
    CF_AUTH_CREDENTIALS, CF_CHALLENGES, CF_OAUTH_LINKS, CF_OAUTH_LINKS_BY_IDENTITY,
    CF_OAUTH_STATES, CF_OPAQUE_LOGIN_STATE, CF_USED_NONCES, CF_WALLET_CREDENTIALS,
    CF_WALLET_CREDENTIALS_BY_IDENTITY, CF_WALLET_NONCES,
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
            #[cfg(test)]
            test_oauth_endpoint_base: None,
        }
    }

    /// Use `config` for wallet sign-in messages instead of the defaults.
    pub fn with_wallet_auth_config(mut self, config: crate::wallet_auth::WalletAuthConfig) -> Self {
        self.wallet_auth = config;
        self
    }

    /// Create a virtual machine for email-only authentication
    ///
    /// SECURITY NOTE: Virtual machines are a convenience feature for non-device-based auth.
    /// Their id is derived from the identity id; their key is random and its
    /// private half is discarded, since a virtual machine never signs anything.
    /// Users should be encouraged to enroll real device-based machines for full security.
    pub(self) async fn create_virtual_machine(&self, identity_id: Uuid) -> Result<Uuid> {
        let machine_id = virtual_machine_id(identity_id)?;

        // Check if virtual machine already exists
        if let Some(existing_vm) = self
            .storage
            .get::<Uuid, MachineKey>("machine_keys", &machine_id)
            .await?
        {
            let mut updated_vm = existing_vm;
            updated_vm.last_used_at = Some(current_timestamp());
            updated_vm.expires_at = Some(current_timestamp() + 86400);

            self.storage
                .put("machine_keys", &machine_id, &updated_vm)
                .await
                .map_err(AuthMethodsError::Storage)?;

            info!(
                "Reusing virtual machine {} for identity {}",
                machine_id, identity_id
            );
            return Ok(machine_id);
        }

        let virtual_machine = new_virtual_machine(identity_id, machine_id)?;
        self.storage
            .put("machine_keys", &machine_id, &virtual_machine)
            .await
            .map_err(AuthMethodsError::Storage)?;

        info!(
            "Created virtual machine {} for identity {}",
            virtual_machine.machine_id, identity_id
        );

        Ok(virtual_machine.machine_id)
    }
}

/// Id of the email virtual machine of `identity_id`.
fn virtual_machine_id(identity_id: Uuid) -> Result<Uuid> {
    let hash = hkdf_derive_32(identity_id.as_bytes(), b"cypher:auth:virtual-machine-id:v1")?;
    let mut id_bytes = [0u8; 16];
    for (byte, source) in id_bytes.iter_mut().zip(hash) {
        *byte = source;
    }
    Ok(Uuid::from_bytes(id_bytes))
}

/// A virtual machine record with a fresh random key.
fn new_virtual_machine(identity_id: Uuid, machine_id: Uuid) -> Result<MachineKey> {
    let nk = zid_crypto::generate_neural_key()?;
    let keypair = zid_crypto::derive_machine_keypair(
        &nk,
        &identity_id,
        &machine_id,
        0,
        MachineKeyCapabilities::AUTHENTICATE,
    )?;

    Ok(MachineKey {
        machine_id,
        identity_id,
        namespace_id: identity_id,
        public_key: keypair.public_key().to_bytes(),
        capabilities: MachineKeyCapabilities::AUTHENTICATE,
        epoch: 0,
        created_at: current_timestamp(),
        expires_at: Some(current_timestamp() + 86400),
        last_used_at: Some(current_timestamp()),
        device_name: "Virtual Machine (Email+Password)".to_string(),
        device_platform: "web".to_string(),
        revoked: false,
        revoked_at: None,
    })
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
    ) -> Result<EmailLoginInitResponse> {
        self.email_login_init(request).await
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

    async fn revoke_oauth_link(&self, identity_id: Uuid, provider: OAuthProvider) -> Result<()> {
        self.revoke_oauth_link(identity_id, provider).await
    }

    async fn revoke_wallet_credential(
        &self,
        identity_id: Uuid,
        wallet_address: String,
    ) -> Result<()> {
        self.revoke_wallet_credential(identity_id, wallet_address)
            .await
    }

    async fn list_credentials(
        &self,
        identity_id: Uuid,
    ) -> Result<Vec<crate::traits::CredentialInfo>> {
        info!("Listing credentials for identity {}", identity_id);

        let mut credentials = Vec::new();

        // List OAuth links
        for provider in [
            OAuthProvider::Google,
            OAuthProvider::X,
            OAuthProvider::EpicGames,
        ] {
            let identity_index_key = format!("{}:{}", identity_id, provider.as_str());
            if let Some(link_id) = self
                .storage
                .get::<String, Uuid>(CF_OAUTH_LINKS_BY_IDENTITY, &identity_index_key)
                .await?
            {
                let link_key = format!("{}:{}", provider.as_str(), link_id);
                if let Some(link) = self
                    .storage
                    .get::<String, OAuthLink>(CF_OAUTH_LINKS, &link_key)
                    .await?
                {
                    credentials.push(crate::traits::CredentialInfo {
                        credential_type: crate::traits::CredentialType::OAuth,
                        identifier: format!("{:?}", provider),
                        created_at: link.linked_at,
                        last_used_at: link.last_auth_at,
                        revoked: link.revoked,
                    });
                }
            }
        }

        info!(
            "Found {} credentials for identity {}",
            credentials.len(),
            identity_id
        );

        Ok(credentials)
    }
}

#[cfg(test)]
#[path = "wallet_tests.rs"]
mod wallet_tests;
