//! Connection settings for the Postgres backend.
//!
//! TLS policy: see [`super::tls`]. Any host other than loopback is forced to
//! `sslmode=verify-full` unless it is the host named in
//! [`PostgresConfig::plaintext_host`], an explicit opt-in for local proofs.

use super::tls::{ssl_mode_for, PlaintextHost};
use crate::errors::{Result, StorageError};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use std::str::FromStr;
use std::time::Duration;

/// Default maximum pool size; small because each serverless instance serves
/// few concurrent requests and Neon's pooler multiplexes behind it.
pub const DEFAULT_MAX_CONNECTIONS: u32 = 5;
const DEFAULT_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_MAX_LIFETIME: Duration = Duration::from_secs(60);
const DEFAULT_OPERATION_TIMEOUT: Duration = Duration::from_secs(15);
const APPLICATION_NAME: &str = "zid-server";

/// How to reach Postgres and size the pool.
#[derive(Clone)]
pub struct PostgresConfig {
    /// Connection URL for the pool (Neon: the pooled `DATABASE_URL`).
    pub url: String,
    /// Direct (unpooled) URL for migrations (Neon: `DATABASE_URL_UNPOOLED`).
    /// Falls back to `url`, which must then not be a Neon pooler host.
    pub migration_url: Option<String>,
    /// Upper bound on open connections per process.
    pub max_connections: u32,
    /// Longest wait for a connection, including a cold Neon compute waking up.
    pub acquire_timeout: Duration,
    /// Idle connections are closed after this long.
    pub idle_timeout: Duration,
    /// Connections are recycled after this long, so frozen serverless
    /// instances do not hold stale connections for long.
    pub max_lifetime: Duration,
    /// Deadline for each storage operation (one query or one batch).
    pub operation_timeout: Duration,
    /// Run the embedded migrations when connecting.
    pub migrate_on_connect: bool,
    /// Opt-in: the one private host allowed to keep the URL's `sslmode`
    /// instead of the forced `verify-full`. Every URL in use must then point
    /// at it. `None` (the default) for any hosted deployment.
    pub plaintext_host: Option<PlaintextHost>,
}

impl std::fmt::Debug for PostgresConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgresConfig")
            .field("url", &"[REDACTED]")
            .field(
                "migration_url",
                &self.migration_url.as_ref().map(|_| "[REDACTED]"),
            )
            .field("max_connections", &self.max_connections)
            .field("acquire_timeout", &self.acquire_timeout)
            .field("idle_timeout", &self.idle_timeout)
            .field("max_lifetime", &self.max_lifetime)
            .field("operation_timeout", &self.operation_timeout)
            .field("migrate_on_connect", &self.migrate_on_connect)
            .field("plaintext_host", &self.plaintext_host)
            .finish()
    }
}

impl PostgresConfig {
    /// Settings for `url` with the serverless defaults.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            migration_url: None,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            acquire_timeout: DEFAULT_ACQUIRE_TIMEOUT,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            max_lifetime: DEFAULT_MAX_LIFETIME,
            operation_timeout: DEFAULT_OPERATION_TIMEOUT,
            migrate_on_connect: true,
            plaintext_host: None,
        }
    }

    /// A lazily connecting pool over [`PostgresConfig::url`].
    pub(crate) fn pool(&self) -> Result<PgPool> {
        if self.max_connections == 0 {
            return Err(StorageError::Config(
                "max_connections must be at least 1".into(),
            ));
        }
        let options = connect_options(&self.url, self.plaintext_host.as_ref())?;
        Ok(PgPoolOptions::new()
            .max_connections(self.max_connections)
            .min_connections(0)
            .acquire_timeout(self.acquire_timeout)
            .idle_timeout(Some(self.idle_timeout))
            .max_lifetime(Some(self.max_lifetime))
            .test_before_acquire(true)
            .connect_lazy_with(options))
    }

    /// Options for the migration connection; refuses a Neon pooler host,
    /// where session advisory locks are not reliable.
    pub(crate) fn migration_options(&self) -> Result<PgConnectOptions> {
        let url = self.migration_url.as_deref().unwrap_or(&self.url);
        let options = connect_options(url, self.plaintext_host.as_ref())?;
        if is_pooler_host(options.get_host()) {
            return Err(StorageError::Config(
                "migrations need a direct connection: set DATABASE_URL_UNPOOLED to Neon's \
                 unpooled URL"
                    .into(),
            ));
        }
        Ok(options)
    }
}

