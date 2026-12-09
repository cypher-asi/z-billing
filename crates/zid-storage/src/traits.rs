//! Storage trait definitions.

use crate::errors::Result;
use async_trait::async_trait;
use serde::{de::DeserializeOwned, Serialize};

/// Storage interface for key-value operations
///
/// This trait abstracts the underlying storage implementation (Postgres in
/// production, memory in tests) to enable testing with mock implementations.
/// Keys are ordered bytewise by their bincode encoding, which is what prefix
/// scans rely on.
#[async_trait]
pub trait Storage: Send + Sync {
    /// Get a value by key from a column family
    ///
    /// # Returns
    ///
    /// `Ok(Some(value))` if key exists, `Ok(None)` if not found
    async fn get<K, V>(&self, cf: &str, key: &K) -> Result<Option<V>>
    where
        K: Serialize + Send + Sync,
        V: DeserializeOwned;

    /// Put a key-value pair into a column family
    async fn put<K, V>(&self, cf: &str, key: &K, value: &V) -> Result<()>
    where
        K: Serialize + Send + Sync,
        V: Serialize + Send + Sync;

    /// Insert a key-value pair only if the key is absent.
    ///
    /// Returns `true` if this call stored the value. Implementations backed by
    /// a shared database must make this atomic so concurrent instances agree
    /// on one winner; this default is only atomic for a single writer.
    async fn put_if_absent<K, V>(&self, cf: &str, key: &K, value: &V) -> Result<bool>
    where
        K: Serialize + Send + Sync,
        V: Serialize + Send + Sync,
    {
        if self.exists(cf, key).await? {
            return Ok(false);
        }
        self.put(cf, key, value).await?;
        Ok(true)
    }

    /// Replace the value under `key` with `new` only if the stored value is
    /// currently `expected` (compared by serialized form).
    ///
    /// Returns `true` if this call stored `new`; `false` if the key is absent
    /// or holds anything else. Implementations backed by a shared database
    /// must make this atomic so of two racing swaps from the same value only
    /// one succeeds; this default is only atomic for a single writer.
    async fn compare_and_swap<K, V>(&self, cf: &str, key: &K, expected: &V, new: &V) -> Result<bool>
    where
        K: Serialize + Send + Sync,
        V: Serialize + DeserializeOwned + Send + Sync,
    {
        let Some(current) = self.get::<K, V>(cf, key).await? else {
            return Ok(false);
        };
        if serialize_value(&current)? != serialize_value(expected)? {
            return Ok(false);
        }
        self.put(cf, key, new).await?;
        Ok(true)
    }

    /// Move `key` from `expected` to `new` only if the stored value is
    /// currently `expected` (compared by serialized form). `None` stands for
    /// "absent" on either side: `None` to `Some` inserts if absent, `Some` to
    /// `None` deletes if unchanged, `None` to `None` checks absence.
    ///
    /// Returns `true` if this call made the change. Implementations backed by
    /// a shared database must make this atomic so of two racing calls from
    /// the same state only one succeeds; this default is only atomic for a
    /// single writer.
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
        let current = self.get::<K, V>(cf, key).await?;
        let matches = match (&current, expected) {
            (None, None) => true,
            (Some(current), Some(expected)) => {
                serialize_value(current)? == serialize_value(expected)?
            }
            _ => false,
        };
        if !matches {
            return Ok(false);
        }
        match new {
            Some(new) => self.put(cf, key, new).await?,
            None => self.delete(cf, key).await?,
        }
        Ok(true)
    }

    /// Delete a key from a column family
    async fn delete<K>(&self, cf: &str, key: &K) -> Result<()>
    where
        K: Serialize + Send + Sync;

    /// Check if a key exists in a column family
    async fn exists<K>(&self, cf: &str, key: &K) -> Result<bool>
    where
        K: Serialize + Send + Sync;

    /// Get multiple values by prefix (range query)
    ///
    /// Returns all key-value pairs where keys start with the given prefix.
    async fn get_by_prefix<K, V>(&self, cf: &str, prefix: &K) -> Result<Vec<(Vec<u8>, V)>>
    where
        K: Serialize + Send + Sync,
        V: DeserializeOwned;

    /// Scan all entries in a column family
    ///
    /// Returns all key-value pairs in the column family.
    /// Use with caution on large column families.
    async fn scan_all<V>(&self, cf: &str) -> Result<Vec<(Vec<u8>, V)>>
    where
        V: DeserializeOwned;

    /// One page of the entries whose key starts with `prefix` (`&()` for the
    /// whole column family), resuming after the cursor `after` from the
    /// previous page.
    ///
    /// At most `limit` rows are read per page; a page may hold fewer
    /// entries than that (rows of a hashed-key family outside the prefix are
    /// skipped) and still have a `next` cursor. Keep calling with `next`
    /// until it is `None`. Pages follow the backend's key order: caller-key
    /// order for plain families, an arbitrary but stable order for hashed
    /// ones. This default reads the whole prefix and slices it.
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
        let mut entries = self.get_by_prefix::<K, V>(cf, prefix).await?;
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        if let Some(after) = after {
            entries.retain(|(key, _)| key.as_slice() > after);
        }
        let more = entries.len() > limit;
        entries.truncate(limit);
        let next = if more {
            entries.last().map(|(key, _)| key.clone())
        } else {
            None
        };
        Ok(ScanPage { entries, next })
    }

    /// Create a new batch for atomic operations
    fn batch(&self) -> Box<dyn Batch>;

    /// Begin a transaction (for multi-CF atomic operations)
    async fn begin_transaction(&self) -> Result<Box<dyn Batch>>;
}

