//! Atomic read-modify-write of one stored counter row.
//!
//! Counters shared by serverless instances live in the database, so a plain
//! get-then-put would lose updates under concurrency. [`update`] retries a
//! compare-and-swap (or an insert-if-absent for a new row) until it wins,
//! which the Postgres backend makes atomic across instances.

use crate::errors::{PolicyError, Result};
use serde::{de::DeserializeOwned, Serialize};
use zid_storage::Storage;

/// Retries before giving up on a contended row.
const MAX_SWAP_ATTEMPTS: usize = 16;

/// What [`update`] decided for a row.
pub(crate) enum Change<V> {
    /// Leave the row as it is.
    Keep,
    /// Store this value.
    Store(V),
}

/// Apply `decide` to the row under `key` until the write wins.
///
/// `decide` sees the current value (`None` for no row) and may be called
/// several times. Returns the value written, or the unchanged current one.
/// A row that stays contended after [`MAX_SWAP_ATTEMPTS`] is an error, which
/// callers treat as "limited" (fail closed).
pub(crate) async fn update<S, V, F>(
    storage: &S,
    cf: &str,
    key: &str,
    mut decide: F,
) -> Result<Option<V>>
where
    S: Storage,
    V: Serialize + DeserializeOwned + Send + Sync,
    F: FnMut(Option<&V>) -> Change<V>,
{
    let key = key.to_string();
    for _ in 0..MAX_SWAP_ATTEMPTS {
        let current: Option<V> = storage.get(cf, &key).await.map_err(storage_error)?;
        let new = match decide(current.as_ref()) {
            Change::Keep => return Ok(current),
            Change::Store(new) => new,
        };
        let stored = match &current {
            None => storage.put_if_absent(cf, &key, &new).await,
            Some(current) => storage.compare_and_swap(cf, &key, current, &new).await,
        }
        .map_err(storage_error)?;
        if stored {
            return Ok(Some(new));
        }
    }
    Err(PolicyError::RateLimitExceeded(format!(
        "{cf} row is contended; try again"
    )))
}

/// Delete every row of `cf` for which `expired` holds; returns the count.
///
/// A row updated between the scan and the delete is removed too, which only
/// forgets recent attempts of that one key; the next cleanup run is later.
pub(crate) async fn remove_where<S, V, F>(storage: &S, cf: &str, expired: F) -> Result<usize>
where
    S: Storage,
    V: DeserializeOwned,
    F: Fn(&V) -> bool,
{
    let rows: Vec<(Vec<u8>, V)> = storage.scan_all(cf).await.map_err(storage_error)?;
    let mut batch = storage.batch();
    let mut removed = 0;
    for (key, value) in rows {
        if expired(&value) {
            batch.delete_raw(cf, key).map_err(storage_error)?;
            removed += 1;
        }
    }
    if removed == 0 {
        batch.rollback();
        return Ok(0);
    }
    batch.commit().await.map_err(storage_error)?;
    Ok(removed)
}

pub(crate) fn storage_error(error: zid_storage::StorageError) -> PolicyError {
    PolicyError::StorageError(error.to_string())
}
