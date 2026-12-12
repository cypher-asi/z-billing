use anyhow::{Context, Result};
use std::net::{IpAddr, SocketAddr};
#[cfg(feature = "rocksdb")]
use std::path::PathBuf;
use zid_storage::PostgresConfig;

use crate::database_config::storage_config_from_env;

/// OAuth provider configuration
#[derive(Clone)]
pub struct OAuthProviderConfig {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
}

// Custom Debug implementation to prevent secret leakage
impl std::fmt::Debug for OAuthProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthProviderConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &"[REDACTED]")
            .field("redirect_uri", &self.redirect_uri)
            .finish()
    }
}

/// Server configuration
///
/// `Debug` is written by hand so the service master key never reaches logs;
/// the other secrets (OAuth client secrets, database URLs, the email API
/// key) redact themselves in their own `Debug`.
#[derive(Clone)]
pub struct Config {
    /// Address to bind the server to
    pub bind_address: SocketAddr,

    /// Where records are stored (Postgres for deployed servers)
    pub storage: StorageConfig,

    /// Service master key (hex-encoded 32 bytes)
    pub service_master_key: [u8; 32],

    /// JWT issuer
    pub jwt_issuer: String,

    /// JWT audience
    pub jwt_audience: String,

    /// Access token expiry (seconds)
    pub access_token_expiry: u64,

    /// Refresh token expiry (seconds)
    pub refresh_token_expiry: u64,

    /// OAuth provider configurations
    pub oauth_google: Option<OAuthProviderConfig>,
    pub oauth_x: Option<OAuthProviderConfig>,
    pub oauth_epic: Option<OAuthProviderConfig>,

    /// CORS allowed origins (comma-separated list)
    pub cors_allowed_origins: Vec<String>,

    /// Trusted proxy IP addresses (for X-Forwarded-For validation)
    /// Only requests from these IPs will have their X-Forwarded-For header trusted
    pub trusted_proxies: Vec<IpAddr>,

    /// Hosting-specific switches (integrations, client IP header)
    pub deployment: crate::deployment::DeploymentConfig,

    /// Domain, chains and nonce lifetime of wallet sign-in messages
    pub wallet_auth: zid_methods::WalletAuthConfig,

    /// Email provider and link base for verification and reset emails
    pub email: crate::email::EmailConfig,

    /// Apps that may use `/oauth/authorize` (`OAUTH_CLIENTS`)
    pub oauth_clients: crate::oauth_clients::OAuthClients,

    /// Services that sign in for another service's audience
    /// (`SERVICE_CLIENTS`, e.g. aura-gateway for `z-billing`)
    pub service_clients: crate::service_clients::ServiceClients,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Destructured so a new field cannot be added without deciding here
        // whether it is a secret.
        let Config {
            bind_address,
            storage,
            service_master_key: _,
            jwt_issuer,
            jwt_audience,
            access_token_expiry,
            refresh_token_expiry,
            oauth_google,
            oauth_x,
            oauth_epic,
            cors_allowed_origins,
            trusted_proxies,
            deployment,
            wallet_auth,
            email,
            oauth_clients,
            service_clients,
        } = self;
        f.debug_struct("Config")
            .field("bind_address", bind_address)
            .field("storage", storage)
            .field("service_master_key", &"[REDACTED]")
            .field("jwt_issuer", jwt_issuer)
            .field("jwt_audience", jwt_audience)
            .field("access_token_expiry", access_token_expiry)
            .field("refresh_token_expiry", refresh_token_expiry)
            .field("oauth_google", oauth_google)
            .field("oauth_x", oauth_x)
            .field("oauth_epic", oauth_epic)
            .field("cors_allowed_origins", cors_allowed_origins)
            .field("trusted_proxies", trusted_proxies)
            .field("deployment", deployment)
            .field("wallet_auth", wallet_auth)
            .field("email", email)
            .field("oauth_clients", oauth_clients)
            .field("service_clients", service_clients)
            .finish()
    }
}

