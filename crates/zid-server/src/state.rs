use anyhow::{Context, Result};
use async_trait::async_trait;
use std::sync::Arc;
use zid_identity_core::IdentityCoreService;
use zid_integrations::IntegrationsService;
use zid_methods::AuthMethodsService;
use zid_policy::PolicyEngineImpl;
use zid_sessions::{NoOpEventPublisher, SessionService};
#[cfg(feature = "rocksdb")]
use zid_storage::RocksDbStorage;
use zid_storage::{AnyStorage, EncryptedStorage};

use crate::config::{Config, StorageConfig};
use crate::log_privacy::LogPseudonyms;
use crate::opaque_setup::load_or_generate_opaque_setup;
use crate::service_keys::ServiceKeys;

/// No-op event publisher for identity core (we'll use integrations for real events)
#[derive(Clone)]
pub struct IdentityNoOpPublisher;

#[async_trait]
impl zid_identity_core::EventPublisher for IdentityNoOpPublisher {
    async fn publish(
        &self,
        _event: zid_identity_core::RevocationEvent,
    ) -> zid_identity_core::Result<()> {
        Ok(())
    }
}

/// Type alias for the policy engine with the server's storage
pub type PolicyEngine = PolicyEngineImpl<AnyStorage>;

/// Type alias for identity service with standard dependencies
pub type IdentityService = IdentityCoreService<PolicyEngine, IdentityNoOpPublisher, AnyStorage>;

/// Application state shared across all handlers
#[derive(Clone)]
pub struct AppState {
    /// Server configuration for admin/ops endpoints and diagnostics.
    pub config: Config,
    /// Direct storage handle for health checks and admin queries.
    pub storage: Arc<AnyStorage>,
    pub identity_service: Arc<IdentityService>,
    pub auth_service: Arc<AuthMethodsService<IdentityService, PolicyEngine, AnyStorage>>,
    pub session_service: Arc<SessionService<AnyStorage, IdentityService, NoOpEventPublisher>>,
    pub integrations_service: Arc<IntegrationsService<AnyStorage>>,
    /// Policy engine handle for policy-aware endpoints.
    pub policy_engine: Arc<PolicyEngine>,
    /// Sends verification and password-reset emails.
    pub mailer: crate::email::Mailer,
    /// Keyed pseudonyms for emails and IP addresses in logs.
    pub(crate) log_pseudonyms: LogPseudonyms,
}

/// Open the configured backend (see [`StorageConfig`]). For Postgres this
/// builds the pool and, unless disabled in the config, applies migrations
/// first under an advisory lock (safe when instances start together).
pub async fn open_storage(config: &Config) -> Result<AnyStorage> {
    let storage = match &config.storage {
        StorageConfig::Postgres(postgres) => {
            let cipher = ServiceKeys::new(&config.service_master_key).storage_cipher()?;
            AnyStorage::Encrypted(EncryptedStorage::postgres(postgres, cipher).await?)
        }
        #[cfg(feature = "rocksdb")]
        StorageConfig::RocksDb(path) => {
            let path = path.clone();
            let db = tokio::task::spawn_blocking(move || RocksDbStorage::open(path)).await??;
            AnyStorage::RocksDb(db)
        }
        StorageConfig::Memory => {
            let cipher = ServiceKeys::new(&config.service_master_key).storage_cipher()?;
            tracing::warn!("STORAGE_BACKEND=memory: nothing is persisted (dev only)");
            AnyStorage::Encrypted(EncryptedStorage::in_memory(cipher))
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
            tracing::info!(path = %path.display(), "RocksDB has no schema migrations");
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

        let policy_engine = init_policy_engine(&storage).await;

        let identity_service = Arc::new(
            IdentityCoreService::new(
                policy_engine.clone(),
                Arc::new(IdentityNoOpPublisher),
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

        let session_service = Arc::new(SessionService::with_event_publisher(
            storage.clone(),
            identity_service.clone(),
            Arc::new(NoOpEventPublisher),
            *keys.token_signing_key()?,
            config.jwt_issuer.clone(),
            vec![config.jwt_audience.clone()],
            config.access_token_expiry,
            config.refresh_token_expiry,
        ));
        session_service.initialize().await?;

        let integrations_service = Arc::new(IntegrationsService::new(storage.clone()));

        let mailer = crate::email::Mailer::from_config(&config.email);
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
        })
    }
}

/// Policy engine with persistent reputation and rate limits; loading their
/// state from storage prevents a rate-limit bypass via restart.
async fn init_policy_engine(storage: &Arc<AnyStorage>) -> Arc<PolicyEngine> {
    let policy_engine = Arc::new(PolicyEngineImpl::new(Arc::clone(storage)));
    if let Err(e) = policy_engine.initialize().await {
        tracing::warn!(error = %e, "Failed to initialize policy engine, continuing with fresh state");
    }
    policy_engine
}
