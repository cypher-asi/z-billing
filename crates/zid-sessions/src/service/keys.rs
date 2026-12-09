//! JWT signing key management for the session service.

use crate::{errors::*, types::*};
use ed25519_dalek::SigningKey;
use zid_crypto::derive_jwt_signing_seed;
use zid_identity_core::IdentityCore;
use zid_storage::{column_families::*, Storage};

use super::{generate_random_bytes, EventPublisher, SessionService};

impl<S: Storage, I: IdentityCore, E: EventPublisher> SessionService<S, I, E> {
    /// Generate the JWT signing key of `epoch` from the token-signing key.
    ///
    /// The seed is deterministic per epoch, so instances that create the
    /// same epoch together end up with the same key pair.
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

    /// Load stored keys and pick the newest active key this service can use.
    ///
    /// Keys sealed under another key (before the token-signing purpose key,
    /// they were sealed under a derivation of the service master key) cannot
    /// sign here. Each one still active is moved to `Rotating`, so tokens it
    /// signed keep verifying for at least the access-token lifetime, and a
    /// new epoch is created if no usable active key remains.
    pub(super) async fn load_existing_keys(&self, existing: Vec<JwtSigningKey>) -> Result<()> {
        let mut keys = self.signing_keys.write().await;
        let rotating_until = current_timestamp() + self.access_token_ttl.max(3600);
        let mut current: Option<(u64, String)> = None;
        for mut key in existing {
            let kid = key_id_for_epoch(key.epoch);
            if key.status == KeyStatus::Active {
                if self.can_unseal(&key) {
                    if current
                        .as_ref()
                        .is_none_or(|(epoch, _)| key.epoch >= *epoch)
                    {
                        current = Some((key.epoch, kid.clone()));
                    }
                } else {
                    key.status = KeyStatus::Rotating;
                    key.expires_at = Some(rotating_until);
                    self.store_signing_key(&key).await?;
                    tracing::info!(kid = %kid, "Retiring a JWT key sealed under another key");
                }
            }
            keys.insert(kid, key);
        }
        let current_kid = match current {
            Some((_, kid)) => kid,
            None => {
                let next_epoch = keys.values().map(|k| k.epoch).max().map_or(0, |e| e + 1);
                let key = self.generate_signing_key(next_epoch).await?;
                self.store_signing_key(&key).await?;
                let kid = key_id_for_epoch(key.epoch);
                tracing::info!(kid = %kid, "Created a JWT key under the token-signing key");
                keys.insert(kid.clone(), key);
                kid
            }
        };
        *self.current_key_id.write().await = current_kid;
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

    /// Store signing key in database
    pub(super) async fn store_signing_key(&self, key: &JwtSigningKey) -> Result<()> {
        self.storage.put(CF_SIGNING_KEYS, &key.key_id, key).await?;

        Ok(())
    }

    /// Load all signing keys from database
    pub(super) async fn load_signing_keys(&self) -> Result<Vec<JwtSigningKey>> {
        // Every stored key. (A `String::new()` prefix matched nothing: its
        // bincode form is eight zero bytes, so each start stored a new key.)
        let keys = self
            .storage
            .scan_all::<JwtSigningKey>(CF_SIGNING_KEYS)
            .await?;

        // Extract just the values
        let signing_keys: Vec<JwtSigningKey> = keys.into_iter().map(|(_, v)| v).collect();

        Ok(signing_keys)
    }

    /// Rotate signing key - create new key and mark old as rotating
    pub(super) async fn rotate_signing_key_internal(&self) -> Result<String> {
        // Get current key
        let current_kid = self.current_key_id.read().await.clone();
        let keys = self.signing_keys.read().await;
        let current_key = keys
            .get(&current_kid)
            .ok_or_else(|| SessionError::Other("No active signing key".to_string()))?;

        let new_epoch = current_key.epoch + 1;
        drop(keys);

        // Generate new key
        let new_key = self.generate_signing_key(new_epoch).await?;
        let new_kid = key_id_for_epoch(new_key.epoch);

        // Store new key
        self.store_signing_key(&new_key).await?;

        // Update current key to rotating status
        let mut keys = self.signing_keys.write().await;
        if let Some(old_key) = keys.get_mut(&current_kid) {
            old_key.status = KeyStatus::Rotating;
            old_key.expires_at = Some(current_timestamp() + 3600);
            self.store_signing_key(old_key).await?;
        }

        // Add new key
        keys.insert(new_kid.clone(), new_key);

        // Update current key ID
        let mut current_key_id = self.current_key_id.write().await;
        *current_key_id = new_kid.clone();

        Ok(new_kid)
    }
}

/// The JWT `kid` of the signing key of `epoch`.
pub(super) fn key_id_for_epoch(epoch: u64) -> String {
    format!("key_epoch_{epoch}")
}