/// Where the server keeps its records, selected by `STORAGE_BACKEND` or
/// inferred from `DATABASE_URL` (see `database_config`): Postgres with
/// application-level encryption (hosted), RocksDB (desktop and self-hosted)
/// or memory (dev only). See `zid_storage` for the design.
///
/// Builds without the `rocksdb` feature (the hosted Vercel image) have no
/// RocksDB variant, so they refuse to start when RocksDB is selected.
#[derive(Debug, Clone)]
pub enum StorageConfig {
    /// Postgres (Neon in production), from the `DATABASE_*` variables.
    Postgres(PostgresConfig),
    /// RocksDB directory: desktop embedded server and self-hosted servers.
    #[cfg(feature = "rocksdb")]
    RocksDb(PathBuf),
    /// Encrypted records held in memory; nothing survives a restart.
    /// Only with `RUN_MODE=dev`.
    Memory,
}

/// Runtime mode selection for safety-sensitive defaults
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    Dev,
    Prod,
}

impl RunMode {
    fn from_env() -> Result<Self> {
        let raw = std::env::var("RUN_MODE").unwrap_or_else(|_| "prod".to_string());
        match raw.to_lowercase().as_str() {
            "dev" | "development" => Ok(Self::Dev),
            "prod" | "production" => Ok(Self::Prod),
            _ => anyhow::bail!("Invalid RUN_MODE: {} (expected dev or prod)", raw),
        }
    }
}

impl Config {
    /// Load configuration from environment variables
    pub fn from_env() -> Result<Self> {
        let run_mode = RunMode::from_env()?;

        let bind_address = Self::load_bind_address()?;
        let storage = storage_config_from_env(|name| std::env::var(name).ok())?;
        let service_master_key = Self::load_service_master_key(run_mode)?;
        let jwt_issuer = Self::load_jwt_issuer();
        let jwt_audience = Self::load_jwt_audience();
        let access_token_expiry = Self::load_access_token_expiry()?;
        let refresh_token_expiry = Self::load_refresh_token_expiry()?;
        let (oauth_google, oauth_x, oauth_epic) = Self::load_oauth_configs();
        let cors_allowed_origins = Self::load_cors_allowed_origins();
        let trusted_proxies = Self::load_trusted_proxies();
        let oauth_clients = crate::oauth_clients::OAuthClients::from_env(&jwt_audience)?;
        let service_clients = crate::service_clients::ServiceClients::from_env(&jwt_audience)?;

        Ok(Config {
            bind_address,
            storage,
            service_master_key,
            jwt_issuer,
            jwt_audience,
            access_token_expiry,
            refresh_token_expiry,
            oauth_google,
            oauth_x,
            oauth_epic,
            cors_allowed_origins,
            trusted_proxies,
            deployment: crate::deployment::DeploymentConfig::from_env()?,
            wallet_auth: crate::wallet_auth_config::wallet_auth_config_from_env()?,
            email: crate::email::EmailConfig::from_lookup(
                |name| std::env::var(name).ok(),
                run_mode == RunMode::Dev,
            )?,
            oauth_clients,
            service_clients,
        })
    }

    /// Only the storage settings, for commands that need nothing else
    /// (`zid-server --migrate`).
    pub fn storage_from_env() -> Result<StorageConfig> {
        storage_config_from_env(|name| std::env::var(name).ok())
    }

    fn load_bind_address() -> Result<SocketAddr> {
        bind_address_from(
            std::env::var("BIND_ADDRESS").ok(),
            std::env::var("PORT").ok(),
        )
    }

    fn load_service_master_key(run_mode: RunMode) -> Result<[u8; 32]> {
        match std::env::var("SERVICE_MASTER_KEY") {
            Ok(hex_key) => parse_service_master_key(&hex_key),
            Err(_) => {
                if run_mode != RunMode::Dev {
                    anyhow::bail!("SERVICE_MASTER_KEY must be set when RUN_MODE is prod");
                }

                // Generate a random key in dev mode only
                use rand::RngCore;
                let mut key = [0u8; 32];
                rand::thread_rng().fill_bytes(&mut key);

                eprintln!("⚠️  WARNING: SERVICE_MASTER_KEY not set - generated a dev-only key");
                eprintln!("⚠️  This key is only valid for this session!");
                eprintln!("⚠️  For production, set SERVICE_MASTER_KEY environment variable.");
                eprintln!();

                Ok(key)
            }
        }
    }

