//! Application-level encryption of stored records.
//!
//! See the crate docs for the full design. In short:
//!
//! - Value keys: `HKDF-SHA256(ikm = master, salt = SALT, info = "zid:storage:value-aead:v{id}")`.
//! - Lookup key: `HKDF-SHA256(ikm = master, salt = SALT, info = "zid:storage:lookup-hmac:v1")`.
//! - Values are sealed with XChaCha20-Poly1305 under a random 192-bit nonce:
//!   `FORMAT(1) || key_id(u32 BE) || nonce(24) || ciphertext || tag(16)`.
//! - The caller's associated data is bound together with the format byte and
//!   the key id, so neither can be altered without failing authentication.

use crate::errors::{Result, StorageError};
use chacha20poly1305::{
    aead::{Aead, AeadCore, KeyInit, OsRng, Payload},
    XChaCha20Poly1305, XNonce,
};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::collections::BTreeMap;
use zeroize::Zeroizing;

/// Envelope format version written in the first byte of every sealed value.
const FORMAT_V1: u8 = 1;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = 1 + 4 + NONCE_LEN;
/// HKDF salt shared by every storage key derivation.
const HKDF_SALT: &[u8] = b"zid-storage:hkdf-salt:v1";
const LOOKUP_INFO: &[u8] = b"zid:storage:lookup-hmac:v1";
const AAD_DOMAIN: &[u8] = b"zid:storage:aad:v1";

/// Identifier of a value-encryption key, written into every envelope so a
/// record can be decrypted after the current key changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyId(pub u32);

impl KeyId {
    /// The key id used for values written with the first deployed master key.
    pub const INITIAL: KeyId = KeyId(1);
}

/// Seals and opens stored values and computes keyed lookup hashes.
///
/// Holds a keyring: writes always use the current key, reads select the key
/// named in the envelope. Retired keys stay decrypt-only.
pub struct StorageCipher {
    current: KeyId,
    value_keys: BTreeMap<KeyId, Zeroizing<[u8; 32]>>,
    lookup_key: Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for StorageCipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageCipher")
            .field("current", &self.current)
            .field("key_ids", &self.value_keys.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl StorageCipher {
    /// Build a cipher whose current value key is derived from `master` under `key_id`.
    ///
    /// The lookup key is derived from the same master; it has no version of
    /// its own, so changing the master requires re-hashing hashed keys.
    pub fn new(key_id: KeyId, master: &[u8; 32]) -> Result<Self> {
        let mut value_keys = BTreeMap::new();
        value_keys.insert(key_id, derive_value_key(master, key_id)?);
        Ok(Self {
            current: key_id,
            value_keys,
            lookup_key: derive(master, LOOKUP_INFO)?,
        })
    }

    /// Build a cipher with [`KeyId::INITIAL`], the key id of a first deployment.
    pub fn from_master_key(master: &[u8; 32]) -> Result<Self> {
        Self::new(KeyId::INITIAL, master)
    }

    /// Keep an older key for decryption only (key rotation).
    pub fn with_retired_key(mut self, key_id: KeyId, master: &[u8; 32]) -> Result<Self> {
        if key_id == self.current {
            return Err(StorageError::Crypto(format!(
                "retired key id {} equals the current key id",
                key_id.0
            )));
        }
        self.value_keys
            .insert(key_id, derive_value_key(master, key_id)?);
        Ok(self)
    }

    /// The key id new values are sealed with.
    pub fn current_key_id(&self) -> KeyId {
        self.current
    }

    /// Encrypt `plaintext` under the current key, binding `aad`.
    pub fn seal(&self, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        let key = self.value_key(self.current)?;
        let cipher = XChaCha20Poly1305::new(key.as_ref().into());
        let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
        let header = header(self.current, &nonce);
        let full_aad = full_aad(&header[..5], aad);
        let ciphertext = cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: &full_aad,
                },
            )
            .map_err(|_| StorageError::Crypto("value encryption failed".into()))?;
        let mut envelope = Vec::with_capacity(HEADER_LEN + ciphertext.len());
        envelope.extend_from_slice(&header);
        envelope.extend_from_slice(&ciphertext);
        Ok(envelope)
    }

    /// Decrypt an envelope produced by [`StorageCipher::seal`] with the same `aad`.
    pub fn open(&self, envelope: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        let parsed = Envelope::parse(envelope)?;
        let key = self.value_key(parsed.key_id)?;
        let cipher = XChaCha20Poly1305::new(key.as_ref().into());
        let full_aad = full_aad(&envelope[..5], aad);
        cipher
            .decrypt(
                XNonce::from_slice(parsed.nonce),
                Payload {
                    msg: parsed.ciphertext,
                    aad: &full_aad,
                },
            )
            .map_err(|_| StorageError::Crypto("value authentication failed".into()))
    }

    /// Keyed hash (HMAC-SHA256) of `data`, used for lookup keys.
    pub fn lookup_hash(&self, data: &[u8]) -> Result<[u8; 32]> {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(self.lookup_key.as_ref())
            .map_err(|_| StorageError::Crypto("invalid lookup key length".into()))?;
        mac.update(data);
        Ok(mac.finalize().into_bytes().into())
    }

    fn value_key(&self, key_id: KeyId) -> Result<&Zeroizing<[u8; 32]>> {
        self.value_keys
            .get(&key_id)
            .ok_or_else(|| StorageError::Crypto(format!("unknown storage key id {}", key_id.0)))
    }
}

/// A sealed value split into its parts.
struct Envelope<'a> {
    key_id: KeyId,
    nonce: &'a [u8],
    ciphertext: &'a [u8],
}

