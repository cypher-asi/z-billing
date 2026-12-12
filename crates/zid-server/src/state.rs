use anyhow::{Context, Result};
use std::sync::Arc;
use zid_identity_core::IdentityCoreService;
use zid_integrations::IntegrationsService;
use zid_methods::AuthMethodsService;
use zid_policy::PolicyEngineImpl;
use zid_sessions::SessionService;
use zid_storage::{AnyStorage, EncryptedStorage};

use crate::config::{Config, StorageConfig};
use crate::events::{IdentityEventBridge, SessionEventBridge};
use crate::log_privacy::LogPseudonyms;
use crate::opaque_setup::load_or_generate_opaque_setup;
use crate::service_keys::ServiceKeys;
use crate::stream_slots::StreamSlots;

/// Type alias for the policy engine with the server's storage
pub type PolicyEngine = PolicyEngineImpl<AnyStorage>;

/// Type alias for identity service with standard dependencies
pub type IdentityService = IdentityCoreService<PolicyEngine, IdentityEventBridge, AnyStorage>;

/// Type alias for the session service with standard dependencies
pub type Sessions = SessionService<AnyStorage, IdentityService, SessionEventBridge>;

/// Application state shared across all handlers
#[derive(Clone)]
pub struct AppState {
    /// Server configuration for admin/ops endpoints and diagnostics.
    pub config: Config,
    /// Direct storage handle for health checks and admin queries.
    pub storage: Arc<AnyStorage>,
    pub identity_service: Arc<IdentityService>,
    pub auth_service: Arc<AuthMethodsService<IdentityService, PolicyEngine, AnyStorage>>,
    pub session_service: Arc<Sessions>,
    pub integrations_service: Arc<IntegrationsService<AnyStorage>>,
    /// Policy engine handle for policy-aware endpoints.
    pub policy_engine: Arc<PolicyEngine>,
    /// Sends verification and password-reset emails.
    pub mailer: crate::email::Mailer,
    /// Keyed pseudonyms for emails and IP addresses in logs.
    pub(crate) log_pseudonyms: LogPseudonyms,
    /// Open event streams per integration service, capped.
    pub(crate) event_stream_slots: Arc<StreamSlots>,
}

/// Open the configured backend (see [`StorageConfig`]). For Postgres this
/// builds the pool and, unless disabled in the config, applies migrations
/// first under an advisory lock (safe when instances start together).
pub async fn open_storage(config: &Config) -> Result<AnyStorage> {
    let cipher = ServiceKeys::new(&config.service_master_key).storage_cipher()?;
    let storage = match &config.storage {
        StorageConfig::Postgres(postgres) => EncryptedStorage::postgres(postgres, cipher).await?,
        // A directory written by an earlier release (plaintext) is migrated
        // to the encrypted format once, on this open.
        #[cfg(feature = "rocksdb")]
        StorageConfig::RocksDb(path) => EncryptedStorage::rocksdb(path, cipher).await?,
        StorageConfig::Memory => {
            tracing::warn!("STORAGE_BACKEND=memory: nothing is persisted (dev only)");
            EncryptedStorage::in_memory(cipher)
        }
    };
    tracing::info!(backend = storage.backend_name(), "Storage opened");
    Ok(storage)
}

/// Apply the database schema migrations only (`zid-server --migrate`, for a
/// deploy step or an operator). Postgres migrations take an advisory lock, so
/// this is safe while instances are starting. Local backends have no schema
/// to migrate.
pub async fn migrate_database(storage: &StorageConfig) -> Result<()> {
    match storage {
        StorageConfig::Postgres(postgres) => {
            zid_storage::migrate(postgres).await?;
            tracing::info!("Postgres migrations applied");
        }
        #[cfg(feature = "rocksdb")]
        StorageConfig::RocksDb(path) => {
            tracing::info!(
                path = %path.display(),
                "RocksDB has no schema migrations; its format migration runs when the server opens it"
            );
        }
        StorageConfig::Memory => tracing::info!("Memory storage has no schema migrations"),
    }
    Ok(())
}

fn oauth_configs(config: &Config) -> zid_methods::OAuthConfigs {
    let convert = |c: &crate::config::OAuthProviderConfig| zid_methods::OAuthProviderConfig {
        client_id: c.client_id.clone(),
        client_secret: c.client_secret.clone(),
        redirect_uri: c.redirect_uri.clone(),
    };
    zid_methods::OAuthConfigs {
        google: config.oauth_google.as_ref().map(convert),
        x: config.oauth_x.as_ref().map(convert),
        epic_games: config.oauth_epic.as_ref().map(convert),
    }
}

impl AppState {
    pub async fn new(config: Config) -> Result<Self> {
        let keys = ServiceKeys::new(&config.service_master_key);
        let storage = Arc::new(open_storage(&config).await?);

        let policy_engine = init_policy_engine(&storage);
        let integrations_service = Arc::new(
            IntegrationsService::new(storage.clone())
                .with_http_loopback_webhooks(config.deployment.webhook_allow_http_loopback),
        );

        let identity_service = Arc::new(
            IdentityCoreService::new(
                policy_engine.clone(),
                Arc::new(IdentityEventBridge::new(integrations_service.clone())),
                storage.clone(),
            )
            .with_managed_keys(keys.managed_identity_keyring()?),
        );

        let opaque_kek = keys.opaque_setup_kek()?;
        let opaque_server_setup =
            load_or_generate_opaque_setup(storage.as_ref(), &opaque_kek).await?;
        // After the setup: it is the first read, and names a wrong master key.
        identity_service
            .migrate_managed_identity_keys()
            .await
            .context("migrating managed identity keys")?;

        let auth_service = Arc::new(
            AuthMethodsService::with_oauth_configs(
                identity_service.clone(),
                policy_engine.clone(),
                storage.clone(),
                oauth_configs(&config),
                Arc::new(opaque_server_setup),
            )
            .with_wallet_auth_config(config.wallet_auth.clone()),
        );

        let session_service = Arc::new(
            SessionService::with_event_publisher(
                storage.clone(),
                identity_service.clone(),
                Arc::new(SessionEventBridge::new(
                    integrations_service.clone(),
                    storage.clone(),
                )),
                *keys.token_signing_key()?,
                config.jwt_issuer.clone(),
                vec![config.jwt_audience.clone()],
                config.access_token_expiry,
                config.refresh_token_expiry,
            )
            .with_client_audiences(config.oauth_clients.audiences())
            .with_service_clients(config.service_clients.grants()),
        );
        session_service.initialize().await?;

        let mailer = crate::email::Mailer::from_config(&config.email)
            .with_status_store(Arc::clone(&storage));
        let log_pseudonyms = LogPseudonyms::from_master_key(&config.service_master_key)?;

        Ok(AppState {
            mailer,
            log_pseudonyms,
            config,
            storage,
            identity_service,
            auth_service,
            session_service,
            integrations_service,
            policy_engine,
            event_stream_slots: Arc::new(StreamSlots::from_env()),
        })
    }
}

/// Policy engine over the shared storage. Rate limits are read per key when
/// a request needs them, so nothing is loaded here and cold starts stay fast.
fn init_policy_engine(storage: &Arc<AnyStorage>) -> Arc<PolicyEngine> {
    Arc::new(PolicyEngineImpl::new(Arc::clone(storage)))
}