    fn load_jwt_issuer() -> String {
        std::env::var("JWT_ISSUER").unwrap_or_else(|_| "https://zid.zero.tech".to_string())
    }

    fn load_jwt_audience() -> String {
        std::env::var("JWT_AUDIENCE").unwrap_or_else(|_| "zero-vault".to_string())
    }

    fn load_access_token_expiry() -> Result<u64> {
        std::env::var("ACCESS_TOKEN_EXPIRY_SECONDS")
            .unwrap_or_else(|_| "900".to_string()) // 15 minutes
            .parse()
            .map_err(Into::into)
    }

    fn load_refresh_token_expiry() -> Result<u64> {
        std::env::var("REFRESH_TOKEN_EXPIRY_SECONDS")
            .unwrap_or_else(|_| "2592000".to_string()) // 30 days
            .parse()
            .map_err(Into::into)
    }

    fn load_oauth_configs() -> (
        Option<OAuthProviderConfig>,
        Option<OAuthProviderConfig>,
        Option<OAuthProviderConfig>,
    ) {
        (
            Self::load_oauth_config(
                "OAUTH_GOOGLE_CLIENT_ID",
                "OAUTH_GOOGLE_CLIENT_SECRET",
                "OAUTH_GOOGLE_REDIRECT_URI",
            ),
            Self::load_oauth_config(
                "OAUTH_X_CLIENT_ID",
                "OAUTH_X_CLIENT_SECRET",
                "OAUTH_X_REDIRECT_URI",
            ),
            Self::load_oauth_config(
                "OAUTH_EPIC_CLIENT_ID",
                "OAUTH_EPIC_CLIENT_SECRET",
                "OAUTH_EPIC_REDIRECT_URI",
            ),
        )
    }

    fn load_oauth_config(
        client_id_key: &str,
        client_secret_key: &str,
        redirect_uri_key: &str,
    ) -> Option<OAuthProviderConfig> {
        // A variable set to an empty value counts as unset, so a blank
        // secret in the deployment leaves the provider "not configured"
        // instead of sending empty credentials to the provider.
        let read = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let client_id = read(client_id_key)?;
        let client_secret = read(client_secret_key)?;
        let redirect_uri = read(redirect_uri_key)?;
        Some(OAuthProviderConfig {
            client_id,
            client_secret,
            redirect_uri,
        })
    }

    fn load_cors_allowed_origins() -> Vec<String> {
        std::env::var("CORS_ALLOWED_ORIGINS")
            .unwrap_or_else(|_| "http://localhost:3000".to_string())
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }

    fn load_trusted_proxies() -> Vec<IpAddr> {
        // Format: comma-separated list of IP addresses
        // Example: "10.0.0.1,172.16.0.1,192.168.1.1"
        std::env::var("TRUSTED_PROXIES")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .filter_map(|s| {
                s.parse::<IpAddr>().ok().or_else(|| {
                    eprintln!("Warning: Invalid IP address in TRUSTED_PROXIES: {}", s);
                    None
                })
            })
            .collect()
    }
}

/// Decode `SERVICE_MASTER_KEY`. Surrounding whitespace is ignored: values
/// piped into `vercel env add` or pasted into a dashboard often keep a
/// trailing newline, which would otherwise stop the server at startup with
/// a bare "Odd number of digits". The key itself is never echoed.
fn parse_service_master_key(raw: &str) -> Result<[u8; 32]> {
    let hex_key = raw.trim();
    let bytes = hex::decode(hex_key).map_err(|e| {
        anyhow::anyhow!(
            "SERVICE_MASTER_KEY is not valid hex ({e}); expected 64 hex chars, got {} chars",
            hex_key.len()
        )
    })?;
    bytes.try_into().map_err(|bytes: Vec<u8>| {
        anyhow::anyhow!(
            "SERVICE_MASTER_KEY must be 32 bytes (64 hex chars), got {} bytes",
            bytes.len()
        )
    })
}

