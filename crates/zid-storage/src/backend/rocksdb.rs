//! RocksDB backend: the local store of the desktop app's embedded server and
//! of single-node self-hosted servers.
//!
//! Layout: one RocksDB column family per zid column family, holding the
//! bytes [`crate::EncryptedStorage`] hands down (sealed values, hashed keys
//! for hashed families), plus `zid_meta`, which only this backend uses and
//! which records the on-disk format (see [`FORMAT_KEY`]).
//!
//! Invariants:
//! - One process owns the directory (RocksDB takes a file lock).
//! - Every write takes `write_lock`, so conditional writes (`put_if_absent`,
//!   `compare_and_swap`, batches with inserts) are atomic against all other
//!   writes of the process; reads take no lock.
//! - RocksDB calls block, so each one runs on Tokio's blocking pool.

use super::{BatchOp, KvBackend};
use crate::column_families::all_column_families;
use crate::errors::{Result, StorageError};
use async_trait::async_trait;
use rocksdb::{IteratorMode, Options, WriteBatch, DB};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Column family holding backend metadata; never visible to callers.
pub(crate) const CF_META: &str = "zid_meta";
/// Key in [`CF_META`] naming the on-disk format.
pub(crate) const FORMAT_KEY: &[u8] = b"format";
/// Format written by this backend: values sealed by `EncryptedStorage`.
pub(crate) const FORMAT_ENCRYPTED_V2: &[u8] = b"encrypted-v2";

type Rows = Vec<(Vec<u8>, Vec<u8>)>;

/// Byte store in a local RocksDB directory.
pub struct RocksDbBackend {
    db: Arc<DB>,
    write_lock: Arc<Mutex<()>>,
    path: PathBuf,
}

impl std::fmt::Debug for RocksDbBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RocksDbBackend")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

fn db_error(path: &Path, what: &str, e: impl std::fmt::Display) -> StorageError {
    StorageError::Database(format!("rocksdb {what} at {}: {e}", path.display()))
}

impl RocksDbBackend {
    /// Open (or create) the directory at `path` with every zid column family.
    /// Blocking; async callers go through [`crate::EncryptedStorage::rocksdb`].
    pub(crate) fn open_blocking(path: &Path) -> Result<Self> {
        let mut opts = Options::default();
        opts.create_if_missing(true);
        opts.create_missing_column_families(true);
        let mut cfs = all_column_families();
        cfs.push(CF_META);
        // Column families of earlier schema versions must be listed to open.
        let on_disk = DB::list_cf(&opts, path).unwrap_or_default();
        let extra: Vec<String> = on_disk
            .into_iter()
            .filter(|cf| cf != "default" && !cfs.contains(&cf.as_str()))
            .collect();
        let names = cfs.iter().copied().chain(extra.iter().map(String::as_str));
        let db = DB::open_cf(&opts, path, names).map_err(|e| db_error(path, "open", e))?;
        Ok(Self {
            db: Arc::new(db),
            write_lock: Arc::new(Mutex::new(())),
            path: path.to_path_buf(),
        })
    }

    /// The on-disk format marker, if any.
    pub(crate) fn format_blocking(&self) -> Result<Option<Vec<u8>>> {
        get_blocking(&self.db, &self.path, CF_META, FORMAT_KEY)
    }

    /// Record that this directory holds the encrypted format.
    pub(crate) fn mark_encrypted_blocking(&self) -> Result<()> {
        let handle = cf_handle(&self.db, CF_META)?;
        self.db
            .put_cf(handle, FORMAT_KEY, FORMAT_ENCRYPTED_V2)
            .map_err(|e| db_error(&self.path, "write format marker", e))
    }

    /// Apply `ops` atomically from a blocking context (the migration).
    pub(crate) fn write_blocking(&self, ops: &[BatchOp]) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        write_batch_blocking(&self.db, &self.path, &self.write_lock, ops)
    }

    /// Run `op` on the blocking pool with the database handle.
    async fn blocking<T, F>(&self, op: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&DB, &Path, &Mutex<()>) -> Result<T> + Send + 'static,
    {
        let (db, lock, path) = (
            Arc::clone(&self.db),
            Arc::clone(&self.write_lock),
            self.path.clone(),
        );
        tokio::task::spawn_blocking(move || op(&db, &path, &lock))
            .await
            .map_err(|e| StorageError::Database(format!("rocksdb task failed: {e}")))?
    }
}

fn cf_handle<'a>(db: &'a DB, cf: &str) -> Result<&'a rocksdb::ColumnFamily> {
    db.cf_handle(cf)
        .ok_or_else(|| StorageError::InvalidColumnFamily(cf.to_owned()))
}

fn lock(write_lock: &Mutex<()>) -> Result<std::sync::MutexGuard<'_, ()>> {
    write_lock
        .lock()
        .map_err(|_| StorageError::Database("rocksdb write lock poisoned".into()))
}

fn get_blocking(db: &DB, path: &Path, cf: &str, key: &[u8]) -> Result<Option<Vec<u8>>> {
    db.get_cf(cf_handle(db, cf)?, key)
        .map_err(|e| db_error(path, &format!("get in {cf}"), e))
}

