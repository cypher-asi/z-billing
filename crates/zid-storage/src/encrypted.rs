//! [`Storage`] implementation that encrypts records before they reach a backend.

use crate::backend::postgres::{PostgresBackend, PostgresConfig};
use crate::backend::{memory::MemoryBackend, BatchOp, KvBackend};
use crate::cipher::StorageCipher;
use crate::codec::RecordCodec;
use crate::column_families::is_hashed_key_column_family;
use crate::errors::{Result, StorageError};
use crate::traits::{deserialize_value, serialize_key, serialize_value, Batch, ScanPage, Storage};
use async_trait::async_trait;
use serde::{de::DeserializeOwned, Serialize};
use std::sync::Arc;

/// Storage that seals every value and hashes sensitive keys (see crate docs).
#[derive(Clone)]
pub struct EncryptedStorage {
    backend: Arc<dyn KvBackend>,
    codec: Arc<RecordCodec>,
}

impl std::fmt::Debug for EncryptedStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncryptedStorage")
            .field("codec", &self.codec)
            .finish_non_exhaustive()
    }
}

impl EncryptedStorage {
    /// Wrap `backend`, sealing records with `cipher`.
    pub fn new(backend: Arc<dyn KvBackend>, cipher: StorageCipher) -> Self {
        Self {
            backend,
            codec: Arc::new(RecordCodec::new(cipher)),
        }
    }

    /// Wrap `backend` with an existing codec (the RocksDB opener shares its
    /// codec with the migration that ran before).
    #[cfg(feature = "rocksdb")]
    pub(crate) fn with_codec(backend: Arc<dyn KvBackend>, codec: Arc<RecordCodec>) -> Self {
        Self { backend, codec }
    }

    /// Name of the backend underneath, for logs and diagnostics.
    pub fn backend_name(&self) -> &'static str {
        self.backend.backend_name()
    }

    /// Non-persistent in-memory storage.
    pub fn in_memory(cipher: StorageCipher) -> Self {
        Self::new(Arc::new(MemoryBackend::new()), cipher)
    }

    /// Storage on Postgres; runs schema migrations first when the config asks
    /// for it, then always re-keys legacy plain-key rows
    /// ([`Self::migrate_legacy_keys`]) so no lookup misses them.
    pub async fn postgres(config: &PostgresConfig, cipher: StorageCipher) -> Result<Self> {
        let backend = PostgresBackend::connect(config).await?;
        let storage = Self::new(Arc::new(backend), cipher);
        storage.migrate_legacy_keys().await?;
        Ok(storage)
    }

    /// In-memory storage with a random key, for other crates' unit tests.
    pub fn open_test() -> Result<Self> {
        let mut master = [0u8; 32];
        chacha20poly1305::aead::rand_core::RngCore::fill_bytes(
            &mut chacha20poly1305::aead::OsRng,
            &mut master,
        );
        Ok(Self::in_memory(StorageCipher::from_master_key(&master)?))
    }

    pub(crate) fn backend(&self) -> &dyn KvBackend {
        self.backend.as_ref()
    }

    pub(crate) fn codec(&self) -> &RecordCodec {
        &self.codec
    }

    async fn get_raw(&self, cf: &str, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let stored_key = self.codec.stored_key(cf, key)?;
        match self.backend.get(cf, &stored_key).await? {
            Some(sealed) => Ok(Some(self.codec.open(cf, &stored_key, &sealed)?.value)),
            None => Ok(None),
        }
    }

    /// Entries whose caller key starts with `prefix`, opened and in key order.
    async fn scan_raw(&self, cf: &str, prefix: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        RecordCodec::check_cf(cf)?;
        let hashed = is_hashed_key_column_family(cf);
        // Hashed keys carry no order or prefix, so read the whole family.
        let backend_prefix = if hashed { &[][..] } else { prefix };
        let mut entries = Vec::new();
        for (stored_key, sealed) in self.backend.scan_prefix(cf, backend_prefix).await? {
            let record = self.codec.open(cf, &stored_key, &sealed)?;
            if record.key.starts_with(prefix) {
                entries.push((record.key, record.value));
            }
        }
        if hashed {
            entries.sort_by(|a, b| a.0.cmp(&b.0));
        }
        Ok(entries)
    }
}

