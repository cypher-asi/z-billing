//! The signing keys one instance knows: a snapshot of `CF_SIGNING_KEYS`.
//!
//! Several server instances share storage, so a rotation made by one must
//! reach the others through storage rather than memory. Each instance
//! reloads its ring every [`KEY_RELOAD_INTERVAL_SECS`] and when it sees a
//! token signed by an epoch newer than its current one.
//!
//! Validity is derived from epochs and creation times only: a key stays
//! valid for verification until its successor has existed for the grace
//! period, which covers the last tokens it signed plus the time every
//! instance needs to notice the successor. The legacy `Rotating` status and
//! `expires_at` bookkeeping are ignored; only `Retired` disables a key.

use crate::types::{JwtSigningKey, KeyStatus};
use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::ops::Bound;
use std::time::{Duration, Instant};

/// How often an instance reloads the signing keys from storage; other
/// instances learn about a rotation within this interval.
pub(super) const KEY_RELOAD_INTERVAL_SECS: u64 = 60;

/// Minimum spacing of reloads triggered by unknown kids, so tokens carrying
/// made-up kids cannot turn every verification into a storage scan.
const FORCED_RELOAD_MIN_INTERVAL: Duration = Duration::from_secs(1);

const KID_PREFIX: &str = "key_epoch_";

/// The `kid` header value of the key of `epoch`.
pub(super) fn kid_for_epoch(epoch: u64) -> String {
    format!("{KID_PREFIX}{epoch}")
}

/// The epoch named by a `kid`, if it has the `key_epoch_{n}` form.
pub(super) fn epoch_from_kid(kid: &str) -> Option<u64> {
    kid.strip_prefix(KID_PREFIX)?.parse().ok()
}

/// Storage key of the key of `epoch`. Keyed by epoch (not by the random
/// `key_id`) so that two instances creating the same epoch collide and
/// `put_if_absent` keeps exactly one of them.
pub(super) fn epoch_storage_key(epoch: u64) -> String {
    format!("epoch:{epoch:020}")
}

/// One epoch's key and the storage rows holding it.
#[derive(Debug, Clone)]
pub(super) struct KeyEntry {
    pub(super) key: JwtSigningKey,
    /// Serialized storage key of the row `key` was read from.
    pub(super) storage_key: Vec<u8>,
    /// Other rows of the same epoch (legacy rows keyed by `key_id`), removed
    /// together with the kept one.
    pub(super) duplicate_storage_keys: Vec<Vec<u8>>,
    /// Whether this instance can unseal the private key, i.e. sign with it.
    /// Keys sealed under another key (the service master key, before the
    /// token-signing purpose key) only verify.
    pub(super) can_sign: bool,
}

impl KeyEntry {
    /// Fold another row of the same epoch into this entry. The earliest
    /// created row (then the smallest storage key) is kept so every instance
    /// picks the same one from the same rows.
    fn absorb(&mut self, key: JwtSigningKey, storage_key: Vec<u8>) {
        let incoming_first =
            (key.created_at, &storage_key) < (self.key.created_at, &self.storage_key);
        if incoming_first {
            let old = std::mem::replace(&mut self.storage_key, storage_key);
            self.duplicate_storage_keys.push(old);
            self.key = key;
        } else {
            self.duplicate_storage_keys.push(storage_key);
        }
    }

    /// Every storage row of this epoch.
    fn all_storage_keys(&self) -> impl Iterator<Item = &Vec<u8>> {
        std::iter::once(&self.storage_key).chain(&self.duplicate_storage_keys)
    }
}

/// Signing keys by epoch, as loaded from storage at `loaded_at`.
#[derive(Debug)]
pub(super) struct KeyRing {
    entries: BTreeMap<u64, KeyEntry>,
    /// When the scan this ring was built from started.
    loaded_at: Instant,
    /// Last reload triggered by an unknown kid.
    forced_reload_at: Option<Instant>,
}

impl KeyRing {
    /// Build a ring from `scan_all` rows `(storage key, key)`, read from a
    /// scan started at `loaded_at`.
    pub(super) fn from_rows(rows: Vec<(Vec<u8>, JwtSigningKey)>, loaded_at: Instant) -> Self {
        let mut entries: BTreeMap<u64, KeyEntry> = BTreeMap::new();
        for (storage_key, key) in rows {
            match entries.entry(key.epoch) {
                Entry::Vacant(slot) => {
                    slot.insert(KeyEntry {
                        key,
                        storage_key,
                        duplicate_storage_keys: Vec::new(),
                        can_sign: true,
                    });
                }
                Entry::Occupied(mut slot) => slot.get_mut().absorb(key, storage_key),
            }
        }
        Self {
            entries,
            loaded_at,
            forced_reload_at: None,
        }
    }