fn scan_blocking(
    db: &DB,
    path: &Path,
    cf: &str,
    prefix: &[u8],
    start_after: Option<&[u8]>,
    limit: usize,
) -> Result<Rows> {
    let start = match start_after {
        Some(after) if after >= prefix => after,
        _ => prefix,
    };
    let iter = db.iterator_cf(
        cf_handle(db, cf)?,
        IteratorMode::From(start, rocksdb::Direction::Forward),
    );
    let mut rows = Vec::new();
    for item in iter {
        if rows.len() >= limit {
            break;
        }
        let (key, value) = item.map_err(|e| db_error(path, &format!("scan {cf}"), e))?;
        if !key.starts_with(prefix) {
            break;
        }
        if start_after.is_some_and(|after| key.as_ref() <= after) {
            continue;
        }
        rows.push((key.to_vec(), value.to_vec()));
    }
    Ok(rows)
}

fn write_batch_blocking(
    db: &DB,
    path: &Path,
    write_lock: &Mutex<()>,
    ops: &[BatchOp],
) -> Result<()> {
    let mut batch = WriteBatch::default();
    for op in ops {
        match op {
            BatchOp::Put { cf, key, value } | BatchOp::Insert { cf, key, value } => {
                batch.put_cf(cf_handle(db, cf)?, key, value)
            }
            BatchOp::Delete { cf, key } => batch.delete_cf(cf_handle(db, cf)?, key),
        }
    }
    let _guard = lock(write_lock)?;
    for op in ops {
        if let BatchOp::Insert { cf, key, .. } = op {
            if get_blocking(db, path, cf, key)?.is_some() {
                return Err(StorageError::AlreadyExists);
            }
        }
    }
    db.write(batch)
        .map_err(|e| db_error(path, "batch write", e))
}

fn compare_and_swap_blocking(
    db: &DB,
    path: &Path,
    write_lock: &Mutex<()>,
    cf: &str,
    key: &[u8],
    expected: Option<&[u8]>,
    new: Option<&[u8]>,
) -> Result<bool> {
    let handle = cf_handle(db, cf)?;
    let _guard = lock(write_lock)?;
    if get_blocking(db, path, cf, key)?.as_deref() != expected {
        return Ok(false);
    }
    let written = match new {
        Some(value) => db.put_cf(handle, key, value),
        None => db.delete_cf(handle, key),
    };
    written.map_err(|e| db_error(path, &format!("swap in {cf}"), e))?;
    Ok(true)
}

#[async_trait]
impl KvBackend for RocksDbBackend {
    fn backend_name(&self) -> &'static str {
        "rocksdb"
    }

    async fn get(&self, cf: &str, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let (cf, key) = (cf.to_owned(), key.to_vec());
        self.blocking(move |db, path, _| get_blocking(db, path, &cf, &key))
            .await
    }

    async fn put(&self, cf: &str, key: &[u8], value: &[u8]) -> Result<()> {
        let op = BatchOp::Put {
            cf: cf.to_owned(),
            key: key.to_vec(),
            value: value.to_vec(),
        };
        self.write_batch(vec![op]).await
    }

    async fn put_if_absent(&self, cf: &str, key: &[u8], value: &[u8]) -> Result<bool> {
        self.compare_and_swap(cf, key, None, Some(value)).await
    }

    async fn compare_and_swap(
        &self,
        cf: &str,
        key: &[u8],
        expected: Option<&[u8]>,
        new: Option<&[u8]>,
    ) -> Result<bool> {
        let (cf, key) = (cf.to_owned(), key.to_vec());
        let (expected, new) = (expected.map(<[u8]>::to_vec), new.map(<[u8]>::to_vec));
        self.blocking(move |db, path, write_lock| {
            let (expected, new) = (expected.as_deref(), new.as_deref());
            compare_and_swap_blocking(db, path, write_lock, &cf, &key, expected, new)
        })
        .await
    }

    async fn delete(&self, cf: &str, key: &[u8]) -> Result<()> {
        let op = BatchOp::Delete {
            cf: cf.to_owned(),
            key: key.to_vec(),
        };
        self.write_batch(vec![op]).await
    }

    async fn exists(&self, cf: &str, key: &[u8]) -> Result<bool> {
        Ok(self.get(cf, key).await?.is_some())
    }

    async fn scan_prefix(&self, cf: &str, prefix: &[u8]) -> Result<Rows> {
        self.scan_prefix_page(cf, prefix, None, usize::MAX).await
    }

    async fn scan_prefix_page(
        &self,
        cf: &str,
        prefix: &[u8],
        start_after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Rows> {
        let (cf, prefix) = (cf.to_owned(), prefix.to_vec());
        let start_after = start_after.map(<[u8]>::to_vec);
        self.blocking(move |db, path, _| {
            scan_blocking(db, path, &cf, &prefix, start_after.as_deref(), limit)
        })
        .await
    }

    async fn write_batch(&self, ops: Vec<BatchOp>) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        self.blocking(move |db, path, write_lock| write_batch_blocking(db, path, write_lock, &ops))
            .await
    }
}

#[cfg(test)]
#[path = "rocksdb_tests.rs"]
mod tests;
