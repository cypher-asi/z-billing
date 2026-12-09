//! Login attempt limits per email address and per account, with backoff,
//! counted separately for each client IP bucket.
//!
//! # Invariants
//!
//! - Every OPAQUE login start counts as one attempt: the start response alone
//!   lets a client test one password guess offline, so counting only failed
//!   finishes would not limit guessing. A successful login clears the count.
//! - Attempts are keyed by subject *and* client bucket ([`LoginKey`], see
//!   [`crate::client_bucket`]). A stranger's attempts therefore lock only
//!   their own bucket and can never lock the owner out from another network.
//!   Guessing from many buckets is bounded by the per-IP endpoint limit and
//!   this backoff in each bucket.
//! - After `free_attempts` attempts without success the key is locked for
//!   `base_lock_secs`, doubling with each further attempt up to
//!   `max_lock_secs`. A locked key admits nothing until the lock ends.
//! - A key with no attempt for `idle_reset_secs` (and no running lock)
//!   starts over; cleanup deletes such rows.
//! - State is stored in [`CF_LOGIN_ATTEMPTS`] and updated with atomic
//!   compare-and-swap, so every server instance sees the same counts.
//!
//! # Failure modes
//!
//! Storage errors and a row that stays contended are returned as errors;
//! callers refuse the login (fail closed).

use crate::errors::Result;
use crate::stored_counter::{remove_where, update, Change};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zid_storage::{Storage, CF_LOGIN_ATTEMPTS};

/// How many attempts a key gets for free and how long it is locked after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    /// Attempts without success before the first lock.
    pub free_attempts: u32,
    /// Length of the first lock in seconds; each further attempt doubles it.
    pub base_lock_secs: u64,
    /// Longest lock in seconds.
    pub max_lock_secs: u64,
}

impl Backoff {
    /// Lock to apply after the `attempts`-th attempt without success.
    pub fn lock_secs(&self, attempts: u32) -> u64 {
        if attempts < self.free_attempts {
            return 0;
        }
        let doublings = (attempts - self.free_attempts).min(32);
        self.base_lock_secs
            .saturating_mul(1u64 << doublings)
            .min(self.max_lock_secs)
    }
}

/// Limits of [`LoginLimiter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginLimitConfig {
    /// Limit per email address, whether or not an account has it.
    pub per_email: Backoff,
    /// Limit per account, over all its addresses. Never shorter-locked than
    /// `per_email` for the same count, so a single-address account is never
    /// locked longer than an unknown address would be.
    pub per_account: Backoff,
    /// Seconds without attempts after which a key starts over.
    pub idle_reset_secs: u64,
}

impl Default for LoginLimitConfig {
    fn default() -> Self {
        Self {
            per_email: Backoff {
                free_attempts: 5,
                base_lock_secs: 30,
                max_lock_secs: 15 * 60,
            },
            per_account: Backoff {
                free_attempts: 10,
                base_lock_secs: 30,
                max_lock_secs: 15 * 60,
            },
            idle_reset_secs: 24 * 60 * 60,
        }
    }
}

/// Stored attempts of one key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginAttempts {
    /// Attempts since the last success or reset.
    pub attempts: u32,
    /// Unix seconds of the latest attempt.
    pub last_attempt_at: u64,
    /// Unix seconds until which the key admits nothing.
    pub locked_until: u64,
}

impl LoginAttempts {
    /// Whether the key has been quiet long enough to start over.
    pub fn is_idle(&self, now: u64, idle_reset_secs: u64) -> bool {
        now >= self.locked_until && now >= self.last_attempt_at.saturating_add(idle_reset_secs)
    }

    /// Seconds until the lock ends, if locked at `now`.
    pub fn retry_after(&self, now: u64) -> Option<u64> {
        (now < self.locked_until).then(|| self.locked_until - now)
    }

    /// State after one more attempt at `now`.
    fn after_attempt(
        previous: Option<&Self>,
        now: u64,
        config: &LoginLimitConfig,
        backoff: &Backoff,
    ) -> Self {
        let attempts = previous
            .filter(|p| !p.is_idle(now, config.idle_reset_secs))
            .map_or(0, |p| p.attempts)
            .saturating_add(1);
        let lock = backoff.lock_secs(attempts);
        Self {
            attempts,
            last_attempt_at: now,
            locked_until: if lock == 0 {
                0
            } else {
                now.saturating_add(lock)
            },
        }
    }
}