#[async_trait]
impl Storage for EncryptedStorage {
    async fn get<K, V>(&self, cf: &str, key: &K) -> Result<Option<V>>
    where
        K: Serialize + Send + Sync,
        V: DeserializeOwned,
    {
        match self.get_raw(cf, &serialize_key(key)?).await? {
            Some(bytes) => Ok(Some(deserialize_value(&bytes)?)),
            None => Ok(None),
        }
    }

    async fn put<K, V>(&self, cf: &str, key: &K, value: &V) -> Result<()>
    where
        K: Serialize + Send + Sync,
        V: Serialize + Send + Sync,
    {
        let key = serialize_key(key)?;
        let stored_key = self.codec.stored_key(cf, &key)?;
        let sealed = self
            .codec
            .seal(cf, &key, &stored_key, &serialize_value(value)?)?;
        self.backend.put(cf, &stored_key, &sealed).await
    }

    async fn put_if_absent<K, V>(&self, cf: &str, key: &K, value: &V) -> Result<bool>
    where
        K: Serialize + Send + Sync,
        V: Serialize + Send + Sync,
    {
        let key = serialize_key(key)?;
        let stored_key = self.codec.stored_key(cf, &key)?;
        let sealed = self
            .codec
            .seal(cf, &key, &stored_key, &serialize_value(value)?)?;
        self.backend.put_if_absent(cf, &stored_key, &sealed).await
    }

    async fn compare_and_swap<K, V>(&self, cf: &str, key: &K, expected: &V, new: &V) -> Result<bool>
    where
        K: Serialize + Send + Sync,
        V: Serialize + DeserializeOwned + Send + Sync,
    {
        self.compare_and_swap_entry(cf, key, Some(expected), Some(new))
            .await
    }

    async fn compare_and_swap_entry<K, V>(
        &self,
        cf: &str,
        key: &K,
        expected: Option<&V>,
        new: Option<&V>,
    ) -> Result<bool>
    where
        K: Serialize + Send + Sync,
        V: Serialize + DeserializeOwned + Send + Sync,
    {
        let key = serialize_key(key)?;
        let stored_key = self.codec.stored_key(cf, &key)?;
        let current_sealed = self.backend.get(cf, &stored_key).await?;
        let matches = match (&current_sealed, expected) {
            (None, None) => true,
            (Some(sealed), Some(expected)) => {
                let current = self.codec.open(cf, &stored_key, sealed)?;
                current.value == serialize_value(expected)?
            }
            _ => false,
        };
        if !matches {
            return Ok(false);
        }
        let new_sealed = match new {
            Some(new) => Some(
                self.codec
                    .seal(cf, &key, &stored_key, &serialize_value(new)?)?,
            ),
            None => None,
        };
        // Every seal uses a fresh random nonce, so the sealed bytes identify
        // this exact write: swapping on them fails if anyone wrote since.
        self.backend
            .compare_and_swap(
                cf,
                &stored_key,
                current_sealed.as_deref(),
                new_sealed.as_deref(),
            )
            .await
    }

    async fn delete<K>(&self, cf: &str, key: &K) -> Result<()>
    where
        K: Serialize + Send + Sync,
    {
        let stored_key = self.codec.stored_key(cf, &serialize_key(key)?)?;
        self.backend.delete(cf, &stored_key).await
    }

    async fn exists<K>(&self, cf: &str, key: &K) -> Result<bool>
    where
        K: Serialize + Send + Sync,
    {
        let stored_key = self.codec.stored_key(cf, &serialize_key(key)?)?;
        self.backend.exists(cf, &stored_key).await
    }

    async fn get_by_prefix<K, V>(&self, cf: &str, prefix: &K) -> Result<Vec<(Vec<u8>, V)>>
    where
        K: Serialize + Send + Sync,
        V: DeserializeOwned,
    {
        let entries = self.scan_raw(cf, &serialize_key(prefix)?).await?;
        decode_values(entries)
    }

