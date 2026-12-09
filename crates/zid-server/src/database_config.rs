//! Storage settings from the environment.
//!
//! Backend choice: with `DATABASE_URL` set the server stores encrypted
//! records in Postgres (hosted, e.g. Vercel + Neon). Without it, it uses a
//! RocksDB directory at `DATABASE_PATH` (self-hosted, default `./data/zid.db`).
//!
//! | Variable                        | Default  | Meaning                                    |
//! |---------------------------------|----------|--------------------------------------------|
//! | `DATABASE_URL`                  | unset    | Pooled Postgres URL; selects Postgres      |
//! | `DATABASE_URL_UNPOOLED`         | unset    | Direct URL used for migrations             |
//! | `DATABASE_POOL_MAX_CONNECTIONS` | 5        | Pool size per server instance              |
//! | `DATABASE_MIGRATE_ON_START`     | true     | Apply migrations when the server starts    |
//! | `DATABASE_PATH`                 | `./data/zid.db` | RocksDB directory (no `DATABASE_URL`) |
//!
//! A build without the `rocksdb` feature has no local backend: without
//! `DATABASE_URL` it fails at startup instead of guessing.

use anyhow::{Context, Result};
#[cfg(feature = "rocksdb")]
use std::path::PathBuf;
use zid_storage::PostgresConfig;

use crate::config::StorageConfig;

#[cfg(feature = "rocksdb")]
const DEFAULT_ROCKSDB_PATH: &str = "./data/zid.db";

/// Choose and configure the storage backend, reading variables through `var`.
pub(crate) fn storage_config_from_env(
    var: impl Fn(&str) -> Option<String>,
) -> Result<StorageConfig> {
    let non_empty = |name: &str| var(name).filter(|value| !value.trim().is_empty());
    match non_empty("DATABASE_URL") {
        Some(url) => Ok(StorageConfig::Postgres(postgres_config(url, non_empty)?)),
        None => local_storage_config(non_empty),
    }
}

#[cfg(feature = "rocksdb")]
fn local_storage_config(non_empty: impl Fn(&str) -> Option<String>) -> Result<StorageConfig> {
    let path = non_empty("DATABASE_PATH").unwrap_or_else(|| DEFAULT_ROCKSDB_PATH.into());
    Ok(StorageConfig::RocksDb(PathBuf::from(path)))
}

#[cfg(not(feature = "rocksdb"))]
fn local_storage_config(_non_empty: impl Fn(&str) -> Option<String>) -> Result<StorageConfig> {
    anyhow::bail!(
        "DATABASE_URL is not set, and this zid-server was built without the `rocksdb` \
         feature, so it has no local storage. Set DATABASE_URL to a Postgres URL, or use \
         a build with default features for RocksDB at DATABASE_PATH."
    )
}

fn postgres_config(
    url: String,
    non_empty: impl Fn(&str) -> Option<String>,
) -> Result<PostgresConfig> {
    let mut config = PostgresConfig::new(url);
    config.migration_url = non_empty("DATABASE_URL_UNPOOLED");
    if let Some(raw) = non_empty("DATABASE_POOL_MAX_CONNECTIONS") {
        let max: u32 = raw
            .trim()
            .parse()
            .context("DATABASE_POOL_MAX_CONNECTIONS must be a positive integer")?;
        anyhow::ensure!(max > 0, "DATABASE_POOL_MAX_CONNECTIONS must be at least 1");
        config.max_connections = max;
    }
    if let Some(raw) = non_empty("DATABASE_MIGRATE_ON_START") {
        config.migrate_on_connect =
            parse_bool(&raw).context("DATABASE_MIGRATE_ON_START must be true or false")?;
    }
    Ok(config)
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn storage_from(vars: &[(&str, &str)]) -> Result<StorageConfig> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        storage_config_from_env(|name| vars.get(name).cloned())
    }

    fn config_from(vars: &[(&str, &str)]) -> Result<PostgresConfig> {
        match storage_from(vars)? {
            StorageConfig::Postgres(config) => Ok(config),
            #[cfg(feature = "rocksdb")]
            other => anyhow::bail!("expected Postgres, got {other:?}"),
        }
    }

    #[cfg(feature = "rocksdb")]
    #[test]
    fn rocksdb_is_used_without_database_url() {
        let cases: &[(&[(&str, &str)], &str)] = &[
            (&[], DEFAULT_ROCKSDB_PATH),
            (&[("DATABASE_URL", " ")], DEFAULT_ROCKSDB_PATH),
            (&[("DATABASE_PATH", "/var/lib/zid")], "/var/lib/zid"),
        ];
        for (vars, expected) in cases {
            match storage_from(vars).unwrap() {
                StorageConfig::RocksDb(path) => assert_eq!(path, PathBuf::from(expected)),
                other => panic!("expected RocksDB, got {other:?}"),
            }
        }
    }

    #[cfg(not(feature = "rocksdb"))]
    #[test]
    fn missing_database_url_fails_without_rocksdb() {
        for vars in [
            &[][..],
            &[("DATABASE_URL", " "), ("DATABASE_PATH", "/var/lib/zid")],
        ] {
            let message = storage_from(vars).unwrap_err().to_string();
            assert!(message.contains("DATABASE_URL"), "{message}");
            assert!(message.contains("rocksdb"), "{message}");
        }
    }

    #[test]
    fn defaults_apply_when_only_the_url_is_set() {
        let config = config_from(&[("DATABASE_URL", "postgres://h/db")]).unwrap();
        assert_eq!(config.url, "postgres://h/db");
        assert_eq!(config.migration_url, None);
        assert_eq!(
            config.max_connections,
            zid_storage::backend::postgres::DEFAULT_MAX_CONNECTIONS
        );
        assert!(config.migrate_on_connect);
    }

    #[test]
    fn optional_variables_are_read() {
        let config = config_from(&[
            ("DATABASE_URL", "postgres://pooled/db"),
            ("DATABASE_URL_UNPOOLED", "postgres://direct/db"),
            ("DATABASE_POOL_MAX_CONNECTIONS", "3"),
            ("DATABASE_MIGRATE_ON_START", "false"),
        ])
        .unwrap();
        assert_eq!(
            config.migration_url.as_deref(),
            Some("postgres://direct/db")
        );
        assert_eq!(config.max_connections, 3);
        assert!(!config.migrate_on_connect);
    }

    #[test]
    fn invalid_values_are_rejected() {
        let url = ("DATABASE_URL", "postgres://h/db");
        assert!(config_from(&[url, ("DATABASE_POOL_MAX_CONNECTIONS", "0")]).is_err());
        assert!(config_from(&[url, ("DATABASE_POOL_MAX_CONNECTIONS", "x")]).is_err());
        assert!(config_from(&[url, ("DATABASE_MIGRATE_ON_START", "maybe")]).is_err());
    }
}
