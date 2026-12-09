//! Re-keying of rows written before their column family was hashed.
//!
//! A family in [`LEGACY_PLAIN_KEY_COLUMN_FAMILIES`] may still hold rows
//! stored under the plain bincode key with a bare sealed value. The migration
//! moves each such row to `HMAC(lookup_key, cf || key)` in the hashed layout
//! (see [`crate::codec`]) and deletes the plain row.
//!
//! Invariants and failure modes:
//! - Idempotent: current rows are recognised by their key hash and skipped.
//! - Safe under concurrent instances: the hashed row is inserted with
//!   `put_if_absent`, so a hashed row written since the deploy (newer than the
//!   legacy one) or by another migrating instance is kept.
//! - Interrupted runs leave at worst both rows; the next run sees the hashed
//!   row present and only deletes the plain one.
//! - A completion marker in [`CF_STORAGE_MIGRATIONS`] is written after a clean
//!   pass, so later starts do one point lookup instead of a full scan.
//! - A row that does not decrypt fails the run (and startup) with
//!   [`crate::StorageError::Crypto`] rather than being skipped silently.

use crate::backend::KvBackend;
use crate::codec::RecordCodec;
use crate::column_families::{CF_STORAGE_MIGRATIONS, LEGACY_PLAIN_KEY_COLUMN_FAMILIES};
use crate::encrypted::EncryptedStorage;
use crate::errors::Result;
use crate::traits::Storage;
use std::time::{SystemTime, UNIX_EPOCH};

/// What a key migration run changed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct KeyMigrationReport {
    /// Column families scanned (those without a completion marker).
    pub families_scanned: usize,
    /// Legacy rows moved to their hashed key.
    pub rekeyed: usize,
    /// Legacy rows dropped because a hashed row already existed.
    pub superseded: usize,
}

impl EncryptedStorage {
    /// Move plain-key rows of [`LEGACY_PLAIN_KEY_COLUMN_FAMILIES`] to hashed
    /// keys. Safe to run at every startup and from several instances at once.
    pub async fn migrate_legacy_keys(&self) -> Result<KeyMigrationReport> {
        let mut report = KeyMigrationReport::default();
        for cf in LEGACY_PLAIN_KEY_COLUMN_FAMILIES {
            let marker = marker_key(cf);
            if self.exists(CF_STORAGE_MIGRATIONS, &marker).await? {
                continue;
            }
            let (rekeyed, superseded) = rekey_family(self.backend(), self.codec(), cf).await?;
            self.put(CF_STORAGE_MIGRATIONS, &marker, &unix_now())
                .await?;
            tracing::info!(cf, rekeyed, superseded, "Hashed legacy plain storage keys");
            report.families_scanned += 1;
            report.rekeyed += rekeyed;
            report.superseded += superseded;
        }
        Ok(report)
    }
}

/// Marker row name for the hashed-key migration of `cf`.
pub(crate) fn marker_key(cf: &str) -> String {
    format!("hashed-keys:{cf}:v1")
}

/// Re-key every legacy row of `cf`; returns (re-keyed, superseded) counts.
async fn rekey_family(
    backend: &dyn KvBackend,
    codec: &RecordCodec,
    cf: &str,
) -> Result<(usize, usize)> {
    let (mut rekeyed, mut superseded) = (0, 0);
    for (stored_key, sealed) in backend.scan_prefix(cf, &[]).await? {
        let (record, is_legacy) = codec.open_maybe_legacy(cf, &stored_key, &sealed)?;
        if !is_legacy {
            continue;
        }
        let hashed_key = codec.stored_key(cf, &record.key)?;
        let resealed = codec.seal(cf, &record.key, &hashed_key, &record.value)?;
        if backend.put_if_absent(cf, &hashed_key, &resealed).await? {
            rekeyed += 1;
        } else {
            superseded += 1;
        }
        backend.delete(cf, &stored_key).await?;
    }
    Ok((rekeyed, superseded))
}

fn unix_now() -> u64 {
    // A clock before 1970 only affects the informational timestamp.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "key_migration_tests.rs"]
pub(crate) mod tests;
