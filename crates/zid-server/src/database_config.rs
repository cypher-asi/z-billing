//! Storage settings from the environment.
//!
//! Backend choice: `STORAGE_BACKEND` selects it explicitly:
//!
//! - `postgres`: encrypted records in Postgres (hosted, e.g. Vercel + Neon),
//!   from the `DATABASE_*` variables; `DATABASE_URL` is required.
//! - `rocksdb`: a RocksDB directory at `DATABASE_PATH` (desktop and
//!   self-hosted, default `./data/zid.db`). Needs the `rocksdb` build feature
//!   and is refused when `VERCEL` is set (no persistent disk there).
//! - `memory`: nothing persisted; only with `RUN_MODE=dev`.
//!
//! With `STORAGE_BACKEND` unset the choice is inferred as before, so
//! existing deployments keep working: `DATABASE_URL` set means Postgres,
//! otherwise RocksDB.
//!
//! | Variable                        | Default  | Meaning                                    |
//! |---------------------------------|----------|--------------------------------------------|
//! | `STORAGE_BACKEND`               | inferred | `postgres`, `rocksdb` or `memory`          |
//! | `DATABASE_URL`                  | unset    | Pooled Postgres URL; infers Postgres       |
//! | `DATABASE_URL_UNPOOLED`         | unset    | Direct URL used for migrations             |
//! | `DATABASE_POOL_MAX_CONNECTIONS` | 5        | Pool size per server instance              |
//! | `DATABASE_MIGRATE_ON_START`     | true     | Apply migrations when the server starts    |
//! | `DATABASE_PATH`                 | `./data/zid.db` | RocksDB directory (no `DATABASE_URL`) |
//! | `DATABASE_ALLOW_PLAINTEXT_HOST` | unset    | Local proofs only, see below               |
//!
//! TLS: every Postgres host other than loopback is forced to
//! `sslmode=verify-full`. `DATABASE_ALLOW_PLAINTEXT_HOST` is the one
//! deliberate opt-out, for a throwaway Postgres reached by container name
//! (`scripts/prove-local.sh` in docker mode sets it; nothing else should).
//! It names that exact host, which must be a single-label name, so it can
//! never cover a hosted database such as Neon; the URLs must point at it, the
//! server refuses it when `VERCEL` is set, and logs a warning when it is used.
//! The URL's own `sslmode` then applies to that host.
//!
//! The `rocksdb` feature is off by default (librocksdb-sys is slow to build);
//! a build without it has no local backend: without `DATABASE_URL`, or with
//! `STORAGE_BACKEND=rocksdb`, it fails at startup and says how to opt in.

use anyhow::{Context, Result};
#[cfg(feature = "rocksdb")]
use std::path::PathBuf;
use zid_storage::{PlaintextHost, PostgresConfig};

use crate::config::StorageConfig;

#[cfg(feature = "rocksdb")]
const DEFAULT_ROCKSDB_PATH: &str = "./data/zid.db";

/// Environment variable that selects the storage backend.
pub(crate) const STORAGE_BACKEND_ENV: &str = "STORAGE_BACKEND";

/// Choose and configure the storage backend, reading variables through `var`.
pub(crate) fn storage_config_from_env(
    var: impl Fn(&str) -> Option<String>,
) -> Result<StorageConfig> {
    let non_empty = |name: &str| var(name).filter(|value| !value.trim().is_empty());
    let selected = non_empty(STORAGE_BACKEND_ENV).map(|raw| raw.trim().to_ascii_lowercase());
    match selected.as_deref() {
        Some("postgres") => {
            let url = non_empty("DATABASE_URL").context(
                "STORAGE_BACKEND=postgres needs DATABASE_URL (a Postgres connection URL)",
            )?;
            Ok(StorageConfig::Postgres(postgres_config(url, non_empty)?))
        }
        Some("rocksdb") => rocksdb_config(&non_empty),
        Some("memory") => memory_config(&non_empty),
        Some(other) => anyhow::bail!(
            "STORAGE_BACKEND={other} is not a storage backend; use postgres, rocksdb or memory"
        ),
        None => match non_empty("DATABASE_URL") {
            Some(url) => Ok(StorageConfig::Postgres(postgres_config(url, non_empty)?)),
            None => rocksdb_config(&non_empty),
        },
    }
}

