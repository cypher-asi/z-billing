//! RocksDB storage implementation.
//!
//! The backend of the desktop app's embedded server and of self-hosted
//! servers without `DATABASE_URL`: one local process owns the database
//! directory. Values are stored as plain bincode (the on-disk format of
//! earlier releases, so existing local databases keep opening); the hosted
//! server uses [`crate::EncryptedStorage`] on Postgres instead.

use crate::{
    column_families::all_column_families,
    errors::{Result, StorageError},
    traits::{deserialize_value, serialize_key, serialize_value, Batch, Storage},
};
use async_trait::async_trait;
use rocksdb::{Options, WriteBatch, DB};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
use tracing::debug;

/// RocksDB storage implementation
pub struct RocksDbStorage {
    db: Arc<DB>,
    /// Serializes conditional writes (`put_if_absent`, `compare_and_swap`) so
    /// two tasks cannot both win.
    insert_lock: Arc<Mutex<()>>,
}

impl RocksDbStorage {
    /// Open RocksDB database at the specified path
    ///
    /// Creates all required column families if they don't exist.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let mut opts = Options::default();
        opts.create_if_missing(true);
        opts.create_missing_column_families(true);

        let required: Vec<&str> = all_column_families();

        // Discover any legacy column families left on disk from previous schema
        // versions so RocksDB doesn't refuse to open.
        let on_disk_cfs = if path.as_ref().exists() {
            DB::list_cf(&opts, &path).unwrap_or_default()
        } else {
            Vec::new()
        };

        let mut open_cfs: Vec<String> = required.iter().map(|s| s.to_string()).collect();
        for cf in &on_disk_cfs {
            if cf != "default" && !required.contains(&cf.as_str()) {
                debug!("Including legacy column family for migration: {}", cf);
                open_cfs.push(cf.clone());
            }
        }

        let cf_refs: Vec<&str> = open_cfs.iter().map(|s| s.as_str()).collect();
        let mut db = DB::open_cf(&opts, &path, &cf_refs)
            .map_err(|e| StorageError::Database(e.to_string()))?;

        // Drop legacy column families that are no longer part of the schema
        for cf in &on_disk_cfs {
            if cf != "default" && !required.contains(&cf.as_str()) {
                debug!("Dropping legacy column family: {}", cf);
                if let Err(e) = db.drop_cf(cf) {
                    debug!("Failed to drop legacy column family {}: {}", cf, e);
                }
            }
        }

        debug!("Opened RocksDB at {:?}", path.as_ref());

        Ok(Self {
            db: Arc::new(db),
            insert_lock: Arc::new(Mutex::new(())),
        })
    }

    /// Get column family handle
    fn cf_handle(&self, cf: &str) -> Result<&rocksdb::ColumnFamily> {
        self.db
            .cf_handle(cf)
            .ok_or_else(|| StorageError::InvalidColumnFamily(cf.to_string()))
    }
}

#[async_trait]
impl Storage for RocksDbStorage {
    async fn get<K, V>(&self, cf: &str, key: &K) -> Result<Option<V>>
    where
        K: Serialize + Send + Sync,
        V: DeserializeOwned,
    {
        let cf_handle = self.cf_handle(cf)?;
        let key_bytes = serialize_key(key)?;

        let result = self
            .db
            .get_cf(cf_handle, &key_bytes)
            .map_err(|e| StorageError::Database(e.to_string()))?;

        match result {
            Some(bytes) => {
                let value = deserialize_value(&bytes)?;
                Ok(Some(value))
            }
            None => Ok(None),
        }
    }

    async fn put<K, V>(&self, cf: &str, key: &K, value: &V) -> Result<()>
    where
        K: Serialize + Send + Sync,
        V: Serialize + Send + Sync,
    {
        let cf_handle = self.cf_handle(cf)?;
        let key_bytes = serialize_key(key)?;
        let value_bytes = serialize_value(value)?;

        self.db
            .put_cf(cf_handle, &key_bytes, &value_bytes)
            .map_err(|e| StorageError::Database(e.to_string()))?;

        Ok(())
    }

    async fn put_if_absent<K, V>(&self, cf: &str, key: &K, value: &V) -> Result<bool>
    where
        K: Serialize + Send + Sync,
        V: Serialize + Send + Sync,
    {
        let cf_handle = self.cf_handle(cf)?;
        let key_bytes = serialize_key(key)?;
        let value_bytes = serialize_value(value)?;
        let _guard = self
            .insert_lock
            .lock()
            .map_err(|_| StorageError::Database("insert lock poisoned".into()))?;
        let existing = self
            .db
            .get_pinned_cf(cf_handle, &key_bytes)
            .map_err(|e| StorageError::Database(e.to_string()))?;
        if existing.is_some() {
            return Ok(false);
        }
        self.db
            .put_cf(cf_handle, &key_bytes, &value_bytes)
            .map_err(|e| StorageError::Database(e.to_string()))?;
        Ok(true)
    }

