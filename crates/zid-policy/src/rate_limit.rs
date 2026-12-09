//! In-memory rate limiter, for single-process callers and tests.
//!
//! The server's limits are stored and shared by every instance instead (see
//! `request_limits`, `ip_limits` and `login_limits`); this type keeps
//! nothing across restarts or instances.

use crate::{errors::PolicyError, types::RateLimit};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

/// Column family for rate limit persistence
pub const CF_RATE_LIMITS: &str = "rate_limits";

/// Rate limiter for tracking attempts per identity/IP
pub struct RateLimiter {
    limits: Arc<Mutex<HashMap<String, LimitState>>>,
}

/// Helper to handle mutex lock with poison recovery
fn lock_limits(
    mutex: &Mutex<HashMap<String, LimitState>>,
) -> Result<MutexGuard<'_, HashMap<String, LimitState>>, PolicyError> {
    mutex.lock().or_else(|poisoned| {
        // Recover the guard from the poisoned mutex - the data is still accessible
        // Log this in production but continue operating
        tracing::warn!("Rate limiter mutex was poisoned, recovering");
        Ok(poisoned.into_inner())
    })
}

const MAX_ENTRIES: usize = 10_000;

/// Rate limit state for a single key
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LimitState {
    /// Number of attempts in current window
    pub attempts: u32,
    /// Unix timestamp when window started
    pub window_start: u64,
    /// Window duration in seconds
    pub window_seconds: u64,
    /// Maximum allowed attempts
    pub max_attempts: u32,
    /// Last time this key was accessed
    pub last_seen: u64,
}

impl RateLimiter {
    /// Create a new rate limiter
    pub fn new() -> Self {
        Self {
            limits: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Check if a key is rate limited
    ///
    /// Returns `Some(RateLimit)` with remaining attempts, or `None` if rate limited
    pub fn check(
        &self,
        key: &str,
        window_seconds: u64,
        max_attempts: u32,
        current_time: u64,
    ) -> Option<RateLimit> {
        let mut limits = match lock_limits(&self.limits) {
            Ok(guard) => guard,
            Err(_) => return None, // If lock is poisoned, deny requests as a safety measure
        };

        let rate_limit = {
            let state = limits.entry(key.to_string()).or_insert(LimitState {
                attempts: 0,
                window_start: current_time,
                window_seconds,
                max_attempts,
                last_seen: current_time,
            });

            // Check if window has expired
            if current_time >= state.window_start + state.window_seconds {
                // Reset window
                state.window_start = current_time;
                state.attempts = 0;
            }

            // Check if rate limited
            if state.attempts >= state.max_attempts {
                None
            } else {
                // Increment attempts
                state.attempts += 1;
                state.last_seen = current_time;

                Some(RateLimit {
                    window_seconds: state.window_seconds,
                    max_attempts: state.max_attempts,
                    remaining: state.max_attempts - state.attempts,
                    reset_at: state.window_start + state.window_seconds,
                })
            }
        };

        cleanup_limits(&mut limits, current_time);

        rate_limit
    }

    /// Record a failed attempt
    pub fn record_failure(
        &self,
        key: &str,
        window_seconds: u64,
        max_attempts: u32,
        current_time: u64,
    ) {
        let mut limits = match lock_limits(&self.limits) {
            Ok(guard) => guard,
            Err(_) => return, // If lock is poisoned, skip recording but don't panic
        };

        {
            let state = limits.entry(key.to_string()).or_insert(LimitState {
                attempts: 0,
                window_start: current_time,
                window_seconds,
                max_attempts,
                last_seen: current_time,
            });

            // Check if window has expired
            if current_time >= state.window_start + state.window_seconds {
                // Reset window
                state.window_start = current_time;
                state.attempts = 0;
            }

            state.attempts += 1;
            state.last_seen = current_time;
        }

        cleanup_limits(&mut limits, current_time);
    }

    /// Reset rate limit for a key
    pub fn reset(&self, key: &str) {
        if let Ok(mut limits) = lock_limits(&self.limits) {
            limits.remove(key);
        }
    }

    /// Clear all rate limits (for testing)
    #[cfg(test)]
    pub fn clear(&self) {
        if let Ok(mut limits) = lock_limits(&self.limits) {
            limits.clear();
        }
    }
}

fn cleanup_limits(limits: &mut HashMap<String, LimitState>, current_time: u64) {
    if limits.len() <= MAX_ENTRIES {
        return;
    }

    remove_expired(limits, current_time);

    if limits.len() > MAX_ENTRIES {
        evict_oldest(limits);
    }
}

fn remove_expired(limits: &mut HashMap<String, LimitState>, current_time: u64) {
    limits.retain(|_, state| current_time < state.window_start + state.window_seconds);
}

fn evict_oldest(limits: &mut HashMap<String, LimitState>) {
    let mut entries: Vec<_> = limits
        .iter()
        .map(|(key, state)| (key.clone(), state.last_seen))
        .collect();

    entries.sort_by_key(|(_, last_seen)| *last_seen);
    let remove_count = limits.len().saturating_sub(MAX_ENTRIES);

    for (key, _) in entries.into_iter().take(remove_count) {
        limits.remove(&key);
    }
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rate_limit_allow() {
        let limiter = RateLimiter::new();
        let key = "test-key";

        let result = limiter.check(key, 60, 5, 1000);
        assert!(result.is_some());

        let limit = result.unwrap();
        assert_eq!(limit.remaining, 4);
    }

    #[test]
    fn test_rate_limit_exceed() {
        let limiter = RateLimiter::new();
        let key = "test-key";

        // Use up all attempts
        for _ in 0..5 {
            let _ = limiter.check(key, 60, 5, 1000);
        }

        // Should be rate limited
        let result = limiter.check(key, 60, 5, 1000);
        assert!(result.is_none());
    }

    #[test]
    fn test_rate_limit_window_reset() {
        let limiter = RateLimiter::new();
        let key = "test-key";

        // Use up all attempts
        for _ in 0..5 {
            let _ = limiter.check(key, 60, 5, 1000);
        }

        // Should be rate limited
        assert!(limiter.check(key, 60, 5, 1000).is_none());

        // Move past window
        let result = limiter.check(key, 60, 5, 1061);
        assert!(result.is_some());

        let limit = result.unwrap();
        assert_eq!(limit.remaining, 4);
    }

    #[test]
    fn test_rate_limit_reset() {
        let limiter = RateLimiter::new();
        let key = "test-key";

        // Use up all attempts
        for _ in 0..5 {
            let _ = limiter.check(key, 60, 5, 1000);
        }

        // Reset
        limiter.reset(key);

        // Should be allowed
        let result = limiter.check(key, 60, 5, 1000);
        assert!(result.is_some());
    }

    #[test]
    fn test_record_failure() {
        let limiter = RateLimiter::new();
        let key = "test-key";

        limiter.record_failure(key, 60, 5, 1000);
        limiter.record_failure(key, 60, 5, 1000);

        let result = limiter.check(key, 60, 5, 1000);
        assert!(result.is_some());

        let limit = result.unwrap();
        assert_eq!(limit.remaining, 2); // 2 failures + 1 check = 3 attempts used
    }
}