    async fn scan_all<V>(&self, cf: &str) -> Result<Vec<(Vec<u8>, V)>>
    where
        V: DeserializeOwned,
    {
        decode_values(self.scan_raw(cf, &[]).await?)
    }

    async fn scan_page<K, V>(
        &self,
        cf: &str,
        prefix: &K,
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<ScanPage<V>>
    where
        K: Serialize + Send + Sync,
        V: DeserializeOwned + Send,
    {
        RecordCodec::check_cf(cf)?;
        let prefix = serialize_key(prefix)?;
        // Hashed keys carry no order or prefix, so page through the family.
        let backend_prefix = if is_hashed_key_column_family(cf) {
            &[][..]
        } else {
            &prefix[..]
        };
        let rows = self
            .backend
            .scan_prefix_page(cf, backend_prefix, after, limit)
            .await?;
        let next = match rows.last() {
            Some((stored_key, _)) if rows.len() >= limit => Some(stored_key.clone()),
            _ => None,
        };
        let mut entries = Vec::with_capacity(rows.len());
        for (stored_key, sealed) in rows {
            let record = self.codec.open(cf, &stored_key, &sealed)?;
            if record.key.starts_with(&prefix) {
                entries.push((record.key, deserialize_value(&record.value)?));
            }
        }
        Ok(ScanPage { entries, next })
    }

    fn batch(&self) -> Box<dyn Batch> {
        Box::new(EncryptedBatch {
            backend: Arc::clone(&self.backend),
            codec: Arc::clone(&self.codec),
            ops: Vec::new(),
        })
    }

    async fn begin_transaction(&self) -> Result<Box<dyn Batch>> {
        Ok(self.batch())
    }
}

fn decode_values<V: DeserializeOwned>(
    entries: Vec<(Vec<u8>, Vec<u8>)>,
) -> Result<Vec<(Vec<u8>, V)>> {
    entries
        .into_iter()
        .map(|(key, bytes)| Ok((key, deserialize_value(&bytes)?)))
        .collect()
}

/// Atomic batch: ops are sealed as they are added and applied on commit.
pub struct EncryptedBatch {
    backend: Arc<dyn KvBackend>,
    codec: Arc<RecordCodec>,
    ops: Vec<BatchOp>,
}

#[async_trait]
impl Batch for EncryptedBatch {
    fn put_raw(&mut self, cf: &str, key: Vec<u8>, value: Vec<u8>) -> Result<()> {
        let stored_key = self.codec.stored_key(cf, &key)?;
        let sealed = self.codec.seal(cf, &key, &stored_key, &value)?;
        self.ops.push(BatchOp::Put {
            cf: cf.to_owned(),
            key: stored_key,
            value: sealed,
        });
        Ok(())
    }

    fn insert_raw(&mut self, cf: &str, key: Vec<u8>, value: Vec<u8>) -> Result<()> {
        let stored_key = self.codec.stored_key(cf, &key)?;
        let sealed = self.codec.seal(cf, &key, &stored_key, &value)?;
        self.ops.push(BatchOp::Insert {
            cf: cf.to_owned(),
            key: stored_key,
            value: sealed,
        });
        Ok(())
    }

    fn delete_raw(&mut self, cf: &str, key: Vec<u8>) -> Result<()> {
        let stored_key = self.codec.stored_key(cf, &key)?;
        self.ops.push(BatchOp::Delete {
            cf: cf.to_owned(),
            key: stored_key,
        });
        Ok(())
    }

    async fn commit(self: Box<Self>) -> Result<()> {
        if self.ops.is_empty() {
            return Ok(());
        }
        self.backend
            .write_batch(self.ops)
            .await
            .map_err(|e| match e {
                StorageError::AlreadyExists => e,
                e => StorageError::TransactionError(format!("batch commit: {e}")),
            })
    }

    fn rollback(self: Box<Self>) {
        tracing::debug!(ops = self.ops.len(), "Batch rolled back");
    }
}
