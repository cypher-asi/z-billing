//! Passphrase-encrypted device vault kept in the browser's local storage.
//!
//! Invariants:
//! - The plaintext holds the device root (from which the machine key is
//!   derived), and on the device that created or recovered the identity, two
//!   of the five Neural Shards plus the Neural Key commitment. The Neural Key
//!   itself is never stored, so the vault alone cannot sign as the identity.
//! - Encryption is XChaCha20-Poly1305 under an Argon2id key from the
//!   passphrase (64 MiB, 3 passes, 4 lanes, as in zid-client). The AAD binds
//!   the ciphertext to its identity and machine IDs, so the clear metadata
//!   cannot be swapped onto another vault.
//! - KDF parameters travel with the vault so they can be raised later
//!   without breaking existing vaults.
//!
//! Failure modes: a wrong passphrase and a tampered vault both fail
//! authentication and yield [`WebError::WrongPassphrase`].

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::{Result, WebError};

const VAULT_VERSION: u8 = 1;
const AAD_DOMAIN: &[u8] = b"zauth-web-vault-v1";
const SALT_LEN: usize = 16;

/// Argon2id cost of the passphrase key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    /// Memory in KiB.
    pub m: u32,
    /// Passes.
    pub t: u32,
    /// Lanes.
    pub p: u32,
}

impl KdfParams {
    /// Production cost, the same as zid-client's device credentials.
    pub const DEFAULT: KdfParams = KdfParams {
        m: 65_536,
        t: 3,
        p: 4,
    };

    /// Lowest cost a vault may claim; stops a forged vault from asking for
    /// a trivially cheap KDF.
    const MIN: KdfParams = KdfParams { m: 8, t: 1, p: 1 };

    fn validate(self) -> Result<()> {
        let too_cheap = self.m < Self::MIN.m || self.t < Self::MIN.t || self.p < Self::MIN.p;
        let too_costly = self.m > 1_048_576 || self.t > 16 || self.p > 16;
        if too_cheap || too_costly {
            return Err(WebError::InvalidInput(
                "Unsupported vault parameters".into(),
            ));
        }
        Ok(())
    }
}

/// Non-secret facts about the device, stored in clear next to the ciphertext.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultMeta {
    /// Identity this device belongs to.
    pub identity_id: Uuid,
    /// This device's machine ID.
    pub machine_id: Uuid,
    /// User-facing device name.
    pub device_name: String,
    /// Device platform label.
    pub device_platform: String,
    /// Whether the vault holds two Neural Shards (creating/recovering device).
    pub has_shards: bool,
}

/// The stored vault: clear metadata plus the encrypted secrets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Vault {
    /// Format version.
    pub version: u8,
    /// Clear metadata.
    #[serde(flatten)]
    pub meta: VaultMeta,
    /// Passphrase KDF cost.
    pub kdf: KdfParams,
    /// KDF salt (hex).
    pub salt: String,
    /// AEAD nonce (hex).
    pub nonce: String,
    /// Encrypted [`VaultSecrets`] (hex).
    pub ciphertext: String,
}

/// The secrets inside a vault.
#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct VaultSecrets {
    /// Device root (hex), the seed of this device's machine key.
    pub device_root: String,
    /// Two Neural Shards (hex), or none on an enrolled device.
    pub shards: Vec<String>,
    /// BLAKE3 commitment to the Neural Key (hex), with the shards.
    pub commitment: Option<String>,
}

impl Vault {
    /// Parse a vault from its stored JSON.
    pub fn from_json(json: &str) -> Result<Vault> {
        let vault: Vault = serde_json::from_str(json)?;
        if vault.version != VAULT_VERSION {
            return Err(WebError::InvalidInput("Unsupported vault version".into()));
        }
        vault.kdf.validate()?;
        Ok(vault)
    }

    /// Serialize for storage.
    pub fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }
}

/// Encrypt `secrets` under `passphrase`.
pub fn seal(
    meta: VaultMeta,
    secrets: &VaultSecrets,
    passphrase: &str,
    kdf: KdfParams,
) -> Result<Vault> {
    check_passphrase(passphrase)?;
    kdf.validate()?;
    let salt = random_bytes::<SALT_LEN>()?;
    let nonce = random_bytes::<{ zid_crypto::NONCE_SIZE }>()?;
    let key = derive_key(passphrase, &salt, kdf)?;
    let plaintext = Zeroizing::new(serde_json::to_vec(secrets)?);
    let ciphertext = zid_crypto::encrypt(&key, &plaintext, &nonce, &aad(&meta))?;
    Ok(Vault {
        version: VAULT_VERSION,
        meta,
        kdf,
        salt: hex::encode(salt),
        nonce: hex::encode(nonce),
        ciphertext: hex::encode(ciphertext),
    })
}

