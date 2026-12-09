//! The service key hierarchy: one purpose key per use of `SERVICE_MASTER_KEY`.
//!
//! This module is the only code that reads the master key. Every other part
//! of the server gets the key of its own purpose, derived with HKDF-SHA256
//! under a label no other purpose uses, so a key never serves two purposes
//! and no service holds the master key.
//!
//! | Purpose | Derivation | Rotation |
//! |---|---|---|
//! | Storage encryption and lookup hashes | `StorageCipher::from_master_key`: HKDF with the storage salt and `zid:storage:*` labels | Key ids in every envelope; the lookup key has no version, so a new master means re-hashing hashed keys |
//! | OPAQUE `ServerSetup` sealing | `HKDF(master, "cypher:opaque:server-setup-kek:v1")` | None: a new setup invalidates every password |
//! | JWT signing keys (seeds and their sealing) | `HKDF(master, "zid:service-keys:token-signing:v1")` | By epoch; keys sealed under another key are retired at start |
//! | Managed identity key wrapping | `HKDF(master, "zid:service-keys:managed-identity-wrap:v1")` | Version in every record; the keyring keeps retired versions |
//!
//! Log pseudonyms (`crate::log_privacy::LogPseudonyms`) derive their own
//! key from the master under a label of their own as well.
//!
//! The storage and OPAQUE derivations are the ones the server already used,
//! so existing records and registrations stay readable. Token signing and
//! managed identity wrapping replaced constructions that mixed the master
//! key into key material together with public data.

use anyhow::{Context, Result};
use zeroize::Zeroizing;
use zid_crypto::hkdf_derive_32;
use zid_identity_core::ManagedKeyring;
use zid_storage::StorageCipher;

const OPAQUE_SETUP_KEK_INFO: &[u8] = b"cypher:opaque:server-setup-kek:v1";
const TOKEN_SIGNING_INFO: &[u8] = b"zid:service-keys:token-signing:v1";
const MANAGED_IDENTITY_WRAP_INFO: &[u8] = b"zid:service-keys:managed-identity-wrap:v1";
/// Version of [`MANAGED_IDENTITY_WRAP_INFO`] written into managed key records.
const MANAGED_IDENTITY_WRAP_VERSION: u32 = 1;

/// Holder of the service master key; hands out purpose keys.
pub(crate) struct ServiceKeys {
    master: Zeroizing<[u8; 32]>,
}

impl ServiceKeys {
    pub(crate) fn new(master: &[u8; 32]) -> Self {
        Self {
            master: Zeroizing::new(*master),
        }
    }

    /// Cipher of every stored record.
    pub(crate) fn storage_cipher(&self) -> Result<StorageCipher> {
        StorageCipher::from_master_key(&self.master).context("deriving the storage keys")
    }

    /// Key that seals the OPAQUE `ServerSetup`.
    pub(crate) fn opaque_setup_kek(&self) -> Result<Zeroizing<[u8; 32]>> {
        self.derive(OPAQUE_SETUP_KEK_INFO, "OPAQUE setup key")
    }

    /// Key from which JWT signing seeds are derived and sealed.
    pub(crate) fn token_signing_key(&self) -> Result<Zeroizing<[u8; 32]>> {
        self.derive(TOKEN_SIGNING_INFO, "token signing key")
    }

    /// Keyring that seals the signing keys of managed identities.
    pub(crate) fn managed_identity_keyring(&self) -> Result<ManagedKeyring> {
        let key = self.derive(MANAGED_IDENTITY_WRAP_INFO, "managed identity wrap key")?;
        Ok(ManagedKeyring::new(MANAGED_IDENTITY_WRAP_VERSION, *key))
    }

    fn derive(&self, info: &[u8], what: &str) -> Result<Zeroizing<[u8; 32]>> {
        let key = hkdf_derive_32(self.master.as_ref(), info)
            .with_context(|| format!("deriving the {what}"))?;
        Ok(Zeroizing::new(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zid_identity_core::ManagedKeyring;

    const MASTER: [u8; 32] = [0x6b; 32];

    fn purpose_keys(keys: &ServiceKeys) -> Vec<[u8; 32]> {
        vec![
            *keys.opaque_setup_kek().unwrap(),
            *keys.token_signing_key().unwrap(),
            *derive_wrap_key(keys),
        ]
    }

    /// The managed wrap key, read back through what it seals.
    fn derive_wrap_key(keys: &ServiceKeys) -> Zeroizing<[u8; 32]> {
        keys.derive(MANAGED_IDENTITY_WRAP_INFO, "test").unwrap()
    }

    #[test]
    fn every_purpose_has_its_own_key_and_none_is_the_master() {
        let keys = purpose_keys(&ServiceKeys::new(&MASTER));
        for (i, key) in keys.iter().enumerate() {
            assert_ne!(*key, MASTER, "purpose {i} uses the master key");
            for other in &keys[i + 1..] {
                assert_ne!(key, other, "purpose {i} shares a key");
            }
        }
    }

    #[test]
    fn purpose_keys_depend_on_the_master() {
        let a = purpose_keys(&ServiceKeys::new(&MASTER));
        let b = purpose_keys(&ServiceKeys::new(&[0x6c; 32]));
        for (x, y) in a.iter().zip(&b) {
            assert_ne!(x, y);
        }
    }

    #[test]
    fn opaque_kek_keeps_the_derivation_existing_setups_were_sealed_with() {
        let expected = hkdf_derive_32(&MASTER, b"cypher:opaque:server-setup-kek:v1").unwrap();
        let kek = ServiceKeys::new(&MASTER).opaque_setup_kek().unwrap();
        assert_eq!(*kek, expected);
    }

    #[test]
    fn storage_cipher_keeps_the_derivation_existing_records_were_sealed_with() {
        let sealed = StorageCipher::from_master_key(&MASTER)
            .unwrap()
            .seal(b"record", b"aad")
            .unwrap();
        let cipher = ServiceKeys::new(&MASTER).storage_cipher().unwrap();
        assert_eq!(cipher.open(&sealed, b"aad").unwrap(), b"record");
    }

    #[test]
    fn storage_cipher_does_not_open_values_sealed_with_another_purpose_key() {
        let keys = ServiceKeys::new(&MASTER);
        for key in purpose_keys(&keys) {
            let sealed = StorageCipher::from_master_key(&key)
                .unwrap()
                .seal(b"record", b"aad")
                .unwrap();
            assert!(keys
                .storage_cipher()
                .unwrap()
                .open(&sealed, b"aad")
                .is_err());
        }
    }

    #[test]
    fn managed_keyring_uses_the_wrap_key_only() {
        let keys = ServiceKeys::new(&MASTER);
        let ring = keys.managed_identity_keyring().unwrap();
        let (record, _) = ring.generate(uuid::Uuid::new_v4(), 1).unwrap();
        assert!(ManagedKeyring::new(1, *derive_wrap_key(&keys))
            .open(&record)
            .is_ok());
        for other in [MASTER, *keys.token_signing_key().unwrap()] {
            assert!(ManagedKeyring::new(1, other).open(&record).is_err());
        }
    }
}
