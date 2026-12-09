//! In-memory backend for unit tests of the crates built on [`crate::Storage`].

use super::{BatchOp, KvBackend};
use crate::errors::{Result, StorageError};
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::{Mutex, MutexGuard};

type Table = BTreeMap<(String, Vec<u8>), Vec<u8>>;

/// Byte store held in memory; nothing is persisted.
#[derive(Debug, Default)]
pub struct MemoryBackend {
    table: Mutex<Table>,
}

impl MemoryBackend {
    /// Empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> Result<MutexGuard<'_, Table>> {
        self.table
            .lock()
            .map_err(|_| StorageError::Database("memory store lock poisoned".into()))
    }
}

fn entry_key(cf: &str, key: &[u8]) -> (String, Vec<u8>) {
    (cf.to_owned(), key.to_vec())
}

#[async_trait]
impl KvBackend for MemoryBackend {
    fn backend_name(&self) -> &'static str {
        "memory"
    }

    async fn get(&self, cf: &str, key: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(self.lock()?.get(&entry_key(cf, key)).cloned())
    }

    async fn put(&self, cf: &str, key: &[u8], value: &[u8]) -> Result<()> {
        self.lock()?.insert(entry_key(cf, key), value.to_vec());
        Ok(())
    }

    async fn put_if_absent(&self, cf: &str, key: &[u8], value: &[u8]) -> Result<bool> {
        let mut table = self.lock()?;
        match table.entry(entry_key(cf, key)) {
            std::collections::btree_map::Entry::Occupied(_) => Ok(false),
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(value.to_vec());
                Ok(true)
            }
        }
    }

    async fn compare_and_swap(
        &self,
        cf: &str,
        key: &[u8],
        expected: Option<&[u8]>,
        new: Option<&[u8]>,
    ) -> Result<bool> {
        let mut table = self.lock()?;
        let entry = entry_key(cf, key);
        if table.get(&entry).map(Vec::as_slice) != expected {
            return Ok(false);
        }
        match new {
            Some(value) => table.insert(entry, value.to_vec()),
            None => table.remove(&entry),
        };
        Ok(true)
    }

    async fn delete(&self, cf: &str, key: &[u8]) -> Result<()> {
        self.lock()?.remove(&entry_key(cf, key));
        Ok(())
    }

    async fn exists(&self, cf: &str, key: &[u8]) -> Result<bool> {
        Ok(self.lock()?.contains_key(&entry_key(cf, key)))
    }

    async fn scan_prefix(&self, cf: &str, prefix: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.scan_prefix_page(cf, prefix, None, usize::MAX).await
    }

    async fn scan_prefix_page(
        &self,
        cf: &str,
        prefix: &[u8],
        start_after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let table = self.lock()?;
        let start = match start_after {
            Some(after) if after >= prefix => Bound::Excluded(entry_key(cf, after)),
            _ => Bound::Included(entry_key(cf, prefix)),
        };
        let entries = table
            .range((start, Bound::Unbounded))
            .take_while(|((entry_cf, key), _)| entry_cf == cf && key.starts_with(prefix))
            .take(limit)
            .map(|((_, key), value)| (key.clone(), value.clone()))
            .collect();
        Ok(entries)
    }

    async fn write_batch(&self, ops: Vec<BatchOp>) -> Result<()> {
        let mut table = self.lock()?;
        let conflict = ops.iter().any(|op| match op {
            BatchOp::Insert { cf, key, .. } => table.contains_key(&entry_key(cf, key)),
            _ => false,
        });
        if conflict {
            return Err(StorageError::AlreadyExists);
        }
        for op in ops {
            match op {
                BatchOp::Put { cf, key, value } | BatchOp::Insert { cf, key, value } => {
                    table.insert((cf, key), value);
                }
                BatchOp::Delete { cf, key } => {
                    table.remove(&(cf, key));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conformance::Fixture;
    use std::sync::Arc;

    async fn memory_backend() -> Fixture<dyn KvBackend> {
        Fixture::new(Arc::new(MemoryBackend::new()))
    }

    crate::kv_backend_conformance!(conformance, memory_backend);

    async fn memory_storage() -> Fixture<crate::EncryptedStorage> {
        Fixture::new(Arc::new(crate::EncryptedStorage::open_test().unwrap()))
    }

    // Keeps the macro for `Storage` impls without a `KvBackend` exercised.
    crate::storage_conformance!(typed_only, memory_storage);
}
