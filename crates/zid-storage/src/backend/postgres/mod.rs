//! Postgres backend (Neon in production).
//!
//! All records live in one table, `zid_kv(cf, key, value, updated_at)`, with
//! primary key `(cf, key)`; see `migrations/`. Every query is bounded by
//! [`PostgresConfig::operation_timeout`].
//!
//! Migrations are embedded in the binary and run by [`migrate`] over one
//! direct connection. sqlx takes a Postgres advisory lock for the run, so
//! instances that start together apply each migration exactly once; the
//! others wait for the lock and then find nothing left to do.

mod config;
mod tls;

pub use config::{PostgresConfig, DEFAULT_MAX_CONNECTIONS};
pub use tls::PlaintextHost;

use super::{prefix_upper_bound, BatchOp, KvBackend};
use crate::errors::{Result, StorageError};
use async_trait::async_trait;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::future::Future;
use std::time::Duration;

static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Generous bound for a whole migration run, lock wait included.
const MIGRATION_TIMEOUT: Duration = Duration::from_secs(120);

const SQL_GET: &str = "SELECT value FROM zid_kv WHERE cf = $1 AND key = $2";
const SQL_PUT: &str = "INSERT INTO zid_kv (cf, key, value) VALUES ($1, $2, $3) \
     ON CONFLICT (cf, key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()";
const SQL_PUT_IF_ABSENT: &str = "INSERT INTO zid_kv (cf, key, value) VALUES ($1, $2, $3) \
     ON CONFLICT (cf, key) DO NOTHING";
const SQL_COMPARE_AND_SWAP: &str = "UPDATE zid_kv SET value = $4, updated_at = now() \
     WHERE cf = $1 AND key = $2 AND value = $3";
const SQL_DELETE_IF_EQUAL: &str = "DELETE FROM zid_kv WHERE cf = $1 AND key = $2 AND value = $3";
const SQL_DELETE: &str = "DELETE FROM zid_kv WHERE cf = $1 AND key = $2";
const SQL_EXISTS: &str = "SELECT EXISTS (SELECT 1 FROM zid_kv WHERE cf = $1 AND key = $2)";
const SQL_SCAN: &str = "SELECT key, value FROM zid_kv \
     WHERE cf = $1 AND key >= $2 AND ($3::bytea IS NULL OR key < $3) ORDER BY key";
const SQL_SCAN_PAGE: &str = "SELECT key, value FROM zid_kv \
     WHERE cf = $1 AND key >= $2 AND ($3::bytea IS NULL OR key < $3) \
     AND ($4::bytea IS NULL OR key > $4) ORDER BY key LIMIT $5";

/// Apply the embedded migrations (idempotent, safe to run concurrently).
pub async fn migrate(config: &PostgresConfig) -> Result<()> {
    let options = config.migration_options()?;
    let run = async {
        // One connection: the advisory lock and the migrations share it.
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .map_err(|e| StorageError::Migration(format!("connect: {e}")))?;
        let result = MIGRATOR
            .run(&pool)
            .await
            .map_err(|e| StorageError::Migration(e.to_string()));
        pool.close().await;
        result
    };
    tokio::time::timeout(MIGRATION_TIMEOUT, run)
        .await
        .map_err(|_| StorageError::Timeout("database migrations".into()))?
}

/// Byte store over a Postgres connection pool.
#[derive(Debug, Clone)]
pub struct PostgresBackend {
    pool: PgPool,
    operation_timeout: Duration,
}

impl PostgresBackend {
    /// Build the pool and, if configured, run migrations first.
    pub async fn connect(config: &PostgresConfig) -> Result<Self> {
        if config.migrate_on_connect {
            migrate(config).await?;
        }
        Ok(Self {
            pool: config.pool()?,
            operation_timeout: config.operation_timeout,
        })
    }

    /// Close every pooled connection.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    async fn timed<T, F>(&self, what: &str, cf: &str, operation: F) -> Result<T>
    where
        F: Future<Output = std::result::Result<T, sqlx::Error>> + Send,
    {
        match tokio::time::timeout(self.operation_timeout, operation).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(e)) => Err(StorageError::Database(format!("{what} in {cf}: {e}"))),
            Err(_) => Err(StorageError::Timeout(format!("{what} in {cf}"))),
        }
    }

    /// Run `ops` in one transaction. `Ok(false)` means an insert found its
    /// key taken; the transaction is then dropped, which rolls it back.
    async fn apply_batch(&self, ops: Vec<BatchOp>) -> std::result::Result<bool, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        for op in &ops {
            let (sql, cf, key, value) = match op {
                BatchOp::Put { cf, key, value } => (SQL_PUT, cf, key, Some(value)),
                BatchOp::Insert { cf, key, value } => (SQL_PUT_IF_ABSENT, cf, key, Some(value)),
                BatchOp::Delete { cf, key } => (SQL_DELETE, cf, key, None),
            };
            let mut query = sqlx::query(sql).bind(cf).bind(key);
            if let Some(value) = value {
                query = query.bind(value);
            }
            let result = query.execute(&mut *tx).await?;
            if matches!(op, BatchOp::Insert { .. }) && result.rows_affected() == 0 {
                return Ok(false);
            }
        }
        tx.commit().await?;
        Ok(true)
    }
}

