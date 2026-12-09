//! JWT signing key management for the session service.
//!
//! Keys live in storage and every instance keeps a [`KeyRing`] snapshot of
//! them; see `keyring.rs` for the reload and validity rules.

use crate::{errors::*, types::*};
use ed25519_dalek::SigningKey;
use std::time::Instant;
use zid_crypto::derive_jwt_signing_seed;
use zid_identity_core::IdentityCore;
use zid_storage::{column_families::*, Storage};

use super::keyring::{
    epoch_from_kid, epoch_storage_key, kid_for_epoch, KeyRing, KEY_RELOAD_INTERVAL_SECS,
};
use super::{generate_random_bytes, EventPublisher, SessionService};

impl<S: Storage, I: IdentityCore, E: EventPublisher> SessionService<S, I, E> {
    /// Generate a new JWT signing key from service master key
    pub(super) async fn generate_signing_key(&self, epoch: u64) -> Result<JwtSigningKey> {
        let seed = derive_jwt_signing_seed(&self.token_signing_key, epoch)?;

        let signing_key = SigningKey::from_bytes(&seed);
        let verifying_key = signing_key.verifying_key();

        let key_id = generate_random_bytes::<16>();

        // Encrypt the private key before storing
        let nonce = zid_crypto::generate_nonce()?;
        let private_key_encrypted = zid_crypto::encrypt_jwt_signing_key(
            &self.token_signing_key,
            &seed,
            &nonce,
            &key_id,
            epoch,
        )?;

        Ok(JwtSigningKey {
            key_id,
            epoch,
            private_key_encrypted,
            private_key_nonce: nonce,
            public_key: verifying_key.to_bytes(),
            created_at: current_timestamp(),
            expires_at: None,
            status: KeyStatus::Active,
        })
    }

    /// How long a replaced key keeps verifying: its last tokens live for
    /// `access_token_ttl`, and instances that have not reloaded yet may sign
    /// with it for up to two reload intervals.
    pub(super) fn key_grace_secs(&self) -> u64 {
        self.access_token_ttl
            .saturating_add(2 * KEY_RELOAD_INTERVAL_SECS)
    }

    /// Store a new key for `epoch` unless one exists; `true` if this call
    /// stored it. The epoch-derived storage key makes concurrent creators
    /// of the same epoch collide, so only one key per epoch is stored.
    pub(super) async fn claim_signing_key_epoch(&self, epoch: u64) -> Result<bool> {
        let key = self.generate_signing_key(epoch).await?;
        Ok(self
            .storage
            .put_if_absent(CF_SIGNING_KEYS, &epoch_storage_key(epoch), &key)
            .await?)
    }

    /// Replace the ring with the keys in storage. The scan runs without the
    /// lock so signing and verifying continue meanwhile.
    pub(super) async fn reload_key_ring(&self) -> Result<()> {
        let started = Instant::now();
        let rows = self
            .storage
            .scan_all::<JwtSigningKey>(CF_SIGNING_KEYS)
            .await?;
        let mut fresh = KeyRing::from_rows(rows, started);
        fresh.set_signers(|key| self.can_unseal(key));
        self.key_ring.write().await.replace_with(fresh);
        Ok(())
    }

    /// Reload the ring if it is older than the reload interval.
    pub(super) async fn reload_key_ring_if_stale(&self) -> Result<()> {
        let stale = self.key_ring.read().await.needs_reload(Instant::now());
        if stale {
            self.reload_key_ring().await?;
        }
        Ok(())
    }

    /// Kid and key to sign new tokens with.
    pub(super) async fn current_signing_key(&self) -> Result<(String, JwtSigningKey)> {
        self.reload_key_ring_if_stale().await?;
        let ring = self.key_ring.read().await;
        let entry = ring
            .current()
            .ok_or_else(|| SessionError::Other("No active signing key".to_string()))?;
        Ok((kid_for_epoch(entry.key.epoch), entry.key.clone()))
    }