/// Decrypt the secrets of `vault` with `passphrase`.
pub fn open(vault: &Vault, passphrase: &str) -> Result<VaultSecrets> {
    let salt = hex::decode(&vault.salt).map_err(|_| WebError::WrongPassphrase)?;
    let nonce: [u8; zid_crypto::NONCE_SIZE] = hex::decode(&vault.nonce)
        .ok()
        .and_then(|n| n.try_into().ok())
        .ok_or(WebError::WrongPassphrase)?;
    let ciphertext = hex::decode(&vault.ciphertext).map_err(|_| WebError::WrongPassphrase)?;
    let key = derive_key(passphrase, &salt, vault.kdf)?;
    let plaintext = Zeroizing::new(
        zid_crypto::decrypt(&key, &ciphertext, &nonce, &aad(&vault.meta))
            .map_err(|_| WebError::WrongPassphrase)?,
    );
    serde_json::from_slice(&plaintext).map_err(|_| WebError::WrongPassphrase)
}

/// Reject passphrases too short to resist offline guessing of a stolen vault.
pub fn check_passphrase(passphrase: &str) -> Result<()> {
    if passphrase.chars().count() < 8 {
        return Err(WebError::InvalidInput(
            "Passphrase must be at least 8 characters".into(),
        ));
    }
    Ok(())
}

fn aad(meta: &VaultMeta) -> Vec<u8> {
    let mut aad = Vec::with_capacity(AAD_DOMAIN.len() + 32);
    aad.extend_from_slice(AAD_DOMAIN);
    aad.extend_from_slice(meta.identity_id.as_bytes());
    aad.extend_from_slice(meta.machine_id.as_bytes());
    aad
}

fn derive_key(passphrase: &str, salt: &[u8], kdf: KdfParams) -> Result<Zeroizing<[u8; 32]>> {
    use argon2::{Algorithm, Argon2, Params, Version};
    let params = Params::new(kdf.m, kdf.t, kdf.p, Some(32))
        .map_err(|e| WebError::Crypto(format!("Argon2 parameters: {e}")))?;
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, key.as_mut())
        .map_err(|e| WebError::Crypto(format!("Argon2id: {e}")))?;
    Ok(key)
}

/// Bytes from the platform CSPRNG (crypto.getRandomValues in browsers).
pub fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::getrandom(&mut bytes).map_err(|e| WebError::Crypto(format!("randomness: {e}")))?;
    Ok(bytes)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const TEST_KDF: KdfParams = KdfParams { m: 8, t: 1, p: 1 };

    fn meta() -> VaultMeta {
        VaultMeta {
            identity_id: Uuid::new_v4(),
            machine_id: Uuid::new_v4(),
            device_name: "Laptop".into(),
            device_platform: "web".into(),
            has_shards: true,
        }
    }

    fn secrets() -> VaultSecrets {
        VaultSecrets {
            device_root: "ab".repeat(32),
            shards: vec!["01".into(), "02".into()],
            commitment: Some("cd".repeat(32)),
        }
    }

    #[test]
    fn seal_then_open_round_trips_through_json() {
        let vault = seal(meta(), &secrets(), "correct horse", TEST_KDF).unwrap();
        let stored = Vault::from_json(&vault.to_json().unwrap()).unwrap();
        let opened = open(&stored, "correct horse").unwrap();
        assert_eq!(opened.device_root, "ab".repeat(32));
        assert_eq!(opened.shards.len(), 2);
    }

    #[test]
    fn wrong_passphrase_is_rejected() {
        let vault = seal(meta(), &secrets(), "correct horse", TEST_KDF).unwrap();
        assert!(matches!(
            open(&vault, "wrong horse"),
            Err(WebError::WrongPassphrase)
        ));
    }

    #[test]
    fn swapped_metadata_fails_authentication() {
        let mut vault = seal(meta(), &secrets(), "correct horse", TEST_KDF).unwrap();
        vault.meta.machine_id = Uuid::new_v4();
        assert!(matches!(
            open(&vault, "correct horse"),
            Err(WebError::WrongPassphrase)
        ));
    }

    #[test]
    fn short_passphrase_is_refused() {
        assert!(seal(meta(), &secrets(), "short", TEST_KDF).is_err());
    }

    #[test]
    fn forged_cheap_kdf_is_refused() {
        let mut vault = seal(meta(), &secrets(), "correct horse", TEST_KDF).unwrap();
        vault.kdf = KdfParams { m: 0, t: 0, p: 0 };
        assert!(Vault::from_json(&vault.to_json().unwrap()).is_err());
    }
}