/// Answer of [`LoginLimiter::admit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// The attempt is counted and may go ahead.
    Allowed,
    /// The key is locked; nothing was counted.
    Locked {
        /// Seconds until the lock ends.
        retry_after_secs: u64,
    },
}

/// The thing a login attempt is counted against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginSubject<'a> {
    /// A normalized email address, whether or not an account has it.
    Email(&'a str),
    /// An account (identity).
    Account(Uuid),
    /// Stand-in for the account of an address that has none, so unknown and
    /// known addresses cost the same storage writes.
    NoAccount(&'a str),
}

impl<'a> LoginSubject<'a> {
    /// This subject as seen from the client IP bucket `client`.
    pub const fn from_client(self, client: &'a str) -> LoginKey<'a> {
        LoginKey {
            subject: self,
            client,
        }
    }

    fn key(&self) -> String {
        match self {
            LoginSubject::Email(email) => format!("email:{email}"),
            LoginSubject::Account(identity_id) => format!("identity:{identity_id}"),
            LoginSubject::NoAccount(email) => format!("unknown:{email}"),
        }
    }

    fn backoff<'c>(&self, config: &'c LoginLimitConfig) -> &'c Backoff {
        match self {
            LoginSubject::Email(_) => &config.per_email,
            LoginSubject::Account(_) | LoginSubject::NoAccount(_) => &config.per_account,
        }
    }
}

/// What attempts are counted against: a subject from one client IP bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginKey<'a> {
    /// The address or account.
    pub subject: LoginSubject<'a>,
    /// The client's IP bucket ([`crate::client_bucket`]).
    pub client: &'a str,
}

impl LoginKey<'_> {
    fn storage_key(&self) -> String {
        format!("{}@{}", self.subject.key(), self.client)
    }
}

/// Per-email and per-account login attempt limits in shared storage.
pub struct LoginLimiter<'a, S> {
    storage: &'a S,
    config: &'a LoginLimitConfig,
}

impl<'a, S: Storage> LoginLimiter<'a, S> {
    /// Limiter over `storage` with `config`.
    pub fn new(storage: &'a S, config: &'a LoginLimitConfig) -> Self {
        Self { storage, config }
    }

    /// Count one attempt against `key` unless it is locked.
    pub async fn admit(&self, key: LoginKey<'_>, now: u64) -> Result<Admission> {
        let config = self.config;
        let backoff = key.subject.backoff(config);
        let mut locked_for = None;
        update(
            self.storage,
            CF_LOGIN_ATTEMPTS,
            &key.storage_key(),
            |current: Option<&LoginAttempts>| {
                locked_for = None;
                if let Some(retry) = current.and_then(|c| c.retry_after(now)) {
                    locked_for = Some(retry);
                    return Change::Keep;
                }
                Change::Store(LoginAttempts::after_attempt(current, now, config, backoff))
            },
        )
        .await?;
        Ok(match locked_for {
            Some(retry_after_secs) => Admission::Locked { retry_after_secs },
            None => Admission::Allowed,
        })
    }

    /// Forget the attempts of `key` (after a successful login).
    pub async fn clear(&self, key: LoginKey<'_>) -> Result<()> {
        self.storage
            .delete(CF_LOGIN_ATTEMPTS, &key.storage_key())
            .await
            .map_err(crate::stored_counter::storage_error)
    }

    /// Attempts currently stored for `key` (for tests and diagnostics).
    pub async fn attempts(&self, key: LoginKey<'_>) -> Result<Option<LoginAttempts>> {
        self.storage
            .get(CF_LOGIN_ATTEMPTS, &key.storage_key())
            .await
            .map_err(crate::stored_counter::storage_error)
    }

    /// Delete rows that have been idle long enough to start over.
    pub async fn remove_idle(&self, now: u64) -> Result<usize> {
        let idle = self.config.idle_reset_secs;
        remove_where(self.storage, CF_LOGIN_ATTEMPTS, |state: &LoginAttempts| {
            state.is_idle(now, idle)
        })
        .await
    }
}

#[cfg(test)]
#[path = "login_limits_tests.rs"]
mod tests;