#[async_trait]
impl KvBackend for PostgresBackend {
    fn backend_name(&self) -> &'static str {
        "postgres"
    }

    async fn get(&self, cf: &str, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let query = sqlx::query_scalar::<_, Vec<u8>>(SQL_GET)
            .bind(cf)
            .bind(key)
            .fetch_optional(&self.pool);
        self.timed("get", cf, query).await
    }

    async fn put(&self, cf: &str, key: &[u8], value: &[u8]) -> Result<()> {
        let query = sqlx::query(SQL_PUT)
            .bind(cf)
            .bind(key)
            .bind(value)
            .execute(&self.pool);
        self.timed("put", cf, query).await.map(|_| ())
    }

    async fn put_if_absent(&self, cf: &str, key: &[u8], value: &[u8]) -> Result<bool> {
        let query = sqlx::query(SQL_PUT_IF_ABSENT)
            .bind(cf)
            .bind(key)
            .bind(value)
            .execute(&self.pool);
        let result = self.timed("put_if_absent", cf, query).await?;
        Ok(result.rows_affected() == 1)
    }

    async fn compare_and_swap(
        &self,
        cf: &str,
        key: &[u8],
        expected: Option<&[u8]>,
        new: Option<&[u8]>,
    ) -> Result<bool> {
        // Each case is one statement: Postgres row locking (and the primary
        // key for inserts) makes the check and the write atomic, so of two
        // racing swaps from the same state only one matches.
        let (sql, value) = match (expected, new) {
            (None, None) => return Ok(!self.exists(cf, key).await?),
            (None, Some(new)) => (SQL_PUT_IF_ABSENT, new),
            (Some(expected), None) => (SQL_DELETE_IF_EQUAL, expected),
            (Some(expected), Some(new)) => {
                let query = sqlx::query(SQL_COMPARE_AND_SWAP)
                    .bind(cf)
                    .bind(key)
                    .bind(expected)
                    .bind(new)
                    .execute(&self.pool);
                let result = self.timed("compare_and_swap", cf, query).await?;
                return Ok(result.rows_affected() == 1);
            }
        };
        let query = sqlx::query(sql)
            .bind(cf)
            .bind(key)
            .bind(value)
            .execute(&self.pool);
        let result = self.timed("compare_and_swap", cf, query).await?;
        Ok(result.rows_affected() == 1)
    }

    async fn delete(&self, cf: &str, key: &[u8]) -> Result<()> {
        let query = sqlx::query(SQL_DELETE)
            .bind(cf)
            .bind(key)
            .execute(&self.pool);
        self.timed("delete", cf, query).await.map(|_| ())
    }

    async fn exists(&self, cf: &str, key: &[u8]) -> Result<bool> {
        let query = sqlx::query_scalar::<_, bool>(SQL_EXISTS)
            .bind(cf)
            .bind(key)
            .fetch_one(&self.pool);
        self.timed("exists", cf, query).await
    }

    async fn scan_prefix(&self, cf: &str, prefix: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let query = sqlx::query_as::<_, (Vec<u8>, Vec<u8>)>(SQL_SCAN)
            .bind(cf)
            .bind(prefix)
            .bind(prefix_upper_bound(prefix))
            .fetch_all(&self.pool);
        self.timed("scan", cf, query).await
    }

    async fn scan_prefix_page(
        &self,
        cf: &str,
        prefix: &[u8],
        start_after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        // Postgres LIMIT is a bigint; anything above it means "no limit".
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let query = sqlx::query_as::<_, (Vec<u8>, Vec<u8>)>(SQL_SCAN_PAGE)
            .bind(cf)
            .bind(prefix)
            .bind(prefix_upper_bound(prefix))
            .bind(start_after)
            .bind(limit)
            .fetch_all(&self.pool);
        self.timed("scan_page", cf, query).await
    }

    async fn write_batch(&self, ops: Vec<BatchOp>) -> Result<()> {
        if self.timed("batch", "batch", self.apply_batch(ops)).await? {
            Ok(())
        } else {
            Err(StorageError::AlreadyExists)
        }
    }
}

#[cfg(test)]
mod tests;