    async fn compare_and_swap<K, V>(&self, cf: &str, key: &K, expected: &V, new: &V) -> Result<bool>
    where
        K: Serialize + Send + Sync,
        V: Serialize + DeserializeOwned + Send + Sync,
    {
        let cf_handle = self.cf_handle(cf)?;
        let key_bytes = serialize_key(key)?;
        let expected_bytes = serialize_value(expected)?;
        let new_bytes = serialize_value(new)?;
        // One local process owns the directory; the lock makes the check and
        // the write one step for every conditional writer in it.
        let _guard = self
            .insert_lock
            .lock()
            .map_err(|_| StorageError::Database("insert lock poisoned".into()))?;
        let current = self
            .db
            .get_pinned_cf(cf_handle, &key_bytes)
            .map_err(|e| StorageError::Database(e.to_string()))?;
        if current.as_deref() != Some(expected_bytes.as_slice()) {
            return Ok(false);
        }
        self.db
            .put_cf(cf_handle, &key_bytes, &new_bytes)
            .map_err(|e| StorageError::Database(e.to_string()))?;
        Ok(true)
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
        let cf_handle = self.cf_handle(cf)?;
        let key_bytes = serialize_key(key)?;
        let expected_bytes = expected.map(serialize_value).transpose()?;
        let new_bytes = new.map(serialize_value).transpose()?;
        let _guard = self
            .insert_lock
            .lock()
            .map_err(|_| StorageError::Database("insert lock poisoned".into()))?;
        let current = self
            .db
            .get_pinned_cf(cf_handle, &key_bytes)
            .map_err(|e| StorageError::Database(e.to_string()))?;
        if current.as_deref() != expected_bytes.as_deref() {
            return Ok(false);
        }
        let written = match new_bytes {
            Some(bytes) => self.db.put_cf(cf_handle, &key_bytes, bytes),
            None => self.db.delete_cf(cf_handle, &key_bytes),
        };
        written.map_err(|e| StorageError::Database(e.to_string()))?;
        Ok(true)
    }

    async fn delete<K>(&self, cf: &str, key: &K) -> Result<()>
    where
        K: Serialize + Send + Sync,
    {
        let cf_handle = self.cf_handle(cf)?;
        let key_bytes = serialize_key(key)?;

        self.db
            .delete_cf(cf_handle, &key_bytes)
            .map_err(|e| StorageError::Database(e.to_string()))?;

        Ok(())
    }

    async fn exists<K>(&self, cf: &str, key: &K) -> Result<bool>
    where
        K: Serialize + Send + Sync,
    {
        let cf_handle = self.cf_handle(cf)?;
        let key_bytes = serialize_key(key)?;

        let result = self
            .db
            .get_cf(cf_handle, &key_bytes)
            .map_err(|e| StorageError::Database(e.to_string()))?;

        Ok(result.is_some())
    }

    async fn get_by_prefix<K, V>(&self, cf: &str, prefix: &K) -> Result<Vec<(Vec<u8>, V)>>
    where
        K: Serialize + Send + Sync,
        V: DeserializeOwned,
    {
        let cf_handle = self.cf_handle(cf)?;
        let prefix_bytes = serialize_key(prefix)?;

        let mut results = Vec::new();

        // Use iterator with From mode to seek to the prefix position
        // This works without needing a prefix extractor configured
        let iter = self.db.iterator_cf(
            cf_handle,
            rocksdb::IteratorMode::From(&prefix_bytes, rocksdb::Direction::Forward),
        );

        for item in iter {
            let (key, value) = item.map_err(|e| StorageError::Database(e.to_string()))?;

            // Check if key still has prefix
            if key.starts_with(&prefix_bytes) {
                let deserialized_value = deserialize_value(&value)?;
                results.push((key.to_vec(), deserialized_value));
            } else {
                // Keys are sorted, so once we're past the prefix, we're done
                break;
            }
        }

        Ok(results)
    }

    async fn scan_all<V>(&self, cf: &str) -> Result<Vec<(Vec<u8>, V)>>
    where
        V: DeserializeOwned,
    {
        let cf_handle = self.cf_handle(cf)?;

        let mut results = Vec::new();
        let iter = self.db.iterator_cf(cf_handle, rocksdb::IteratorMode::Start);

        for item in iter {
            let (key, value) = item.map_err(|e| StorageError::Database(e.to_string()))?;
            let deserialized_value = deserialize_value(&value)?;
            results.push((key.to_vec(), deserialized_value));
        }

        Ok(results)
    }

