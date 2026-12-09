//! One storage type for a server whose backend is chosen at startup.
//!
//! Backend choice:
//! - **Postgres + application-level encryption** ([`EncryptedStorage`]) for
//!   the hosted server (Vercel + Neon), selected when `DATABASE_URL` is set.
//! - **RocksDB** ([`RocksDbStorage`]) for the desktop app's embedded server
//!   and self-hosted servers, which must keep working offline from a local
//!   directory.

use crate::encrypted::EncryptedStorage;
use crate::errors::Result;
#[cfg(feature = "rocksdb")]
use crate::rocksdb_impl::RocksDbStorage;
use crate::traits::{Batch, Storage};
use async_trait::async_trait;
use serde::{de::DeserializeOwned, Serialize};

/// Either backend behind the one [`Storage`] interface.
pub enum AnyStorage {
    /// Local RocksDB directory (embedded desktop, self-hosted).
    #[cfg(feature = "rocksdb")]
    RocksDb(RocksDbStorage),
    /// Encrypted records on Postgres (hosted).
    Encrypted(EncryptedStorage),
}

impl AnyStorage {
    /// Short backend name for logs and diagnostics.
    pub fn backend_name(&self) -> &'static str {
        match self {
            #[cfg(feature = "rocksdb")]
            Self::RocksDb(_) => "rocksdb",
            Self::Encrypted(_) => "encrypted",
        }
    }
}

#[async_trait]
impl Storage for AnyStorage {
    async fn get<K, V>(&self, cf: &str, key: &K) -> Result<Option<V>>
    where
        K: Serialize + Send + Sync,
        V: DeserializeOwned,
    {
        match self {
            #[cfg(feature = "rocksdb")]
            Self::RocksDb(s) => s.get(cf, key).await,
            Self::Encrypted(s) => s.get(cf, key).await,
        }
    }

    async fn put<K, V>(&self, cf: &str, key: &K, value: &V) -> Result<()>
    where
        K: Serialize + Send + Sync,
        V: Serialize + Send + Sync,
    {
        match self {
            #[cfg(feature = "rocksdb")]
            Self::RocksDb(s) => s.put(cf, key, value).await,
            Self::Encrypted(s) => s.put(cf, key, value).await,
        }
    }

    async fn put_if_absent<K, V>(&self, cf: &str, key: &K, value: &V) -> Result<bool>
    where
        K: Serialize + Send + Sync,
        V: Serialize + Send + Sync,
    {
        match self {
            #[cfg(feature = "rocksdb")]
            Self::RocksDb(s) => s.put_if_absent(cf, key, value).await,
            Self::Encrypted(s) => s.put_if_absent(cf, key, value).await,
        }
    }

    async fn compare_and_swap<K, V>(&self, cf: &str, key: &K, expected: &V, new: &V) -> Result<bool>
    where
        K: Serialize + Send + Sync,
        V: Serialize + DeserializeOwned + Send + Sync,
    {
        match self {
            #[cfg(feature = "rocksdb")]
            Self::RocksDb(s) => s.compare_and_swap(cf, key, expected, new).await,
            Self::Encrypted(s) => s.compare_and_swap(cf, key, expected, new).await,
        }
    }

    async fn delete<K>(&self, cf: &str, key: &K) -> Result<()>
    where
        K: Serialize + Send + Sync,
    {
        match self {
            #[cfg(feature = "rocksdb")]
            Self::RocksDb(s) => s.delete(cf, key).await,
            Self::Encrypted(s) => s.delete(cf, key).await,
        }
    }

    async fn exists<K>(&self, cf: &str, key: &K) -> Result<bool>
    where
        K: Serialize + Send + Sync,
    {
        match self {
            #[cfg(feature = "rocksdb")]
            Self::RocksDb(s) => s.exists(cf, key).await,
            Self::Encrypted(s) => s.exists(cf, key).await,
        }
    }

    async fn get_by_prefix<K, V>(&self, cf: &str, prefix: &K) -> Result<Vec<(Vec<u8>, V)>>
    where
        K: Serialize + Send + Sync,
        V: DeserializeOwned,
    {
        match self {
            #[cfg(feature = "rocksdb")]
            Self::RocksDb(s) => s.get_by_prefix(cf, prefix).await,
            Self::Encrypted(s) => s.get_by_prefix(cf, prefix).await,
        }
    }

    async fn scan_all<V>(&self, cf: &str) -> Result<Vec<(Vec<u8>, V)>>
    where
        V: DeserializeOwned,
    {
        match self {
            #[cfg(feature = "rocksdb")]
            Self::RocksDb(s) => s.scan_all(cf).await,
            Self::Encrypted(s) => s.scan_all(cf).await,
        }
    }

    fn batch(&self) -> Box<dyn Batch> {
        match self {
            #[cfg(feature = "rocksdb")]
            Self::RocksDb(s) => s.batch(),
            Self::Encrypted(s) => s.batch(),
        }
    }

    async fn begin_transaction(&self) -> Result<Box<dyn Batch>> {
        match self {
            #[cfg(feature = "rocksdb")]
            Self::RocksDb(s) => s.begin_transaction().await,
            Self::Encrypted(s) => s.begin_transaction().await,
        }
    }
}

#[cfg(all(test, feature = "rocksdb"))]
mod tests {
    use super::*;
    use crate::encrypted::tests as conformance;

    #[tokio::test]
    async fn both_variants_pass_the_shared_checks() {
        let dir = tempfile::tempdir().unwrap();
        let storages = [
            AnyStorage::RocksDb(RocksDbStorage::open(dir.path()).unwrap()),
            AnyStorage::Encrypted(EncryptedStorage::open_test().unwrap()),
        ];
        for storage in &storages {
            conformance::check_put_get_exists_delete(storage).await;
            conformance::check_batch_commit_and_rollback(storage).await;
            conformance::check_prefix_scans(storage).await;
            conformance::check_put_if_absent(storage).await;
            conformance::check_compare_and_swap(storage).await;
        }
        assert_eq!(storages[0].backend_name(), "rocksdb");
        assert_eq!(storages[1].backend_name(), "encrypted");
    }
}