/// `BIND_ADDRESS` wins; else `PORT` (set by hosting platforms) binds all
/// interfaces on that port; else the local default `127.0.0.1:9999`.
fn bind_address_from(bind_address: Option<String>, port: Option<String>) -> Result<SocketAddr> {
    let non_empty = |value: Option<String>| value.filter(|v| !v.trim().is_empty());
    if let Some(address) = non_empty(bind_address) {
        return address
            .trim()
            .parse()
            .with_context(|| format!("BIND_ADDRESS is not a socket address: {address}"));
    }
    if let Some(port) = non_empty(port) {
        let port: u16 = port
            .trim()
            .parse()
            .with_context(|| format!("PORT is not a port number: {port}"))?;
        return Ok(SocketAddr::from(([0, 0, 0, 0], port)));
    }
    Ok(SocketAddr::from(([127, 0, 0, 1], 9999)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_address_prefers_bind_address_then_port() {
        let some = |v: &str| Some(v.to_string());
        let cases = [
            (None, None, "127.0.0.1:9999"),
            (None, some("3000"), "0.0.0.0:3000"),
            (some("127.0.0.1:8080"), some("3000"), "127.0.0.1:8080"),
            (some(""), some("3000"), "0.0.0.0:3000"),
        ];
        for (bind, port, expected) in cases {
            let address = bind_address_from(bind, port).unwrap();
            assert_eq!(address.to_string(), expected);
        }
        assert!(bind_address_from(None, some("http")).is_err());
        assert!(bind_address_from(some("nope"), None).is_err());
    }

    #[test]
    fn service_master_key_ignores_surrounding_whitespace() {
        let hex_key = "ab".repeat(32);
        for raw in [
            hex_key.clone(),
            format!("{hex_key}\n"),
            format!(" {hex_key}\r\n"),
        ] {
            assert_eq!(parse_service_master_key(&raw).unwrap(), [0xab; 32]);
        }
    }

    #[test]
    fn service_master_key_errors_name_the_variable_not_the_value() {
        for raw in ["zz".repeat(32), "abc".into(), "ab".repeat(31)] {
            let message = parse_service_master_key(&raw).unwrap_err().to_string();
            assert!(message.contains("SERVICE_MASTER_KEY"), "{message}");
            assert!(!message.contains(&raw), "{message}");
        }
    }

    #[test]
    fn test_oauth_provider_config_debug_redacts_secret() {
        let config = OAuthProviderConfig {
            client_id: "test_client_id".to_string(),
            client_secret: "super_secret_key_67890".to_string(),
            redirect_uri: "https://example.com/callback".to_string(),
        };

        let debug_output = format!("{:?}", config);

        // Secret should be redacted
        assert!(!debug_output.contains("super_secret_key_67890"));
        assert!(debug_output.contains("[REDACTED]"));

        // Other fields should be visible
        assert!(debug_output.contains("test_client_id"));
        assert!(debug_output.contains("https://example.com/callback"));
    }

    #[test]
    fn config_debug_redacts_secrets() {
        let key = [0xab; 32];
        let storage = StorageConfig::Postgres(PostgresConfig::new(
            "postgres://zid:db-password-123@db.example/zid",
        ));
        let mut config = crate::embedded_config("127.0.0.1:0".parse().unwrap(), key, storage);
        config.oauth_google = Some(OAuthProviderConfig {
            client_id: "google-client".into(),
            client_secret: "google-secret-456".into(),
            redirect_uri: "https://zauth.zero.tech/oauth/google/callback".into(),
        });

        let debug_output = format!("{config:?}");

        for secret in [
            hex::encode(key).as_str(),
            "db-password-123",
            "google-secret-456",
        ] {
            assert!(!debug_output.contains(secret), "{debug_output}");
        }
        assert!(!debug_output.contains("171, 171"), "{debug_output}");
        assert!(debug_output.contains("service_master_key: \"[REDACTED]\""));
        assert!(debug_output.contains("google-client"));
    }
}