    fn batch(&self) -> Box<dyn Batch> {
        Box::new(RocksDbBatch {
            db: Arc::clone(&self.db),
            write_batch: WriteBatch::default(),
            inserts: Vec::new(),
            insert_lock: Arc::clone(&self.insert_lock),
        })
    }

    async fn begin_transaction(&self) -> Result<Box<dyn Batch>> {
        // For RocksDB, transactions are the same as batches
        Ok(self.batch())
    }
}

/// RocksDB batch implementation
pub struct RocksDbBatch {
    db: Arc<DB>,
    write_batch: WriteBatch,
    /// `(cf, key)` of every insert, checked for absence at commit.
    inserts: Vec<(String, Vec<u8>)>,
    insert_lock: Arc<Mutex<()>>,
}

impl RocksDbBatch {
    fn any_insert_taken(&self) -> Result<bool> {
        for (cf, key) in &self.inserts {
            let cf_handle = self
                .db
                .cf_handle(cf)
                .ok_or_else(|| StorageError::InvalidColumnFamily(cf.clone()))?;
            let found = self
                .db
                .get_pinned_cf(cf_handle, key)
                .map_err(|e| StorageError::Database(e.to_string()))?;
            if found.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[async_trait]
impl Batch for RocksDbBatch {
    fn put_raw(&mut self, cf: &str, key: Vec<u8>, value: Vec<u8>) -> Result<()> {
        let cf_handle = self
            .db
            .cf_handle(cf)
            .ok_or_else(|| StorageError::InvalidColumnFamily(cf.to_string()))?;

        self.write_batch.put_cf(cf_handle, &key, &value);

        Ok(())
    }

    fn delete_raw(&mut self, cf: &str, key: Vec<u8>) -> Result<()> {
        let cf_handle = self
            .db
            .cf_handle(cf)
            .ok_or_else(|| StorageError::InvalidColumnFamily(cf.to_string()))?;

        self.write_batch.delete_cf(cf_handle, &key);

        Ok(())
    }

    fn insert_raw(&mut self, cf: &str, key: Vec<u8>, value: Vec<u8>) -> Result<()> {
        self.put_raw(cf, key.clone(), value)?;
        self.inserts.push((cf.to_owned(), key));
        Ok(())
    }

    async fn commit(self: Box<Self>) -> Result<()> {
        // The lock makes the absence check and the write one step for every
        // conditional writer of this process (the only writer of the files).
        let _guard = self
            .insert_lock
            .lock()
            .map_err(|_| StorageError::Database("insert lock poisoned".into()))?;
        if self.any_insert_taken()? {
            return Err(StorageError::AlreadyExists);
        }
        self.db
            .write(self.write_batch)
            .map_err(|e| StorageError::Database(e.to_string()))?;

        debug!("Batch committed successfully");
        Ok(())
    }

    fn rollback(self: Box<Self>) {
        // WriteBatch is dropped, no commit
        debug!("Batch rolled back");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conformance::Fixture;

    fn open() -> (RocksDbStorage, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (RocksDbStorage::open(dir.path()).unwrap(), dir)
    }

    async fn rocksdb_storage() -> Fixture<RocksDbStorage> {
        let (storage, dir) = open();
        Fixture::with_guard(Arc::new(storage), dir)
    }

    crate::storage_conformance!(conformance, rocksdb_storage);

    #[tokio::test]
    async fn rocksdb_opens_the_opaque_login_state_column_family() {
        let (storage, _dir) = open();
        let key = uuid::Uuid::new_v4();
        storage
            .put(crate::CF_OPAQUE_LOGIN_STATE, &key, &7u64)
            .await
            .unwrap();
        assert_eq!(
            storage
                .get(crate::CF_OPAQUE_LOGIN_STATE, &key)
                .await
                .unwrap(),
            Some(7u64)
        );
    }

    #[tokio::test]
    async fn rocksdb_reopens_with_its_data() {
        let dir = tempfile::tempdir().unwrap();
        let key = uuid::Uuid::new_v4();
        {
            let storage = RocksDbStorage::open(dir.path()).unwrap();
            storage.put(crate::CF_IDENTITIES, &key, &1u8).await.unwrap();
        }
        let storage = RocksDbStorage::open(dir.path()).unwrap();
        assert_eq!(
            storage.get(crate::CF_IDENTITIES, &key).await.unwrap(),
            Some(1u8)
        );
    }
}