/// In-memory storage loses everything on restart, so only dev mode gets it.
fn memory_config(non_empty: &impl Fn(&str) -> Option<String>) -> Result<StorageConfig> {
    let dev = non_empty("RUN_MODE").is_some_and(|mode| {
        matches!(
            mode.trim().to_ascii_lowercase().as_str(),
            "dev" | "development"
        )
    });
    anyhow::ensure!(
        dev,
        "STORAGE_BACKEND=memory keeps nothing across restarts and is only allowed with RUN_MODE=dev"
    );
    Ok(StorageConfig::Memory)
}

/// RocksDB needs a persistent local disk, which Vercel does not have.
fn rocksdb_config(non_empty: &impl Fn(&str) -> Option<String>) -> Result<StorageConfig> {
    anyhow::ensure!(
        non_empty("VERCEL").is_none(),
        "RocksDB storage is refused on Vercel (VERCEL is set): instances have no persistent \
         disk. Set STORAGE_BACKEND=postgres and DATABASE_URL to a Postgres URL."
    );
    local_storage_config(non_empty)
}

#[cfg(feature = "rocksdb")]
fn local_storage_config(non_empty: &impl Fn(&str) -> Option<String>) -> Result<StorageConfig> {
    let path = non_empty("DATABASE_PATH").unwrap_or_else(|| DEFAULT_ROCKSDB_PATH.into());
    Ok(StorageConfig::RocksDb(PathBuf::from(path)))
}