impl<'a> Envelope<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        if bytes.len() < HEADER_LEN + TAG_LEN {
            return Err(StorageError::Crypto("sealed value is truncated".into()));
        }
        let (header, ciphertext) = bytes.split_at(HEADER_LEN);
        if header[0] != FORMAT_V1 {
            return Err(StorageError::Crypto(format!(
                "unsupported envelope format {}",
                header[0]
            )));
        }
        let key_id = KeyId(u32::from_be_bytes([
            header[1], header[2], header[3], header[4],
        ]));
        Ok(Self {
            key_id,
            nonce: &header[5..],
            ciphertext,
        })
    }
}

fn header(key_id: KeyId, nonce: &XNonce) -> [u8; HEADER_LEN] {
    let mut header = [0u8; HEADER_LEN];
    header[0] = FORMAT_V1;
    header[1..5].copy_from_slice(&key_id.0.to_be_bytes());
    header[5..].copy_from_slice(nonce);
    header
}

fn full_aad(format_and_key_id: &[u8], aad: &[u8]) -> Vec<u8> {
    let mut full = Vec::with_capacity(AAD_DOMAIN.len() + format_and_key_id.len() + aad.len());
    full.extend_from_slice(AAD_DOMAIN);
    full.extend_from_slice(format_and_key_id);
    full.extend_from_slice(aad);
    full
}

fn derive_value_key(master: &[u8; 32], key_id: KeyId) -> Result<Zeroizing<[u8; 32]>> {
    let info = format!("zid:storage:value-aead:v{}", key_id.0);
    derive(master, info.as_bytes())
}

fn derive(master: &[u8; 32], info: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let hkdf = Hkdf::<Sha256>::new(Some(HKDF_SALT), master);
    let mut out = Zeroizing::new([0u8; 32]);
    hkdf.expand(info, out.as_mut())
        .map_err(|_| StorageError::Crypto("storage key derivation failed".into()))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER_A: [u8; 32] = [7u8; 32];
    const MASTER_B: [u8; 32] = [9u8; 32];

    #[test]
    fn seal_then_open_returns_plaintext() {
        let cipher = StorageCipher::from_master_key(&MASTER_A).unwrap();
        let sealed = cipher.seal(b"secret value", b"aad").unwrap();
        assert_eq!(cipher.open(&sealed, b"aad").unwrap(), b"secret value");
    }

    #[test]
    fn sealed_value_does_not_contain_plaintext() {
        let cipher = StorageCipher::from_master_key(&MASTER_A).unwrap();
        let sealed = cipher.seal(b"plaintext-marker", b"").unwrap();
        assert!(!sealed
            .windows(b"plaintext-marker".len())
            .any(|w| w == b"plaintext-marker"));
    }

    #[test]
    fn sealing_twice_uses_fresh_nonces() {
        let cipher = StorageCipher::from_master_key(&MASTER_A).unwrap();
        assert_ne!(
            cipher.seal(b"x", b"").unwrap(),
            cipher.seal(b"x", b"").unwrap()
        );
    }

    #[test]
    fn open_rejects_other_aad_tampering_and_truncation() {
        let cipher = StorageCipher::from_master_key(&MASTER_A).unwrap();
        let sealed = cipher.seal(b"value", b"cf:key").unwrap();
        assert!(cipher.open(&sealed, b"cf:other").is_err());

        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(cipher.open(&tampered, b"cf:key").is_err());

        let mut wrong_key_id = sealed.clone();
        wrong_key_id[4] = 2;
        assert!(cipher.open(&wrong_key_id, b"cf:key").is_err());

        assert!(cipher.open(&sealed[..HEADER_LEN], b"cf:key").is_err());
    }

    #[test]
    fn other_master_key_cannot_open() {
        let a = StorageCipher::from_master_key(&MASTER_A).unwrap();
        let b = StorageCipher::from_master_key(&MASTER_B).unwrap();
        let sealed = a.seal(b"value", b"").unwrap();
        assert!(b.open(&sealed, b"").is_err());
    }

    #[test]
    fn rotated_cipher_reads_old_values_and_writes_with_new_key_id() {
        let old = StorageCipher::from_master_key(&MASTER_A).unwrap();
        let sealed_old = old.seal(b"old", b"").unwrap();

        let rotated = StorageCipher::new(KeyId(2), &MASTER_B)
            .unwrap()
            .with_retired_key(KeyId::INITIAL, &MASTER_A)
            .unwrap();
        assert_eq!(rotated.open(&sealed_old, b"").unwrap(), b"old");

        let sealed_new = rotated.seal(b"new", b"").unwrap();
        assert_eq!(&sealed_new[1..5], &2u32.to_be_bytes());
        assert!(old.open(&sealed_new, b"").is_err());
    }

    #[test]
    fn retired_key_id_must_differ_from_current() {
        let cipher = StorageCipher::from_master_key(&MASTER_A).unwrap();
        assert!(cipher.with_retired_key(KeyId::INITIAL, &MASTER_B).is_err());
    }

    #[test]
    fn lookup_hash_is_deterministic_and_keyed() {
        let a = StorageCipher::from_master_key(&MASTER_A).unwrap();
        let b = StorageCipher::from_master_key(&MASTER_B).unwrap();
        assert_eq!(a.lookup_hash(b"x").unwrap(), a.lookup_hash(b"x").unwrap());
        assert_ne!(a.lookup_hash(b"x").unwrap(), a.lookup_hash(b"y").unwrap());
        assert_ne!(a.lookup_hash(b"x").unwrap(), b.lookup_hash(b"x").unwrap());
    }
}
