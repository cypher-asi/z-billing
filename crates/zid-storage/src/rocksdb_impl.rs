//! Read-only reader of RocksDB directories written before the encrypted
//! format (plain bincode values under plain keys).
//!
//! Its only job is to feed the one-time migration in
//! [`crate::EncryptedStorage::rocksdb`]. It opens the directory read-only, so
//! a failed migration leaves the old data exactly as it was.

use crate::column_families::all_column_families;
use crate::errors::{Result, StorageError};
use rocksdb::{IteratorMode, Options, DB};
use std::path::Path;

/// A legacy (plaintext) RocksDB directory, opened read-only.
pub(crate) struct LegacyRocksDb {
    db: DB,
    column_families: Vec<String>,
}

impl LegacyRocksDb {
    /// Open the directory at `path` read-only, with every column family on
    /// disk.
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let opts = Options::default();
        let column_families = DB::list_cf(&opts, path).map_err(|e| {
            StorageError::Database(format!("list column families of {}: {e}", path.display()))
        })?;
        let db = DB::open_cf_for_read_only(&opts, path, &column_families, false).map_err(|e| {
            StorageError::Database(format!("open {} read-only: {e}", path.display()))
        })?;
        Ok(Self {
            db,
            column_families,
        })
    }

    /// Column families present on disk that are part of the current schema.
    /// Families of earlier schemas were already dropped by the old opener on
    /// every start, so anything left in them is not migrated.
    pub(crate) fn known_column_families(&self) -> Vec<&'static str> {
        all_column_families()
            .into_iter()
            .filter(|cf| self.column_families.iter().any(|on_disk| on_disk == cf))
            .collect()
    }

    /// Visit every `(key, value)` of `cf` in key order.
    pub(crate) fn for_each_row(
        &self,
        cf: &str,
        mut visit: impl FnMut(&[u8], &[u8]) -> Result<()>,
    ) -> Result<()> {
        let handle = self
            .db
            .cf_handle(cf)
            .ok_or_else(|| StorageError::InvalidColumnFamily(cf.to_owned()))?;
        for item in self.db.iterator_cf(handle, IteratorMode::Start) {
            let (key, value) =
                item.map_err(|e| StorageError::Database(format!("read legacy {cf}: {e}")))?;
            visit(&key, &value)?;
        }
        Ok(())
    }
}