#[cfg(not(feature = "rocksdb"))]
fn local_storage_config(non_empty: &impl Fn(&str) -> Option<String>) -> Result<StorageConfig> {
    let selected_by = if non_empty(STORAGE_BACKEND_ENV).is_some() {
        "STORAGE_BACKEND=rocksdb selects RocksDB storage"
    } else {
        "DATABASE_URL is not set, so RocksDB storage at DATABASE_PATH was selected"
    };
    anyhow::bail!(
        "{selected_by}, but this zid-server was built without the `rocksdb` feature (it is off \
         by default). Use Postgres (DATABASE_URL set, STORAGE_BACKEND=postgres or unset), \
         or rebuild with RocksDB: \
         cargo build --release -p zid-server --features rocksdb"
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
    config.plaintext_host = plaintext_host(&non_empty)?;
    Ok(config)
}

/// The explicit TLS opt-out for a local Postgres container; see the module
/// docs for why it cannot reach a hosted database by accident.
fn plaintext_host(non_empty: impl Fn(&str) -> Option<String>) -> Result<Option<PlaintextHost>> {
    let Some(raw) = non_empty("DATABASE_ALLOW_PLAINTEXT_HOST") else {
        return Ok(None);
    };
    anyhow::ensure!(
        non_empty("VERCEL").is_none(),
        "DATABASE_ALLOW_PLAINTEXT_HOST is for local proofs and is refused when VERCEL is set"
    );
    let host = PlaintextHost::new(&raw).context("invalid DATABASE_ALLOW_PLAINTEXT_HOST")?;
    tracing::warn!(
        host = host.as_str(),
        "DATABASE_ALLOW_PLAINTEXT_HOST is set: Postgres TLS verification is not enforced \
         for this host; local proofs only"
    );
    Ok(Some(host))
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
            assert!(message.contains("DATABASE_URL is not set"), "{message}");
            assert!(message.contains("--features rocksdb"), "{message}");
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
        assert_eq!(config.plaintext_host, None);
    }

    #[test]
    fn plaintext_host_is_an_explicit_local_opt_in() {
        let url = ("DATABASE_URL", "postgres://u:p@proof-pg/db?sslmode=disable");
        let config = config_from(&[url, ("DATABASE_ALLOW_PLAINTEXT_HOST", "proof-pg")]).unwrap();
        assert_eq!(
            config.plaintext_host.as_ref().map(PlaintextHost::as_str),
            Some("proof-pg")
        );

        let rejected: [&[(&str, &str)]; 3] = [
            &[
                url,
                ("DATABASE_ALLOW_PLAINTEXT_HOST", "proof-pg"),
                ("VERCEL", "1"),
            ],
            &[url, ("DATABASE_ALLOW_PLAINTEXT_HOST", "ep-1.aws.neon.tech")],
            &[url, ("DATABASE_ALLOW_PLAINTEXT_HOST", "10.0.0.5")],
        ];
        for vars in rejected {
            assert!(config_from(vars).is_err(), "{vars:?}");
        }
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

    #[test]
    fn storage_backend_selects_postgres_explicitly() {
        let url = ("DATABASE_URL", "postgres://h/db");
        for name in ["postgres", " Postgres "] {
            let config = config_from(&[(STORAGE_BACKEND_ENV, name), url]).unwrap();
            assert_eq!(config.url, "postgres://h/db");
        }
        let message = storage_from(&[(STORAGE_BACKEND_ENV, "postgres")])
            .unwrap_err()
            .to_string();
        assert!(message.contains("DATABASE_URL"), "{message}");
    }

    #[test]
    fn memory_backend_needs_dev_mode() {
        let memory = (STORAGE_BACKEND_ENV, "memory");
        let config = storage_from(&[memory, ("RUN_MODE", "dev")]).unwrap();
        assert!(matches!(config, StorageConfig::Memory), "{config:?}");
        for vars in [&[memory][..], &[memory, ("RUN_MODE", "prod")]] {
            let message = storage_from(vars).unwrap_err().to_string();
            assert!(message.contains("RUN_MODE=dev"), "{message}");
        }
    }

    #[test]
    fn unknown_storage_backend_is_refused() {
        let message = storage_from(&[(STORAGE_BACKEND_ENV, "sqlite")])
            .unwrap_err()
            .to_string();
        assert!(message.contains("postgres, rocksdb or memory"), "{message}");
    }

    #[test]
    fn rocksdb_is_refused_on_vercel() {
        let cases: [&[(&str, &str)]; 2] = [
            &[(STORAGE_BACKEND_ENV, "rocksdb"), ("VERCEL", "1")],
            &[("VERCEL", "1")],
        ];
        for vars in cases {
            let message = storage_from(vars).unwrap_err().to_string();
            assert!(message.contains("Vercel"), "{message}");
        }
    }

    #[cfg(feature = "rocksdb")]
    #[test]
    fn storage_backend_rocksdb_wins_over_database_url() {
        let vars = [
            (STORAGE_BACKEND_ENV, "rocksdb"),
            ("DATABASE_URL", "postgres://h/db"),
            ("DATABASE_PATH", "/var/lib/zid"),
        ];
        match storage_from(&vars).unwrap() {
            StorageConfig::RocksDb(path) => assert_eq!(path, PathBuf::from("/var/lib/zid")),
            other => panic!("expected RocksDB, got {other:?}"),
        }
    }

    #[cfg(not(feature = "rocksdb"))]
    #[test]
    fn storage_backend_rocksdb_fails_without_the_feature() {
        let message = storage_from(&[(STORAGE_BACKEND_ENV, "rocksdb")])
            .unwrap_err()
            .to_string();
        assert!(message.contains("STORAGE_BACKEND=rocksdb"), "{message}");
        assert!(message.contains("`rocksdb` feature"), "{message}");
        assert!(message.contains("--features rocksdb"), "{message}");
    }
}
