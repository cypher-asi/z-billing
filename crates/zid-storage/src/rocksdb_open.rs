//! Opening encrypted storage in a RocksDB directory, including the one-time
//! move of a legacy (plaintext bincode) directory to the encrypted format.
//!
//! Migration protocol for a directory `P` without the format marker:
//!
//! 1. Read every row with the read-only [`LegacyRocksDb`] reader.
//! 2. Seal and write them, through the same codec as every other backend,
//!    into a fresh `P.v2`, then write the format marker there.
//! 3. Rename `P` to `P.v1-backup` and `P.v2` to `P`.
//!
//! Failure modes and recovery:
//! - A failure in 1 or 2 deletes `P.v2` and leaves `P` untouched; the error
//!   names `P`. The next start retries from scratch.
//! - A crash between the two renames leaves `P.v1-backup` and `P.v2` but no
//!   `P`; the next start finishes the second rename.
//! - `P.v1-backup` is removed on the next start that opens `P` without
//!   migrating, so a bad migration can still be undone by hand until then.

use crate::backend::rocksdb::{RocksDbBackend, FORMAT_ENCRYPTED_V2};
use crate::backend::BatchOp;
use crate::cipher::StorageCipher;
use crate::codec::RecordCodec;
use crate::encrypted::EncryptedStorage;
use crate::errors::{Result, StorageError};
use crate::rocksdb_impl::LegacyRocksDb;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Rows per write batch while migrating.
const MIGRATION_CHUNK: usize = 512;

/// What opening found.
struct Opened {
    backend: RocksDbBackend,
    migrated_rows: Option<usize>,
}

impl EncryptedStorage {
    /// Encrypted storage in the RocksDB directory at `path`, created if
    /// missing. A directory written by an earlier release (plaintext) is
    /// migrated to the encrypted format first, sealed with `cipher`.
    pub async fn rocksdb(path: impl AsRef<Path>, cipher: StorageCipher) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let codec = Arc::new(RecordCodec::new(cipher));
        let worker_codec = Arc::clone(&codec);
        let opened = tokio::task::spawn_blocking(move || open_or_migrate(&path, &worker_codec))
            .await
            .map_err(|e| StorageError::Database(format!("rocksdb open task failed: {e}")))??;
        if let Some(rows) = opened.migrated_rows {
            tracing::info!(
                rows,
                "Migrated the RocksDB directory to the encrypted format"
            );
        }
        Ok(Self::with_codec(Arc::new(opened.backend), codec))
    }
}

/// `path` with `suffix` appended to its last component.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}

fn io_error(path: &Path, what: &str, e: std::io::Error) -> StorageError {
    StorageError::Migration(format!("{what} {}: {e}", path.display()))
}

fn open_or_migrate(path: &Path, codec: &RecordCodec) -> Result<Opened> {
    let (target, backup) = (sibling(path, ".v2"), sibling(path, ".v1-backup"));
    if !path.exists() && target.exists() && backup.exists() {
        std::fs::rename(&target, path).map_err(|e| io_error(path, "finish swap to", e))?;
    }
    if is_legacy(path)? {
        let rows = migrate(path, &target, &backup, codec).map_err(|e| {
            StorageError::Migration(format!(
                "migrating the RocksDB directory {} to the encrypted format: {e}",
                path.display()
            ))
        })?;
        let backend = RocksDbBackend::open_blocking(path)?;
        return Ok(Opened {
            backend,
            migrated_rows: Some(rows),
        });
    }
    let backend = RocksDbBackend::open_blocking(path)?;
    match backend.format_blocking()? {
        Some(format) if format == FORMAT_ENCRYPTED_V2 => {}
        Some(other) => {
            return Err(StorageError::Database(format!(
                "{} has unknown storage format {:?}",
                path.display(),
                String::from_utf8_lossy(&other)
            )))
        }
        // Only this backend creates `zid_meta`, and it only writes the
        // encrypted format, so a missing marker is an interrupted create.
        None => backend.mark_encrypted_blocking()?,
    }
    if backup.exists() {
        std::fs::remove_dir_all(&backup).map_err(|e| io_error(&backup, "remove", e))?;
        tracing::info!(backup = %backup.display(), "Removed the pre-encryption RocksDB backup");
    }
    Ok(Opened {
        backend,
        migrated_rows: None,
    })
}

/// A RocksDB directory written by an earlier release: it exists but has no
/// `zid_meta` column family.
fn is_legacy(path: &Path) -> Result<bool> {
    if !path.join("CURRENT").exists() {
        return Ok(false);
    }
    let families = rocksdb::DB::list_cf(&rocksdb::Options::default(), path).map_err(|e| {
        StorageError::Database(format!("list column families of {}: {e}", path.display()))
    })?;
    Ok(!families
        .iter()
        .any(|cf| cf == crate::backend::rocksdb::CF_META))
}

/// Steps 1-3 of the protocol; returns the number of rows copied.
fn migrate(path: &Path, target: &Path, backup: &Path, codec: &RecordCodec) -> Result<usize> {
    if target.exists() {
        std::fs::remove_dir_all(target).map_err(|e| io_error(target, "remove stale", e))?;
    }
    let copied = copy_sealed(path, target, codec).inspect_err(|_| {
        // Best effort: the next start removes a leftover target anyway.
        let _ = std::fs::remove_dir_all(target);
    })?;
    if backup.exists() {
        std::fs::remove_dir_all(backup).map_err(|e| io_error(backup, "remove old", e))?;
    }
    std::fs::rename(path, backup).map_err(|e| io_error(path, "move aside", e))?;
    std::fs::rename(target, path).map_err(|e| io_error(target, "move into place", e))?;
    Ok(copied)
}

/// Copy every row of the legacy directory into a new encrypted one.
fn copy_sealed(path: &Path, target: &Path, codec: &RecordCodec) -> Result<usize> {
    let legacy = LegacyRocksDb::open(path)?;
    let backend = RocksDbBackend::open_blocking(target)?;
    let mut copied = 0;
    for cf in legacy.known_column_families() {
        let mut ops = Vec::with_capacity(MIGRATION_CHUNK);
        legacy.for_each_row(cf, |key, value| {
            let stored_key = codec.stored_key(cf, key)?;
            let sealed = codec.seal(cf, key, &stored_key, value)?;
            ops.push(BatchOp::Put {
                cf: cf.to_owned(),
                key: stored_key,
                value: sealed,
            });
            copied += 1;
            if ops.len() >= MIGRATION_CHUNK {
                backend.write_blocking(&std::mem::take(&mut ops))?;
            }
            Ok(())
        })?;
        backend.write_blocking(&ops)?;
    }
    backend.mark_encrypted_blocking()?;
    Ok(copied)
}
