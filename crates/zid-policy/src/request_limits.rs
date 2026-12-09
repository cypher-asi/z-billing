//! Fixed-window request limits per client IP and per identity, shared by
//! every server instance.
//!
//! Each key (`request:<ip>`, `identity:<id>`) is one [`IpWindow`] row in
//! [`CF_IP_RATE_LIMITS`], updated by compare-and-swap, so the limit is one
//! global count rather than one count per instance. Rows are read lazily,
//! per key, when a request needs them: nothing is loaded at startup, so a
//! cold start does not slow down as the table grows. Ended windows are
//! removed by the cleanup job ([`crate::IpLimiter::remove_ended`]).
//!
//! Failure mode: a storage error or a row that stays contended is returned
//! as an error; callers refuse the request (fail closed).

use crate::errors::Result;
use crate::ip_limits::IpWindow;
use crate::stored_counter::{update, Change};
use crate::types::RateLimit;
use zid_storage::{Storage, CF_IP_RATE_LIMITS};

/// Count one request against `key` unless `max_requests` were already made
/// in the current window of `window_secs`; `None` when limited.
pub(crate) async fn admit<S: Storage>(
    storage: &S,
    key: &str,
    window_secs: u64,
    max_requests: u32,
    now: u64,
) -> Result<Option<RateLimit>> {
    let mut outcome = None;
    update(
        storage,
        CF_IP_RATE_LIMITS,
        key,
        |current: Option<&IpWindow>| {
            let window = match current.filter(|w| now < w.ends_at()) {
                Some(window) => window.clone(),
                None => IpWindow {
                    window_start: now,
                    window_secs,
                    requests: 0,
                },
            };
            if window.requests >= max_requests {
                outcome = None;
                return Change::Keep;
            }
            let requests = window.requests + 1;
            outcome = Some(RateLimit {
                window_seconds: window.window_secs,
                max_attempts: max_requests,
                remaining: max_requests - requests,
                reset_at: window.ends_at(),
            });
            Change::Store(IpWindow { requests, ..window })
        },
    )
    .await?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use zid_storage::EncryptedStorage;

    #[tokio::test]
    async fn admits_up_to_the_limit_per_window() {
        let storage = EncryptedStorage::open_test().unwrap();
        for remaining in [1, 0] {
            let limit = admit(&storage, "identity:a", 60, 2, 1_000).await.unwrap();
            let limit = limit.expect("admitted");
            assert_eq!((limit.remaining, limit.reset_at), (remaining, 1_060));
        }
        assert_eq!(
            admit(&storage, "identity:a", 60, 2, 1_059).await.unwrap(),
            None
        );
        assert!(admit(&storage, "identity:b", 60, 2, 1_059)
            .await
            .unwrap()
            .is_some());
        let next = admit(&storage, "identity:a", 60, 2, 1_060).await.unwrap();
        assert_eq!(next.map(|l| l.remaining), Some(1));
    }

    /// Two instances over one database share one count.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_requests_never_exceed_the_limit() {
        let storage = Arc::new(EncryptedStorage::open_test().unwrap());
        let tasks: Vec<_> = (0..20)
            .map(|_| {
                let storage = Arc::clone(&storage);
                tokio::spawn(
                    async move { admit(storage.as_ref(), "request:ip", 60, 7, 1_000).await },
                )
            })
            .collect();
        let mut admitted = 0;
        for task in tasks {
            if let Ok(Some(_)) = task.await.unwrap() {
                admitted += 1;
            }
        }
        assert!(admitted <= 7, "{admitted} admitted");
        let row: Option<IpWindow> = storage
            .get(CF_IP_RATE_LIMITS, &"request:ip".to_string())
            .await
            .unwrap();
        assert_eq!(row.map(|w| w.requests), Some(admitted));
    }
}
