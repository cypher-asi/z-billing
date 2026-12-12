//! A short-lived memory of zauth's positive introspection answers.
//!
//! zauth rate-limits each client IP on every route, introspection included,
//! so asking it on every service call would turn busy billing traffic into
//! 429s (and zpay's 503s). [`IntrospectionCache`] remembers that a token was
//! active for at most [`INTROSPECTION_TTL_SECS`] and never past the token's
//! own `exp`. Only positive answers are stored; the caller decides which
//! tokens are worth storing (service callers only, see
//! [`crate::zero_sign_in::ZeroSignIn::verify_service`]).
//!
//! The cache lives in one process's memory. On Vercel each instance has its
//! own and starts empty, which only costs an extra introspection.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Longest time a positive introspection answer is trusted, in seconds. A
/// token revoked in zauth may keep working at zpay for up to this long.
pub const INTROSPECTION_TTL_SECS: u64 = 60;

/// Most tokens remembered at once. One service holds one or two tokens at a
/// time, so this is far above normal use and keeps memory bounded.
const MAX_ENTRIES: usize = 1024;

/// The SHA-256 of a token, so the raw token is not kept in memory.
type TokenDigest = [u8; 32];

#[derive(Debug, Clone, Copy)]
struct Entry {
    identity_id: Uuid,
    /// Unix second from which the answer is no longer trusted.
    valid_until: u64,
}

/// Positive introspection answers, keyed by token digest.
#[derive(Debug, Default)]
pub struct IntrospectionCache {
    entries: Mutex<HashMap<TokenDigest, Entry>>,
}

impl IntrospectionCache {
    /// Whether zauth said `token` was active for `identity_id` recently
    /// enough to trust at unix time `now`.
    pub fn is_active(&self, token: &str, identity_id: Uuid, now: u64) -> bool {
        let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries
            .get(&digest(token))
            .is_some_and(|entry| entry.identity_id == identity_id && now < entry.valid_until)
    }

    /// Remember that zauth said, at unix time `now`, that `token` (which
    /// expires at `expires_at`) is active for `identity_id`.
    pub fn remember_active(&self, token: &str, identity_id: Uuid, now: u64, expires_at: u64) {
        let valid_until = now.saturating_add(INTROSPECTION_TTL_SECS).min(expires_at);
        if valid_until <= now {
            return;
        }
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let key = digest(token);
        if !entries.contains_key(&key) && entries.len() >= MAX_ENTRIES {
            make_room(&mut entries, now);
        }
        entries.insert(
            key,
            Entry {
                identity_id,
                valid_until,
            },
        );
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

/// Drop expired entries; if that frees nothing, drop the one expiring first.
fn make_room(entries: &mut HashMap<TokenDigest, Entry>, now: u64) {
    entries.retain(|_, entry| now < entry.valid_until);
    if entries.len() < MAX_ENTRIES {
        return;
    }
    let soonest = entries
        .iter()
        .min_by_key(|(_, entry)| entry.valid_until)
        .map(|(key, _)| *key);
    if let Some(key) = soonest {
        entries.remove(&key);
    }
}

fn digest(token: &str) -> TokenDigest {
    Sha256::digest(token.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000;
    const TTL: u64 = INTROSPECTION_TTL_SECS;

    fn identity() -> Uuid {
        "66666666-6666-4666-8666-666666666666".parse().unwrap()
    }

    #[test]
    fn answer_is_trusted_for_the_ttl_only() {
        let cache = IntrospectionCache::default();
        assert!(!cache.is_active("t", identity(), NOW));
        cache.remember_active("t", identity(), NOW, NOW + 900);
        for (at, trusted) in [
            (NOW, true),
            (NOW + TTL - 1, true),
            (NOW + TTL, false),
            (NOW + 900, false),
        ] {
            assert_eq!(cache.is_active("t", identity(), at), trusted, "{at}");
        }
    }

    #[test]
    fn answer_never_outlives_the_token() {
        let cache = IntrospectionCache::default();
        cache.remember_active("t", identity(), NOW, NOW + 10);
        assert!(cache.is_active("t", identity(), NOW + 9));
        assert!(!cache.is_active("t", identity(), NOW + 10));

        cache.remember_active("expired", identity(), NOW, NOW);
        assert!(!cache.is_active("expired", identity(), NOW));
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn answer_is_for_that_token_and_identity_only() {
        let cache = IntrospectionCache::default();
        cache.remember_active("t", identity(), NOW, NOW + 900);
        assert!(!cache.is_active("other", identity(), NOW));
        assert!(!cache.is_active("t", Uuid::nil(), NOW));
    }

    #[test]
    fn size_stays_bounded() {
        let cache = IntrospectionCache::default();
        cache.remember_active("t0", identity(), NOW, NOW + 10);
        for n in 1..MAX_ENTRIES {
            cache.remember_active(&format!("t{n}"), identity(), NOW, NOW + 30);
        }
        assert_eq!(cache.len(), MAX_ENTRIES);

        // Full and nothing expired: the entry expiring first goes.
        cache.remember_active("new", identity(), NOW, NOW + 900);
        assert_eq!(cache.len(), MAX_ENTRIES);
        assert!(cache.is_active("new", identity(), NOW));
        assert!(!cache.is_active("t0", identity(), NOW));
        assert!(cache.is_active("t1", identity(), NOW));

        // Full with expired entries: they all go.
        let later = NOW + 30;
        cache.remember_active("later", identity(), later, later + 900);
        assert_eq!(cache.len(), 2);
        assert!(cache.is_active("new", identity(), later));
        assert!(cache.is_active("later", identity(), later));
    }
}
