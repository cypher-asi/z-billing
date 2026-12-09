//! Per-client-IP request windows for anonymous endpoints that write rows.
//!
//! # Invariants
//!
//! - Each (endpoint class, client IP) pair has a fixed window of
//!   `window_secs` admitting at most `max_requests` requests; a refused
//!   request is not counted.
//! - State is stored in [`CF_IP_RATE_LIMITS`] and updated with atomic
//!   compare-and-swap, so serverless instances share one count.
//! - Rows whose window has ended are deleted by cleanup.
//!
//! # Failure modes
//!
//! Storage errors and a row that stays contended are returned as errors;
//! callers refuse the request (fail closed).

use crate::errors::Result;
use crate::stored_counter::{remove_where, update, Change};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv6Addr};
use zid_storage::{Storage, CF_IP_RATE_LIMITS};

/// The key a client IP is counted under: the address, or its /64 for IPv6
/// (the block one client usually controls). IPv4-mapped IPv6 addresses
/// count as their IPv4 address; anything unparsable is kept as given.
pub fn client_bucket(ip: &str) -> String {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) if v6.to_ipv4_mapped().is_none() => {
            let prefix = u128::from(v6) & !((1u128 << 64) - 1);
            format!("{}/64", Ipv6Addr::from(prefix))
        }
        Ok(IpAddr::V6(v6)) => v6.to_canonical().to_string(),
        Ok(ip) => ip.to_string(),
        Err(_) => ip.to_string(),
    }
}

/// Requests allowed per window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpLimit {
    /// Requests admitted per window.
    pub max_requests: u32,
    /// Window length in seconds.
    pub window_secs: u64,
}

/// Stored window of one (endpoint class, IP) pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpWindow {
    /// Unix seconds the window started.
    pub window_start: u64,
    /// Window length in seconds (kept so cleanup needs no configuration).
    pub window_secs: u64,
    /// Requests admitted in this window.
    pub requests: u32,
}

impl IpWindow {
    /// Unix seconds the window ends.
    pub fn ends_at(&self) -> u64 {
        self.window_start.saturating_add(self.window_secs)
    }

    fn has_ended(&self, now: u64) -> bool {
        now >= self.ends_at()
    }
}

/// Answer of [`IpLimiter::admit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpAdmission {
    /// Counted; `remaining` more requests fit in this window.
    Allowed {
        /// Requests left in the window.
        remaining: u32,
    },
    /// Over the limit until the window ends.
    Limited {
        /// Seconds until the window ends.
        retry_after_secs: u64,
    },
}

/// Fixed-window request limits per endpoint class and client IP.
pub struct IpLimiter<'a, S> {
    storage: &'a S,
}

impl<'a, S: Storage> IpLimiter<'a, S> {
    /// Limiter over `storage`.
    pub fn new(storage: &'a S) -> Self {
        Self { storage }
    }

    /// Count one request of `class` from `ip` unless over `limit`.
    pub async fn admit(
        &self,
        class: &str,
        ip: &str,
        limit: IpLimit,
        now: u64,
    ) -> Result<IpAdmission> {
        let mut admission = IpAdmission::Allowed { remaining: 0 };
        update(
            self.storage,
            CF_IP_RATE_LIMITS,
            &format!("{class}:{ip}"),
            |current: Option<&IpWindow>| {
                let window = match current.filter(|w| !w.has_ended(now)) {
                    Some(window) => window.clone(),
                    None => IpWindow {
                        window_start: now,
                        window_secs: limit.window_secs,
                        requests: 0,
                    },
                };
                if window.requests >= limit.max_requests {
                    admission = IpAdmission::Limited {
                        retry_after_secs: window.ends_at().saturating_sub(now).max(1),
                    };
                    return Change::Keep;
                }
                let requests = window.requests + 1;
                admission = IpAdmission::Allowed {
                    remaining: limit.max_requests - requests,
                };
                Change::Store(IpWindow { requests, ..window })
            },
        )
        .await?;
        Ok(admission)
    }

    /// Delete windows that have ended.
    pub async fn remove_ended(&self, now: u64) -> Result<usize> {
        remove_where(self.storage, CF_IP_RATE_LIMITS, |window: &IpWindow| {
            window.has_ended(now)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zid_storage::EncryptedStorage;

    const LIMIT: IpLimit = IpLimit {
        max_requests: 3,
        window_secs: 60,
    };

    #[test]
    fn ipv6_clients_share_their_64_and_ipv4_is_kept() {
        assert_eq!(client_bucket("203.0.113.7"), "203.0.113.7");
        assert_eq!(client_bucket("2001:db8:1:2:aaaa::1"), "2001:db8:1:2::/64");
        assert_eq!(
            client_bucket("2001:db8:1:2:bbbb::9"),
            client_bucket("2001:db8:1:2:aaaa::1")
        );
        assert_eq!(client_bucket("::ffff:203.0.113.7"), "203.0.113.7");
        assert_eq!(client_bucket("unknown"), "unknown");
    }

    #[tokio::test]
    async fn admits_up_to_the_limit_then_refuses_until_the_window_ends() {
        let storage = EncryptedStorage::open_test().unwrap();
        let limiter = IpLimiter::new(&storage);
        for remaining in [2, 1, 0] {
            let admission = limiter
                .admit("login", "1.2.3.4", LIMIT, 1_000)
                .await
                .unwrap();
            assert_eq!(admission, IpAdmission::Allowed { remaining });
        }
        let refused = limiter
            .admit("login", "1.2.3.4", LIMIT, 1_010)
            .await
            .unwrap();
        assert_eq!(
            refused,
            IpAdmission::Limited {
                retry_after_secs: 50
            }
        );
        let next_window = limiter
            .admit("login", "1.2.3.4", LIMIT, 1_060)
            .await
            .unwrap();
        assert_eq!(next_window, IpAdmission::Allowed { remaining: 2 });
    }

    #[tokio::test]
    async fn classes_and_ips_are_counted_apart() {
        let storage = EncryptedStorage::open_test().unwrap();
        let limiter = IpLimiter::new(&storage);
        for _ in 0..3 {
            limiter
                .admit("login", "1.2.3.4", LIMIT, 1_000)
                .await
                .unwrap();
        }
        for (class, ip) in [("oauth", "1.2.3.4"), ("login", "5.6.7.8")] {
            let admission = limiter.admit(class, ip, LIMIT, 1_000).await.unwrap();
            assert_eq!(admission, IpAdmission::Allowed { remaining: 2 });
        }
    }

    #[tokio::test]
    async fn cleanup_removes_only_ended_windows() {
        let storage = EncryptedStorage::open_test().unwrap();
        let limiter = IpLimiter::new(&storage);
        limiter
            .admit("login", "1.2.3.4", LIMIT, 1_000)
            .await
            .unwrap();
        limiter
            .admit("login", "5.6.7.8", LIMIT, 1_050)
            .await
            .unwrap();
        assert_eq!(limiter.remove_ended(1_070).await.unwrap(), 1);
        let still_counted = limiter
            .admit("login", "5.6.7.8", LIMIT, 1_070)
            .await
            .unwrap();
        assert_eq!(still_counted, IpAdmission::Allowed { remaining: 1 });
    }
}
