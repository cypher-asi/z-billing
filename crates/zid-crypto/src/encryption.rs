//! Encryption operations using XChaCha20-Poly1305.

use crate::{constants::*, errors::*};
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
};

/// Encrypt data using XChaCha20-Poly1305 AEAD
///
/// # Arguments
///
/// * `key` - 32-byte encryption key
/// * `plaintext` - Data to encrypt
/// * `nonce` - 24-byte nonce (MUST be unique per key)
/// * `aad` - Associated authenticated data (not encrypted, but authenticated)
///
/// # Returns
///
/// Ciphertext with 16-byte authentication tag appended
pub fn encrypt(
    key: &[u8; 32],
    plaintext: &[u8],
    nonce: &[u8; NONCE_SIZE],
    aad: &[u8],
) -> Result<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new(key.into());
    let xnonce = XNonce::from_slice(nonce);

    let payload = Payload {
        msg: plaintext,
        aad,
    };

    cipher
        .encrypt(xnonce, payload)
        .map_err(|e| CryptoError::EncryptionFailed(e.to_string()))
}

/// Decrypt data using XChaCha20-Poly1305 AEAD
///
/// # Arguments
///
/// * `key` - 32-byte encryption key
/// * `ciphertext` - Data to decrypt (includes 16-byte tag at end)
/// * `nonce` - 24-byte nonce (same as used for encryption)
/// * `aad` - Associated authenticated data (same as used for encryption)
///
/// # Returns
///
/// Decrypted plaintext
pub fn decrypt(
    key: &[u8; 32],
    ciphertext: &[u8],
    nonce: &[u8; NONCE_SIZE],
    aad: &[u8],
) -> Result<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new(key.into());
    let xnonce = XNonce::from_slice(nonce);

    let payload = Payload {
        msg: ciphertext,
        aad,
    };

    cipher
        .decrypt(xnonce, payload)
        .map_err(|e| CryptoError::DecryptionFailed(e.to_string()))
}

/// Encrypt JWT signing key private key
///
/// The encryption key is derived from the token-signing purpose key (never
/// the service master key itself), with AAD including key_id and epoch.
pub fn encrypt_jwt_signing_key(
    token_signing_key: &[u8; 32],
    private_key: &[u8; 32],
    nonce: &[u8; NONCE_SIZE],
    key_id: &[u8; 16],
    epoch: u64,
) -> Result<Vec<u8>> {
    // Derive encryption key from the token-signing key
    // Domain: "cypher:auth:jwt-key-encryption:v1"
    // Note: Using big-endian (network byte order) for all binary protocol data
    let mut ikm = Vec::with_capacity(32 + 16 + 8);
    ikm.extend_from_slice(token_signing_key);
    ikm.extend_from_slice(key_id);
    ikm.extend_from_slice(&epoch.to_be_bytes());

    let encryption_key = crate::hkdf_derive_32(&ikm, b"cypher:auth:jwt-key-encryption:v1")?;

    // Build AAD: "cypher:auth:jwt-key:v1" || key_id || epoch
    let mut aad = Vec::with_capacity(25 + 16 + 8);
    aad.extend_from_slice(b"cypher:auth:jwt-key:v1");
    aad.extend_from_slice(key_id);
    aad.extend_from_slice(&epoch.to_be_bytes());

    encrypt(&encryption_key, private_key, nonce, &aad)
}

