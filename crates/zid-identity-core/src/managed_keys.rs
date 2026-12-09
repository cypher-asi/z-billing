//! Server-held signing keys of managed identities.
//!
//! A managed identity has no Neural Key, so the server keeps its Identity
//! Signing Key (ISK). Invariants:
//! - Every key is a random 32-byte ML-DSA seed. It is never derived from the
//!   service master key or from anything public about the identity.
//! - The seed is stored only sealed: XChaCha20-Poly1305 under a wrap key of
//!   the [`ManagedKeyring`], with the identity id and the wrap version as
//!   associated data, so a record cannot be replayed onto another identity.
//!   The storage layer seals the whole record again.
//! - Every record names its wrap version. The keyring keeps retired versions
//!   for reading, so the wrap key can rotate by adding a version and
//!   re-sealing records, without invalidating any identity.

use crate::errors::{IdentityCoreError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;
use zeroize::Zeroizing;
use zid_crypto::{
    decrypt, encrypt, generate_neural_key, generate_nonce, IdentitySigningKey, NONCE_SIZE,
};

/// Domain of the associated data bound to every sealed seed.
const SEAL_DOMAIN: &[u8] = b"zid:managed-identity-key:v1";

/// Wrap keys for managed identity seeds, by version.
///
/// New seeds are sealed under the current version; older versions only open
/// records sealed before a rotation.
pub struct ManagedKeyring {
    current: u32,
    keys: BTreeMap<u32, Zeroizing<[u8; 32]>>,
}

impl std::fmt::Debug for ManagedKeyring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedKeyring")
            .field("current", &self.current)
            .field("versions", &self.keys.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl ManagedKeyring {
    /// A keyring whose current wrap key is `key`, named `version`.
    pub fn new(version: u32, key: [u8; 32]) -> Self {
        let mut keys = BTreeMap::new();
        keys.insert(version, Zeroizing::new(key));
        Self {
            current: version,
            keys,
        }
    }

    /// Add a retired wrap key that only opens records sealed under `version`.
    /// The current version is never replaced.
    pub fn with_retired(mut self, version: u32, key: [u8; 32]) -> Self {
        if version != self.current {
            self.keys.insert(version, Zeroizing::new(key));
        }
        self
    }

    /// Version that new seeds are sealed under.
    pub fn current_version(&self) -> u32 {
        self.current
    }

    /// Generate a random signing key for `identity_id` and its sealed record.
    pub fn generate(
        &self,
        identity_id: Uuid,
        created_at: u64,
    ) -> Result<(ManagedIdentityKey, IdentitySigningKey)> {
        let seed = generate_neural_key()?.to_bytes();
        let signing_key = IdentitySigningKey::from_seed(&seed);
        let nonce = generate_nonce()?;
        let aad = associated_data(identity_id, self.current);
        let sealed_seed = encrypt(self.key(self.current)?, seed.as_ref(), &nonce, &aad)?;
        let record = ManagedIdentityKey {
            identity_id,
            wrap_version: self.current,
            nonce,
            sealed_seed,
            public_key: signing_key.verifying_key().to_bytes(),
            created_at,
        };
        Ok((record, signing_key))
    }

    /// Open `record` and check that the seed still matches its public key.
    pub fn open(&self, record: &ManagedIdentityKey) -> Result<IdentitySigningKey> {
        let key = self.key(record.wrap_version)?;
        let aad = associated_data(record.identity_id, record.wrap_version);
        let plain = Zeroizing::new(decrypt(key, &record.sealed_seed, &record.nonce, &aad)?);
        let seed: Zeroizing<[u8; 32]> =
            Zeroizing::new(plain.as_slice().try_into().map_err(|_| {
                sealed_key_error(record.identity_id, "sealed seed is not 32 bytes")
            })?);
        let signing_key = IdentitySigningKey::from_seed(&seed);
        if signing_key.verifying_key().to_bytes() != record.public_key {
            return Err(sealed_key_error(
                record.identity_id,
                "seed does not match the stored public key",
            ));
        }
        Ok(signing_key)
    }

    fn key(&self, version: u32) -> Result<&[u8; 32]> {
        self.keys.get(&version).map(|k| &**k).ok_or_else(|| {
            IdentityCoreError::Other(format!(
                "managed identity key wrap version {version} is not configured"
            ))
        })
    }
}

/// Stored signing key of one managed identity (see the module docs).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedIdentityKey {
    /// Identity the key belongs to; bound into the sealing AAD.
    pub identity_id: Uuid,
    /// Version of the wrap key that sealed `sealed_seed`.
    pub wrap_version: u32,
    /// XChaCha20-Poly1305 nonce of `sealed_seed`.
    pub nonce: [u8; NONCE_SIZE],
    /// The 32-byte seed, sealed (ciphertext and tag).
    pub sealed_seed: Vec<u8>,
    /// Encoded identity verifying key of the seed.
    pub public_key: Vec<u8>,
    /// Unix seconds when the key was generated.
    pub created_at: u64,
}

fn associated_data(identity_id: Uuid, wrap_version: u32) -> Vec<u8> {
    let mut aad = Vec::with_capacity(SEAL_DOMAIN.len() + 16 + 4);
    aad.extend_from_slice(SEAL_DOMAIN);
    aad.extend_from_slice(identity_id.as_bytes());
    aad.extend_from_slice(&wrap_version.to_be_bytes());
    aad
}

fn sealed_key_error(identity_id: Uuid, what: &str) -> IdentityCoreError {
    IdentityCoreError::Other(format!(
        "managed identity key of {identity_id} is invalid: {what}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zid_crypto::{sign_as_identity, verify_identity_signature, SignaturePurpose};

    fn keyring() -> ManagedKeyring {
        ManagedKeyring::new(1, [0x11; 32])
    }

    #[test]
    fn generated_key_signs_for_its_public_key() {
        let (record, signing_key) = keyring().generate(Uuid::new_v4(), 1).unwrap();
        let purpose = SignaturePurpose::IdentityCreation;
        let signature = sign_as_identity(&signing_key, purpose, b"upgrade").unwrap();
        verify_identity_signature(&record.public_key, purpose, b"upgrade", &signature).unwrap();
    }

    #[test]
    fn keys_are_random_per_identity_and_per_call() {
        let ring = keyring();
        let id = Uuid::new_v4();
        let (a, _) = ring.generate(id, 1).unwrap();
        let (b, _) = ring.generate(id, 1).unwrap();
        let (c, _) = ring.generate(Uuid::new_v4(), 1).unwrap();
        assert_ne!(a.public_key, b.public_key);
        assert_ne!(a.public_key, c.public_key);
    }

    #[test]
    fn open_returns_the_generated_key() {
        let ring = keyring();
        let (record, signing_key) = ring.generate(Uuid::new_v4(), 1).unwrap();
        let opened = ring.open(&record).unwrap();
        assert_eq!(
            opened.verifying_key().to_bytes(),
            signing_key.verifying_key().to_bytes()
        );
    }

    #[test]
    fn seed_is_not_stored_in_the_clear() {
        let (record, _) = keyring().generate(Uuid::new_v4(), 1).unwrap();
        assert_eq!(record.sealed_seed.len(), 32 + 16);
    }

    #[test]
    fn another_wrap_key_cannot_open() {
        let (record, _) = keyring().generate(Uuid::new_v4(), 1).unwrap();
        let other = ManagedKeyring::new(1, [0x22; 32]);
        assert!(other.open(&record).is_err());
    }

    #[test]
    fn record_moved_to_another_identity_does_not_open() {
        let ring = keyring();
        let (mut record, _) = ring.generate(Uuid::new_v4(), 1).unwrap();
        record.identity_id = Uuid::new_v4();
        assert!(ring.open(&record).is_err());
    }

    #[test]
    fn retired_version_still_opens_after_rotation() {
        let old = keyring();
        let (record, _) = old.generate(Uuid::new_v4(), 1).unwrap();
        let rotated = ManagedKeyring::new(2, [0x33; 32]).with_retired(1, [0x11; 32]);
        assert!(rotated.open(&record).is_ok());
        let (fresh, _) = rotated.generate(Uuid::new_v4(), 1).unwrap();
        assert_eq!(fresh.wrap_version, 2);
        assert!(old.open(&fresh).is_err(), "v1-only ring must not open v2");
    }
}