/// Parse `url` and apply the TLS policy and pooler-safe statement handling.
pub(crate) fn connect_options(
    url: &str,
    plaintext_host: Option<&PlaintextHost>,
) -> Result<PgConnectOptions> {
    // The parse error is not echoed: it could quote the URL and its password.
    let options = PgConnectOptions::from_str(url)
        .map_err(|_| StorageError::Config("DATABASE_URL is not a valid Postgres URL".into()))?;
    let ssl_mode = ssl_mode_for(options.get_host(), options.get_ssl_mode(), plaintext_host)?;
    let options = options.ssl_mode(ssl_mode);
    // Unnamed statements only: named ones break behind PgBouncer in
    // transaction mode, which Neon's pooled endpoint uses.
    Ok(options
        .statement_cache_capacity(0)
        .application_name(APPLICATION_NAME))
}

fn is_pooler_host(host: &str) -> bool {
    host.split('.')
        .next()
        .is_some_and(|label| label.ends_with("-pooler"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::postgres::PgSslMode;

    #[test]
    fn remote_hosts_are_forced_to_verify_full() {
        let urls = [
            "postgres://u:p@ep-cool-1.us-east-2.aws.neon.tech/db?sslmode=require",
            "postgres://u:p@ep-cool-1.us-east-2.aws.neon.tech/db?sslmode=disable",
            "postgres://u:p@db.example.com/db",
            "postgres://u:p@10.0.0.5/db",
        ];
        for url in urls {
            let options = connect_options(url, None).unwrap();
            assert!(
                matches!(options.get_ssl_mode(), PgSslMode::VerifyFull),
                "{url}"
            );
        }
    }

    #[test]
    fn loopback_hosts_keep_their_ssl_mode() {
        let options =
            connect_options("postgres://u:p@127.0.0.1:5432/db?sslmode=disable", None).unwrap();
        assert!(matches!(options.get_ssl_mode(), PgSslMode::Disable));
        let options = connect_options("postgres://u:p@localhost/db?sslmode=disable", None).unwrap();
        assert!(matches!(options.get_ssl_mode(), PgSslMode::Disable));
    }

    #[test]
    fn named_plaintext_host_keeps_the_url_mode_for_every_connection() {
        let url = "postgres://u:p@zauth-proof-1-pg:5432/db?sslmode=disable";
        let mut config = PostgresConfig::new(url);
        let forced = config.migration_options().unwrap();
        assert!(matches!(forced.get_ssl_mode(), PgSslMode::VerifyFull));

        config.plaintext_host = Some(PlaintextHost::new("zauth-proof-1-pg").unwrap());
        let kept = config.migration_options().unwrap();
        assert!(matches!(kept.get_ssl_mode(), PgSslMode::Disable));

        config.migration_url = Some("postgres://u:p@ep-1.aws.neon.tech/db".into());
        assert!(config.migration_options().is_err());
    }

    #[test]
    fn invalid_url_error_does_not_echo_the_url() {
        let err = connect_options("postgres://u:hunter2@host:notaport/db", None).unwrap_err();
        assert!(!err.to_string().contains("hunter2"));
    }

    #[test]
    fn migrations_refuse_a_neon_pooler_host() {
        let pooled = "postgres://u:p@ep-cool-1-pooler.us-east-2.aws.neon.tech/db";
        let direct = "postgres://u:p@ep-cool-1.us-east-2.aws.neon.tech/db";
        assert!(PostgresConfig::new(pooled).migration_options().is_err());

        let mut config = PostgresConfig::new(pooled);
        config.migration_url = Some(direct.into());
        assert!(config.migration_options().is_ok());
    }

    #[test]
    fn debug_output_redacts_urls() {
        let mut config = PostgresConfig::new("postgres://u:hunter2@h/db");
        config.migration_url = Some("postgres://u:hunter3@h/db".into());
        let debug = format!("{config:?}");
        assert!(!debug.contains("hunter2") && !debug.contains("hunter3"));
    }
}
