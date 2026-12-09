//! Test support for OAuth: a service over in-memory storage whose provider
//! endpoints point at a local `MockProvider`.

use std::sync::Arc;
use zid_identity_core::IdentityCoreService;
use zid_policy::PolicyEngineImpl;
use zid_storage::EncryptedStorage;

use super::oauth_mock_provider::MockProvider;
use super::{AuthMethodsService, OAuthConfigs, OAuthProviderConfig};
use crate::oauth::{OAuthConfig, OAuthProvider};

pub(super) type TestPolicy = PolicyEngineImpl<EncryptedStorage>;
pub(super) type TestIdentityCore = IdentityCoreService<TestPolicy, NoEvents, EncryptedStorage>;
pub(super) type TestService = AuthMethodsService<TestIdentityCore, TestPolicy, EncryptedStorage>;

/// Event publisher that drops events.
pub(super) struct NoEvents;

#[async_trait::async_trait]
impl zid_identity_core::EventPublisher for NoEvents {
    async fn publish(
        &self,
        _event: zid_identity_core::RevocationEvent,
    ) -> zid_identity_core::Result<()> {
        Ok(())
    }
}

fn provider_config(client_id: &str) -> OAuthProviderConfig {
    OAuthProviderConfig {
        client_id: client_id.to_string(),
        client_secret: "test-secret".to_string(),
        redirect_uri: "https://app.test/oauth/callback".to_string(),
    }
}

/// A service with X and Google configured, Epic Games unconfigured, and
/// provider endpoints pointing at `mock`.
pub(super) fn test_service(mock: &MockProvider) -> TestService {
    let configs = OAuthConfigs {
        google: Some(provider_config("google-client")),
        x: Some(provider_config("x-client")),
        epic_games: None,
    };
    service_with(mock, configs)
}

/// A service with X and Epic Games configured, pointing at `mock`.
pub(super) fn test_service_with_epic(mock: &MockProvider) -> TestService {
    let configs = OAuthConfigs {
        google: None,
        x: Some(provider_config("x-client")),
        epic_games: Some(provider_config("epic-client")),
    };
    service_with(mock, configs)
}

fn service_with(mock: &MockProvider, configs: OAuthConfigs) -> TestService {
    let storage = Arc::new(EncryptedStorage::open_test().unwrap());
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    let identity_core = Arc::new(
        IdentityCoreService::new(
            Arc::clone(&policy),
            Arc::new(NoEvents),
            Arc::clone(&storage),
        )
        .with_managed_keys(zid_identity_core::ManagedKeyring::new(1, [0x4d; 32])),
    );
    let mut service = AuthMethodsService::with_oauth_configs(
        identity_core,
        policy,
        storage,
        configs,
        Arc::new(zid_crypto::generate_server_setup()),
    );
    service.test_oauth_endpoint_base = Some(mock.base_url.clone());
    service
}

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: zid_identity_core::IdentityCore,
    P: zid_policy::PolicyEngine,
    S: zid_storage::Storage,
{
    /// Point `provider`'s endpoints at the mock provider, when one is set,
    /// under a path prefix naming the provider.
    pub(super) fn apply_test_oauth_endpoints(
        &self,
        provider: OAuthProvider,
        config: &mut OAuthConfig,
    ) {
        if let Some(base) = &self.test_oauth_endpoint_base {
            let base = format!("{base}/{}", provider.as_str());
            config.auth_url = format!("{base}/authorize");
            config.token_url = format!("{base}/token");
            config.user_info_url = format!("{base}/userinfo");
        }
    }
}