/// One page of a scan; see [`Storage::scan_page`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanPage<V> {
    /// Caller keys (bincode bytes) and values of this page.
    pub entries: Vec<(Vec<u8>, V)>,
    /// Cursor to pass as `after` for the next page; `None` once the scan
    /// is complete.
    pub next: Option<Vec<u8>>,
}

/// Batch interface for atomic operations
///
/// Batches allow multiple operations to be performed atomically.
///
/// Note: This trait works with pre-serialized bytes to maintain object safety.
/// Use the `put_serialized` and `delete_serialized` helper methods, or serialize
/// your keys/values before calling the raw methods.
///
/// Batches only need to be `Send` (not `Sync`) since they are used within a single
/// task context and not shared across threads.
#[async_trait]
pub trait Batch: Send {
    /// Put a pre-serialized key-value pair in the batch
    ///
    /// For type-safe usage, use `BatchExt::put` instead.
    fn put_raw(&mut self, cf: &str, key: Vec<u8>, value: Vec<u8>) -> Result<()>;

    /// Delete a pre-serialized key in the batch
    ///
    /// For type-safe usage, use `BatchExt::delete` instead.
    fn delete_raw(&mut self, cf: &str, key: Vec<u8>) -> Result<()>;

    /// Insert a pre-serialized key-value pair only if the key is absent.
    ///
    /// If any inserted key exists at commit, the whole batch fails with
    /// [`crate::StorageError::AlreadyExists`] and nothing is applied. For
    /// type-safe usage, use `BatchExt::insert` instead.
    fn insert_raw(&mut self, cf: &str, key: Vec<u8>, value: Vec<u8>) -> Result<()>;

    /// Commit the batch atomically
    async fn commit(self: Box<Self>) -> Result<()>;

    /// Rollback the batch (drop without committing)
    fn rollback(self: Box<Self>);
}

/// Extension trait providing type-safe methods for Batch
///
/// This trait provides generic methods that serialize keys and values before
/// calling the raw methods on Batch.
pub trait BatchExt: Batch {
    /// Put a key-value pair in the batch (type-safe)
    fn put<K, V>(&mut self, cf: &str, key: &K, value: &V) -> Result<()>
    where
        K: Serialize,
        V: Serialize,
    {
        let key_bytes = serialize_key(key)?;
        let value_bytes = serialize_value(value)?;
        self.put_raw(cf, key_bytes, value_bytes)
    }

    /// Insert a key-value pair only if the key is absent (type-safe); see
    /// [`Batch::insert_raw`].
    fn insert<K, V>(&mut self, cf: &str, key: &K, value: &V) -> Result<()>
    where
        K: Serialize,
        V: Serialize,
    {
        let key_bytes = serialize_key(key)?;
        let value_bytes = serialize_value(value)?;
        self.insert_raw(cf, key_bytes, value_bytes)
    }

    /// Delete a key in the batch (type-safe)
    fn delete<K>(&mut self, cf: &str, key: &K) -> Result<()>
    where
        K: Serialize,
    {
        let key_bytes = serialize_key(key)?;
        self.delete_raw(cf, key_bytes)
    }
}

/// Automatically implement BatchExt for all types that implement Batch
impl<T: Batch + ?Sized> BatchExt for T {}

/// Helper function to serialize a key
pub(crate) fn serialize_key<K: Serialize>(key: &K) -> Result<Vec<u8>> {
    bincode::serialize(key).map_err(|e| crate::errors::StorageError::Serialization(e.to_string()))
}

/// Helper function to serialize a value
pub(crate) fn serialize_value<V: Serialize>(value: &V) -> Result<Vec<u8>> {
    bincode::serialize(value).map_err(|e| crate::errors::StorageError::Serialization(e.to_string()))
}

/// Helper function to deserialize a value
pub(crate) fn deserialize_value<V: DeserializeOwned>(bytes: &[u8]) -> Result<V> {
    bincode::deserialize(bytes)
        .map_err(|e| crate::errors::StorageError::Deserialization(e.to_string()))
}