/// Decrypt JWT signing key private key
pub fn decrypt_jwt_signing_key(
    token_signing_key: &[u8; 32],
    ciphertext: &[u8],
    nonce: &[u8; NONCE_SIZE],
    key_id: &[u8; 16],
    epoch: u64,
) -> Result<Vec<u8>> {
    // Derive encryption key from the token-signing key (same as encryption)
    // Note: Using big-endian (network byte order) for all binary protocol data
    let mut ikm = Vec::with_capacity(32 + 16 + 8);
    ikm.extend_from_slice(token_signing_key);
    ikm.extend_from_slice(key_id);
    ikm.extend_from_slice(&epoch.to_be_bytes());

    let encryption_key = crate::hkdf_derive_32(&ikm, b"cypher:auth:jwt-key-encryption:v1")?;

    // Build AAD: "cypher:auth:jwt-key:v1" || key_id || epoch
    let mut aad = Vec::with_capacity(25 + 16 + 8);
    aad.extend_from_slice(b"cypher:auth:jwt-key:v1");
    aad.extend_from_slice(key_id);
    aad.extend_from_slice(&epoch.to_be_bytes());

    decrypt(&encryption_key, ciphertext, nonce, &aad)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::generate_nonce;

    #[test]
    fn test_encrypt_decrypt_roundtrip() {
        let key = [42u8; 32];
        let plaintext = b"secret message";
        let nonce = generate_nonce().unwrap();
        let aad = b"additional authenticated data";

        let ciphertext = encrypt(&key, plaintext, &nonce, aad).unwrap();
        let decrypted = decrypt(&key, &ciphertext, &nonce, aad).unwrap();

        assert_eq!(plaintext, decrypted.as_slice());
    }

    #[test]
    fn test_decrypt_with_wrong_key() {
        let key = [42u8; 32];
        let wrong_key = [43u8; 32];
        let plaintext = b"secret message";
        let nonce = generate_nonce().unwrap();
        let aad = b"aad";

        let ciphertext = encrypt(&key, plaintext, &nonce, aad).unwrap();
        let result = decrypt(&wrong_key, &ciphertext, &nonce, aad);

        assert!(result.is_err());
    }

    #[test]
    fn test_decrypt_with_wrong_nonce() {
        let key = [42u8; 32];
        let plaintext = b"secret message";
        let nonce = generate_nonce().unwrap();
        let wrong_nonce = generate_nonce().unwrap();
        let aad = b"aad";

        let ciphertext = encrypt(&key, plaintext, &nonce, aad).unwrap();
        let result = decrypt(&key, &ciphertext, &wrong_nonce, aad);

        assert!(result.is_err());
    }

    #[test]
    fn test_decrypt_with_wrong_aad() {
        let key = [42u8; 32];
        let plaintext = b"secret message";
        let nonce = generate_nonce().unwrap();
        let aad = b"correct aad";
        let wrong_aad = b"wrong aad";

        let ciphertext = encrypt(&key, plaintext, &nonce, aad).unwrap();
        let result = decrypt(&key, &ciphertext, &nonce, wrong_aad);

        assert!(result.is_err());
    }

    #[test]
    fn test_ciphertext_includes_tag() {
        let key = [42u8; 32];
        let plaintext = b"secret";
        let nonce = generate_nonce().unwrap();
        let aad = b"";

        let ciphertext = encrypt(&key, plaintext, &nonce, aad).unwrap();

        // Ciphertext should be plaintext length + TAG_SIZE
        assert_eq!(ciphertext.len(), plaintext.len() + TAG_SIZE);
    }

    #[test]
    fn test_encrypt_jwt_signing_key() {
        let service_master_key = [3u8; 32];
        let private_key = [4u8; 32];
        let nonce = generate_nonce().unwrap();
        let key_id = [5u8; 16];
        let epoch = 1;

        let ciphertext =
            encrypt_jwt_signing_key(&service_master_key, &private_key, &nonce, &key_id, epoch)
                .unwrap();
        let decrypted =
            decrypt_jwt_signing_key(&service_master_key, &ciphertext, &nonce, &key_id, epoch)
                .unwrap();

        assert_eq!(private_key.as_slice(), decrypted.as_slice());

        // Verify ciphertext is larger due to auth tag
        assert_eq!(ciphertext.len(), private_key.len() + TAG_SIZE);
    }

    #[test]
    fn test_jwt_signing_key_wrong_epoch_fails() {
        let service_master_key = [3u8; 32];
        let private_key = [4u8; 32];
        let nonce = generate_nonce().unwrap();
        let key_id = [5u8; 16];
        let epoch = 1;
        let wrong_epoch = 2;

        let ciphertext =
            encrypt_jwt_signing_key(&service_master_key, &private_key, &nonce, &key_id, epoch)
                .unwrap();
        let result = decrypt_jwt_signing_key(
            &service_master_key,
            &ciphertext,
            &nonce,
            &key_id,
            wrong_epoch,
        );

        assert!(result.is_err());
    }
}
