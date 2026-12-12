//! Session manager service implementation.

mod authorization_codes;
mod cleanup;
mod index_keys;
mod introspection;
mod keyring;
mod keys;
mod lifecycle;
mod pkce;
mod revocation;
mod service_sessions;
mod tokens;

use crate::{errors::*, traits::*, types::*, EventPublisher, NoOpEventPublisher};
use async_trait::async_trait;
use keyring::KeyRing;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::RwLock;
use uuid::Uuid;
use zeroize::Zeroizing;
use zid_identity_core::IdentityCore;
use zid_storage::{column_families::*, Storage};

pub use authorization_codes::{AUTHORIZATION_CODE_TTL_SECS, MAX_CLIENT_TOKEN_TTL_SECS};
pub use cleanup::SessionCleanupStats;
pub use pkce::{is_valid_code_challenge, s256_challenge, verify_pkce};
pub use tokens::{base64_url_encode, generate_random_bytes, sha256};

/// Session manager service implementation
pub struct SessionService<S: Storage, I: IdentityCore, E: EventPublisher> {
    pub(super) storage: Arc<S>,
    pub(super) identity_core: Arc<I>,
    pub(super) event_publisher: Arc<E>,
    pub(super) issuer: String,
    pub(super) default_audience: Vec<String>,
    /// Audiences of registered OAuth clients (e.g. `z-billing`). Tokens for
    /// them are accepted only where a caller asks for any audience
    /// ([`SessionService::introspect_token_any_audience`]), never by the
    /// default verification behind the account API.
    pub(super) client_audiences: Vec<String>,
    /// Registered service identities and their one audience each
    /// (`SERVICE_CLIENTS`). Like client audiences, their tokens are
    /// accepted only where a caller asks for any audience.
    pub(super) service_clients: Vec<ServiceClientGrant>,
    pub(super) access_token_ttl: u64,  // seconds
    pub(super) refresh_token_ttl: u64, // seconds
    /// Snapshot of the stored signing keys, reloaded so that rotations made
    /// by other instances are seen.
    key_ring: Arc<RwLock<KeyRing>>,
    /// Token-signing purpose key: derives JWT seeds and seals their private
    /// keys. Never the service master key itself.
    pub(super) token_signing_key: Zeroizing<[u8; 32]>,
}

impl<S: Storage, I: IdentityCore, E: EventPublisher> Drop for SessionService<S, I, E> {
    fn drop(&mut self) {
        // Zeroizing will automatically zero the key on drop
    }
}

impl<S: Storage, I: IdentityCore> SessionService<S, I, NoOpEventPublisher> {
    /// Create a new session service with no event publisher
    pub fn new(
        storage: Arc<S>,
        identity_core: Arc<I>,
        token_signing_key: [u8; 32],
        issuer: String,
        default_audience: Vec<String>,
    ) -> Self {
        Self::with_event_publisher(
            storage,
            identity_core,
            Arc::new(NoOpEventPublisher),
            token_signing_key,
            issuer,
            default_audience,
            900,     // Default: 15 minutes for access token
            2592000, // Default: 30 days for refresh token
        )
    }
}

impl<S: Storage, I: IdentityCore, E: EventPublisher> SessionService<S, I, E> {
    /// Create a new session service with custom event publisher
    #[allow(clippy::too_many_arguments)]
    pub fn with_event_publisher(
        storage: Arc<S>,
        identity_core: Arc<I>,
        event_publisher: Arc<E>,
        token_signing_key: [u8; 32],
        issuer: String,
        default_audience: Vec<String>,
        access_token_ttl: u64,
        refresh_token_ttl: u64,
    ) -> Self {
        Self {
            storage,
            identity_core,
            event_publisher,
            issuer,
            default_audience,
            client_audiences: Vec::new(),
            service_clients: Vec::new(),
            access_token_ttl,
            refresh_token_ttl,
            key_ring: Arc::new(RwLock::new(KeyRing::from_rows(Vec::new(), Instant::now()))),
            token_signing_key: Zeroizing::new(token_signing_key),
        }
    }

    /// Accept and issue tokens for these registered client audiences too.
    /// The default audience is never one of them.
    #[must_use]
    pub fn with_client_audiences(mut self, audiences: Vec<String>) -> Self {
        self.client_audiences = audiences
            .into_iter()
            .filter(|audience| !self.default_audience.contains(audience))
            .collect();
        self
    }

    /// Let these service identities sign in for their audience
    /// ([`SessionService::create_service_session`]). A grant for the
    /// default audience is dropped: a service token must never double as a
    /// full zauth token.
    #[must_use]
    pub fn with_service_clients(mut self, grants: Vec<ServiceClientGrant>) -> Self {
        self.service_clients = grants
            .into_iter()
            .filter(|grant| !self.default_audience.contains(&grant.audience))
            .collect();
        self
    }

    /// Load the signing keys, creating the first one if storage has none.
    pub async fn initialize(&self) -> Result<()> {
        self.ensure_signing_key().await
    }

    /// Get refresh token record
    pub(super) async fn get_refresh_token_record(
        &self,
        token_hash: &[u8; 32],
    ) -> Result<RefreshTokenRecord> {
        let record: RefreshTokenRecord = self
            .storage
            .get(CF_REFRESH_TOKENS, token_hash)
            .await?
            .ok_or(SessionError::RefreshTokenNotFound)?;

        Ok(record)
    }

    /// Replace `current` with `updated` only if the stored record is still
    /// exactly `current`; `false` if another writer changed it first.
    pub(super) async fn swap_refresh_token_record(
        &self,
        current: &RefreshTokenRecord,
        updated: &RefreshTokenRecord,
    ) -> Result<bool> {
        Ok(self
            .storage
            .compare_and_swap(CF_REFRESH_TOKENS, &current.token_hash, current, updated)
            .await?)
    }
}

#[async_trait]
impl<S: Storage, I: IdentityCore, E: EventPublisher> SessionManager for SessionService<S, I, E> {
    async fn create_session(
        &self,
        identity_id: Uuid,
        machine_id: Uuid,
        namespace_id: Uuid,
        capabilities: Vec<String>,
        scope: Vec<String>,
    ) -> Result<SessionTokens> {
        self.create_session_internal(identity_id, machine_id, namespace_id, capabilities, scope)
            .await
    }

    async fn refresh_session(
        &self,
        refresh_token: String,
        session_id: Uuid,
        machine_id: Uuid,
    ) -> Result<SessionTokens> {
        self.refresh_session_internal(refresh_token, session_id, machine_id)
            .await
    }

    async fn revoke_session(&self, session_id: Uuid) -> Result<()> {
        self.revoke_session_internal(session_id).await
    }

    async fn revoke_all_sessions(&self, identity_id: Uuid) -> Result<()> {
        self.revoke_all_sessions_internal(identity_id).await
    }

    async fn revoke_token_family(&self, token_family_id: Uuid) -> Result<()> {
        self.revoke_token_family_internal(token_family_id).await
    }

    async fn get_session(&self, session_id: Uuid) -> Result<Session> {
        self.get_session_internal(session_id).await
    }

    async fn introspect_token(
        &self,
        token: String,
        audience: Option<String>,
    ) -> Result<TokenIntrospection> {
        self.introspect_token_internal(token, audience).await
    }

    async fn get_jwks(&self) -> Result<JwksResponse> {
        self.get_jwks_internal().await
    }

    async fn rotate_signing_key(&self) -> Result<String> {
        self.rotate_signing_key_internal().await
    }
}
