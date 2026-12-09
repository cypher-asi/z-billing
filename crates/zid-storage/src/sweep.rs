//! Paged, time-bounded removal of rows: the building block of cleanup jobs.
//!
//! A sweep walks one column family page by page ([`Storage::scan_page`]),
//! asks the caller which rows to remove (plus any index rows that go with
//! them), deletes them in one batch per page and stops when the family is
//! done or the deadline has passed. A sweep cut short reports
//! `complete: false`; the next run starts again from the beginning, where the
//! rows already removed are gone, so the work left over is picked up then.

use crate::errors::Result;
use crate::traits::{serialize_key, Batch, Storage};
use serde::{de::DeserializeOwned, Serialize};
use std::time::Instant;

/// Rows read per page.
pub const SWEEP_PAGE_SIZE: usize = 200;

/// What one sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// Rows read.
    pub scanned: usize,
    /// Rows of the swept family removed (index rows not counted).
    pub removed: usize,
    /// `false` when the deadline stopped the sweep before the end.
    pub complete: bool,
}

/// A row to delete alongside a swept one, e.g. an index entry: its column
/// family and its key in serialized form (see [`key_bytes`]).
pub type ExtraDeletion = (&'static str, Vec<u8>);

/// The serialized form of `key`, as scans return keys and batches take them.
pub fn key_bytes<K: Serialize>(key: &K) -> Result<Vec<u8>> {
    serialize_key(key)
}

/// Remove the rows of `cf` for which `decide` returns `Some(extra)`, along
/// with the `extra` rows it names, until the family is done or `deadline`.
pub async fn sweep<S, V, F>(
    storage: &S,
    cf: &str,
    deadline: Instant,
    mut decide: F,
) -> Result<SweepReport>
where
    S: Storage,
    V: DeserializeOwned + Send,
    F: FnMut(&[u8], &V) -> Option<Vec<ExtraDeletion>> + Send,
{
    let mut report = SweepReport::default();
    let mut after: Option<Vec<u8>> = None;
    loop {
        if Instant::now() >= deadline {
            return Ok(report);
        }
        let page = storage
            .scan_page::<(), V>(cf, &(), after.as_deref(), SWEEP_PAGE_SIZE)
            .await?;
        report.scanned += page.entries.len();
        let mut batch = storage.batch();
        let mut removed = 0;
        for (key, value) in &page.entries {
            let Some(extra) = decide(key, value) else {
                continue;
            };
            batch.delete_raw(cf, key.clone())?;
            for (extra_cf, extra_key) in extra {
                batch.delete_raw(extra_cf, extra_key)?;
            }
            removed += 1;
        }
        commit(batch, removed).await?;
        report.removed += removed;
        match page.next {
            Some(next) => after = Some(next),
            None => {
                report.complete = true;
                return Ok(report);
            }
        }
    }
}

async fn commit(batch: Box<dyn Batch>, removed: usize) -> Result<()> {
    if removed == 0 {
        batch.rollback();
        return Ok(());
    }
    batch.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::column_families::{CF_MACHINE_KEYS_BY_IDENTITY, CF_USED_NONCES};
    use crate::EncryptedStorage;
    use std::time::Duration;

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    #[tokio::test]
    async fn sweep_removes_chosen_rows_and_their_extras() {
        let storage = EncryptedStorage::open_test().unwrap();
        for i in 0..450u64 {
            storage
                .put(CF_USED_NONCES, &format!("n{i}"), &i)
                .await
                .unwrap();
            storage
                .put(CF_MACHINE_KEYS_BY_IDENTITY, &format!("n{i}"), &())
                .await
                .unwrap();
        }
        let report = sweep(&storage, CF_USED_NONCES, later(), |key, expiry: &u64| {
            expiry
                .is_multiple_of(2)
                .then(|| vec![(CF_MACHINE_KEYS_BY_IDENTITY, key.to_vec())])
        })
        .await
        .unwrap();
        assert_eq!(
            (report.scanned, report.removed, report.complete),
            (450, 225, true)
        );
        let left: Vec<(Vec<u8>, u64)> = storage.scan_all(CF_USED_NONCES).await.unwrap();
        assert!(left.iter().all(|(_, expiry)| !expiry.is_multiple_of(2)));
        let index: Vec<(Vec<u8>, ())> =
            storage.scan_all(CF_MACHINE_KEYS_BY_IDENTITY).await.unwrap();
        assert_eq!(index.len(), 225);
    }

    #[tokio::test]
    async fn sweep_past_its_deadline_reports_incomplete() {
        let storage = EncryptedStorage::open_test().unwrap();
        storage
            .put(CF_USED_NONCES, &"n".to_string(), &1u64)
            .await
            .unwrap();
        let report = sweep(&storage, CF_USED_NONCES, Instant::now(), |_, _: &u64| {
            Some(vec![])
        })
        .await
        .unwrap();
        assert_eq!(report, SweepReport::default());
        assert!(storage
            .exists(CF_USED_NONCES, &"n".to_string())
            .await
            .unwrap());
    }
}