    /// Public key to verify a token signed under `kid`, if that key is
    /// still valid. A kid newer than the current key means another instance
    /// rotated, so the ring is reloaded once (rate limited) before looking.
    pub(super) async fn verification_key(&self, kid: &str) -> Result<[u8; 32]> {
        let unknown = || SessionError::UnknownKeyId(kid.to_string());
        let epoch = epoch_from_kid(kid).ok_or_else(unknown)?;
        self.reload_key_ring_if_stale().await?;

        let newer = self.key_ring.read().await.is_newer_than_current(epoch);
        if newer
            && self
                .key_ring
                .write()
                .await
                .try_claim_forced_reload(epoch, Instant::now())
        {
            tracing::debug!(kid, "Unknown signing key id, reloading signing keys");
            self.reload_key_ring().await?;
        }

        let ring = self.key_ring.read().await;
        let entry = ring.get(epoch).ok_or_else(unknown)?;
        if !ring.is_valid(epoch, current_timestamp(), self.key_grace_secs()) {
            return Err(SessionError::KeyRetired {
                kid: kid.to_string(),
                retired_at: ring.successor(epoch).map(|next| next.key.created_at),
            });
        }
        Ok(entry.key.public_key)
    }

    /// Make sure a usable signing key exists: claim the next epoch when
    /// storage holds none this instance can sign with (first start, or keys
    /// sealed under another key). Active keys it cannot use are demoted to
    /// `Rotating`; they keep verifying through the grace period.
    pub(super) async fn ensure_signing_key(&self) -> Result<()> {
        self.reload_key_ring().await?;
        let missing_epoch = {
            let ring = self.key_ring.read().await;
            ring.current().is_none().then(|| ring.next_epoch())
        };
        let Some(epoch) = missing_epoch else {
            return Ok(());
        };
        if self.claim_signing_key_epoch(epoch).await? {
            tracing::info!(kid = %kid_for_epoch(epoch), epoch, "Created a signing key");
        }
        self.demote_unusable_keys().await?;
        self.reload_key_ring().await
    }

    /// Store `Rotating` for every active key this instance cannot sign with.
    async fn demote_unusable_keys(&self) -> Result<()> {
        let demoted: Vec<(Vec<u8>, JwtSigningKey)> = {
            let ring = self.key_ring.read().await;
            ring.unusable_active()
                .into_iter()
                .map(|entry| (entry.storage_key.clone(), entry.key.clone()))
                .collect()
        };
        if demoted.is_empty() {
            return Ok(());
        }
        let mut batch = self.storage.batch();
        for (storage_key, mut key) in demoted {
            tracing::info!(kid = %kid_for_epoch(key.epoch), "Retiring a JWT key sealed under another key");
            key.status = KeyStatus::Rotating;
            let value = bincode::serialize(&key)
                .map_err(|e| SessionError::Other(format!("encoding signing key: {e}")))?;
            batch.put_raw(CF_SIGNING_KEYS, storage_key, value)?;
        }
        batch.commit().await?;
        Ok(())
    }

    /// Whether the token-signing key opens `key`'s private key.
    fn can_unseal(&self, key: &JwtSigningKey) -> bool {
        zid_crypto::decrypt_jwt_signing_key(
            &self.token_signing_key,
            &key.private_key_encrypted,
            &key.private_key_nonce,
            &key.key_id,
            key.epoch,
        )
        .is_ok()
    }

    /// Rotate the signing key when the current one is at least
    /// `max_age_secs` old (or there is none).
    ///
    /// Returns the new kid if this call stored the new key, `None` if no
    /// rotation was due or another instance stored that epoch first. Safe to
    /// call from every instance: the new epoch is claimed with
    /// `put_if_absent`, so concurrent calls store one key.
    pub async fn rotate_signing_key_if_due(&self, max_age_secs: u64) -> Result<Option<String>> {
        self.reload_key_ring().await?;
        let next_epoch = {
            let ring = self.key_ring.read().await;
            let due = ring.current().is_none_or(|current| {
                current.key.created_at.saturating_add(max_age_secs) <= current_timestamp()
            });
            if !due {
                return Ok(None);
            }
            ring.next_epoch()
        };

        let stored = self.claim_signing_key_epoch(next_epoch).await?;
        self.reload_key_ring().await?;
        let kid = kid_for_epoch(next_epoch);
        if !stored {
            tracing::info!(kid = %kid, epoch = next_epoch, "Signing key rotated by another instance");
            return Ok(None);
        }
        tracing::info!(kid = %kid, epoch = next_epoch, "Rotated the signing key");
        Ok(Some(kid))
    }

    /// Forced rotation: the kid of the current key afterwards, whichever
    /// instance stored it.
    pub(super) async fn rotate_signing_key_internal(&self) -> Result<String> {
        if let Some(kid) = self.rotate_signing_key_if_due(0).await? {
            return Ok(kid);
        }
        let ring = self.key_ring.read().await;
        ring.current()
            .map(|entry| kid_for_epoch(entry.key.epoch))
            .ok_or_else(|| SessionError::Other("No active signing key".to_string()))
    }
}
