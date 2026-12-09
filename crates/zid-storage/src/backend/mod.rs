//! Byte-level storage backends.
//!
//! A backend stores opaque `(column family, key) -> value` bytes. It never
//! sees plaintext record values: [`crate::EncryptedStorage`] seals values and
//! hashes sensitive keys before they reach a backend.

pub mod memory;
pub mod postgres;
#[cfg(feature = "rocksdb")]
pub mod rocksdb;

use crate::errors::Result;
use async_trait::async_trait;

/// One write inside an atomic batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchOp {
    /// Insert or replace `key` in `cf`.
    Put {
        cf: String,
        key: Vec<u8>,
        value: Vec<u8>,
    },
    /// Remove `key` from `cf` (no error if absent).
    Delete { cf: String, key: Vec<u8> },
    /// Insert `key` only if it is absent. If it exists, the whole batch
    /// fails with [`crate::StorageError::AlreadyExists`] and applies nothing.
    Insert {
        cf: String,
        key: Vec<u8>,
        value: Vec<u8>,
    },
}

/// Object-safe byte store underneath [`crate::EncryptedStorage`].
#[async_trait]
pub trait KvBackend: Send + Sync {
    /// Short backend name for logs and diagnostics.
    fn backend_name(&self) -> &'static str {
        "custom"
    }

    /// Value stored under `key`, if any.
    async fn get(&self, cf: &str, key: &[u8]) -> Result<Option<Vec<u8>>>;

    /// Insert or replace a value.
    async fn put(&self, cf: &str, key: &[u8], value: &[u8]) -> Result<()>;

    /// Insert only if `key` is absent; `true` if this call inserted it.
    /// Atomic with respect to every other writer of the same backend.
    async fn put_if_absent(&self, cf: &str, key: &[u8], value: &[u8]) -> Result<bool>;

    /// Move `key` from `expected` to `new` only if its stored bytes are
    /// currently exactly `expected`; `true` if this call made the change.
    /// `None` stands for "absent" on either side, so the same call inserts
    /// if absent (`None` to `Some`), replaces (`Some` to `Some`), deletes if
    /// unchanged (`Some` to `None`) or checks absence (`None` to `None`).
    /// Atomic with respect to every other writer of the same backend.
    async fn compare_and_swap(
        &self,
        cf: &str,
        key: &[u8],
        expected: Option<&[u8]>,
        new: Option<&[u8]>,
    ) -> Result<bool>;

    /// Remove `key` (no error if absent).
    async fn delete(&self, cf: &str, key: &[u8]) -> Result<()>;

    /// Whether `key` exists.
    async fn exists(&self, cf: &str, key: &[u8]) -> Result<bool>;

    /// All entries whose key starts with `prefix`, in bytewise key order.
    /// An empty prefix returns the whole column family.
    async fn scan_prefix(&self, cf: &str, prefix: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>>;

    /// At most `limit` entries whose key starts with `prefix` and is greater
    /// than `start_after` (when given), in bytewise key order. Fewer than
    /// `limit` entries means the scan reached the end of the prefix.
    async fn scan_prefix_page(
        &self,
        cf: &str,
        prefix: &[u8],
        start_after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>>;

    /// Apply every op or none of them. Fails with
    /// [`crate::StorageError::AlreadyExists`], applying nothing, when the key
    /// of a [`BatchOp::Insert`] already exists.
    async fn write_batch(&self, ops: Vec<BatchOp>) -> Result<()>;
}

/// Smallest byte string greater than every string starting with `prefix`,
/// or `None` when no such bound exists (empty or all-`0xFF` prefix).
pub(crate) fn prefix_upper_bound(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut bound = prefix.to_vec();
    while let Some(last) = bound.pop() {
        if last < u8::MAX {
            bound.push(last + 1);
            return Some(bound);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::prefix_upper_bound;

    #[test]
    fn prefix_upper_bound_cases() {
        let cases: &[(&[u8], Option<&[u8]>)] = &[
            (b"", None),
            (&[0xFF, 0xFF], None),
            (&[0x01, 0x02], Some(&[0x01, 0x03])),
            (&[0x01, 0xFF], Some(&[0x02])),
            (&[0x00], Some(&[0x01])),
        ];
        for (prefix, expected) in cases {
            assert_eq!(
                prefix_upper_bound(prefix).as_deref(),
                *expected,
                "prefix {prefix:?}"
            );
        }
    }
}
