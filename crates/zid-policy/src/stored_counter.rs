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
/// Each delete only applies if the row is still the value that was found
/// expired, so an attempt counted between the scan and the delete is kept.
/// Keys of these families are bincode `String`s.
pub(crate) async fn remove_where<S, V, F>(storage: &S, cf: &str, expired: F) -> Result<usize>
where
    S: Storage,
    V: Serialize + DeserializeOwned + Send + Sync,
    F: Fn(&V) -> bool,
{
    let rows: Vec<(Vec<u8>, V)> = storage.scan_all(cf).await.map_err(storage_error)?;
    let mut removed = 0;
    for (key_bytes, value) in rows.into_iter().filter(|(_, value)| expired(value)) {
        let Ok(key) = bincode::deserialize::<String>(&key_bytes) else {
            tracing::debug!(cf, "Skipping a row whose key is not a string");
            continue;
        };
        let deleted = storage
            .compare_and_swap_entry(cf, &key, Some(&value), None)
            .await
            .map_err(storage_error)?;
        removed += usize::from(deleted);
    }
    Ok(removed)
}

pub(crate) fn storage_error(error: zid_storage::StorageError) -> PolicyError {
    PolicyError::StorageError(error.to_string())
}