    /// Mark the keys for which `can_sign` is false as verify-only.
    pub(super) fn set_signers(&mut self, can_sign: impl Fn(&JwtSigningKey) -> bool) {
        for entry in self.entries.values_mut() {
            entry.can_sign = can_sign(&entry.key);
        }
    }

    /// Active keys this instance cannot sign with; they are demoted to
    /// `Rotating` in storage when a usable key replaces them.
    pub(super) fn unusable_active(&self) -> Vec<&KeyEntry> {
        self.entries
            .values()
            .filter(|entry| !entry.can_sign && entry.key.status == KeyStatus::Active)
            .collect()
    }

    /// Whether the ring should be reloaded at `at`: it is older than the
    /// reload interval, or empty (nothing to sign or verify with).
    pub(super) fn needs_reload(&self, at: Instant) -> bool {
        self.entries.is_empty()
            || at.saturating_duration_since(self.loaded_at)
                >= Duration::from_secs(KEY_RELOAD_INTERVAL_SECS)
    }

    /// Take the keys of `fresh` unless this ring came from a later scan;
    /// concurrent reloads may finish out of order and the older one must
    /// not undo the newer.
    pub(super) fn replace_with(&mut self, fresh: KeyRing) {
        if fresh.loaded_at < self.loaded_at {
            return;
        }
        self.entries = fresh.entries;
        self.loaded_at = fresh.loaded_at;
    }

    /// Claim the right to reload for a kid naming `epoch`: `true` when the
    /// epoch is newer than the current key and no such reload ran within
    /// the last second.
    pub(super) fn try_claim_forced_reload(&mut self, epoch: u64, at: Instant) -> bool {
        if !self.is_newer_than_current(epoch) {
            return false;
        }
        let recent = self
            .forced_reload_at
            .is_some_and(|last| at.saturating_duration_since(last) < FORCED_RELOAD_MIN_INTERVAL);
        if recent {
            return false;
        }
        self.forced_reload_at = Some(at);
        true
    }

    /// Whether `epoch` is above the current key's epoch (or there is none).
    pub(super) fn is_newer_than_current(&self, epoch: u64) -> bool {
        self.current_epoch().is_none_or(|current| epoch > current)
    }

    /// Epoch of the signing key: the highest one not retired that this
    /// instance can sign with.
    pub(super) fn current_epoch(&self) -> Option<u64> {
        self.entries
            .iter()
            .rev()
            .find(|(_, entry)| entry.can_sign && entry.key.status != KeyStatus::Retired)
            .map(|(epoch, _)| *epoch)
    }

    /// The signing key, if any.
    pub(super) fn current(&self) -> Option<&KeyEntry> {
        self.entries.get(&self.current_epoch()?)
    }

    /// The key of `epoch`, valid or not.
    pub(super) fn get(&self, epoch: u64) -> Option<&KeyEntry> {
        self.entries.get(&epoch)
    }

    /// The epoch a new key should take: above every stored one, retired
    /// keys included, so it cannot collide with an existing row.
    pub(super) fn next_epoch(&self) -> u64 {
        self.entries
            .last_key_value()
            .map_or(0, |(epoch, _)| epoch.saturating_add(1))
    }

    /// The key of the next higher epoch present after `epoch`.
    pub(super) fn successor(&self, epoch: u64) -> Option<&KeyEntry> {
        self.entries
            .range((Bound::Excluded(epoch), Bound::Unbounded))
            .next()
            .map(|(_, entry)| entry)
    }

    /// Whether tokens signed by the key of `epoch` verify at `now`: the
    /// current key always does, another non-retired key until its successor
    /// is `grace` seconds old.
    pub(super) fn is_valid(&self, epoch: u64, now: u64, grace: u64) -> bool {
        let Some(entry) = self.entries.get(&epoch) else {
            return false;
        };
        if self.current_epoch() == Some(epoch) {
            return true;
        }
        if entry.key.status == KeyStatus::Retired {
            return false;
        }
        self.successor(epoch)
            .is_some_and(|next| now < next.key.created_at.saturating_add(grace))
    }

    /// Every key valid at `now`, oldest first.
    pub(super) fn valid_keys(&self, now: u64, grace: u64) -> impl Iterator<Item = &KeyEntry> {
        self.entries
            .iter()
            .filter(move |(epoch, _)| self.is_valid(**epoch, now, grace))
            .map(|(_, entry)| entry)
    }

    /// Storage rows of every key that is neither current nor valid at `now`.
    pub(super) fn removable_storage_keys(&self, now: u64, grace: u64) -> Vec<Vec<u8>> {
        self.entries
            .iter()
            .filter(|(epoch, _)| !self.is_valid(**epoch, now, grace))
            .flat_map(|(_, entry)| entry.all_storage_keys().cloned())
            .collect()
    }
}

#[cfg(test)]
#[path = "keyring_tests.rs"]
mod tests;
