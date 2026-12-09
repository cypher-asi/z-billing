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
        expected: &[u8],
        new: &[u8],
    ) -> Result<bool> {
        let mut table = self.lock()?;
        match table.get_mut(&entry_key(cf, key)) {
            Some(current) if current.as_slice() == expected => {
                *current = new.to_vec();
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    async fn delete(&self, cf: &str, key: &[u8]) -> Result<()> {
        self.lock()?.remove(&entry_key(cf, key));
        Ok(())
    }

    async fn exists(&self, cf: &str, key: &[u8]) -> Result<bool> {
        Ok(self.lock()?.contains_key(&entry_key(cf, key)))
    }

    async fn scan_prefix(&self, cf: &str, prefix: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let table = self.lock()?;
        let start = Bound::Included(entry_key(cf, prefix));
        let entries = table
            .range((start, Bound::Unbounded))
            .take_while(|((entry_cf, key), _)| entry_cf == cf && key.starts_with(prefix))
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

    #[tokio::test]
    async fn scan_prefix_stays_inside_cf_and_prefix() {
        let backend = MemoryBackend::new();
        backend.put("a", &[1, 1], b"x").await.unwrap();
        backend.put("a", &[1, 2], b"y").await.unwrap();
        backend.put("a", &[2, 0], b"z").await.unwrap();
        backend.put("b", &[1, 3], b"w").await.unwrap();

        let found = backend.scan_prefix("a", &[1]).await.unwrap();
        assert_eq!(
            found,
            vec![(vec![1, 1], b"x".to_vec()), (vec![1, 2], b"y".to_vec())]
        );
        assert_eq!(backend.scan_prefix("a", &[]).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn put_if_absent_keeps_first_value() {
        let backend = MemoryBackend::new();
        assert!(backend.put_if_absent("a", b"k", b"1").await.unwrap());
        assert!(!backend.put_if_absent("a", b"k", b"2").await.unwrap());
        assert_eq!(backend.get("a", b"k").await.unwrap(), Some(b"1".to_vec()));
    }

    #[tokio::test]
    async fn compare_and_swap_only_replaces_the_expected_value() {
        let backend = MemoryBackend::new();
        assert!(!backend
            .compare_and_swap("a", b"k", b"1", b"2")
            .await
            .unwrap());
        backend.put("a", b"k", b"1").await.unwrap();
        assert!(!backend
            .compare_and_swap("a", b"k", b"0", b"2")
            .await
            .unwrap());
        assert!(backend
            .compare_and_swap("a", b"k", b"1", b"2")
            .await
            .unwrap());
        assert_eq!(backend.get("a", b"k").await.unwrap(), Some(b"2".to_vec()));
    }
}
