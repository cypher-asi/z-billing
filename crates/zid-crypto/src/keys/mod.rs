//! Key types and capabilities.
//!
//! Key generation and derivation is handled by the `zid` crate; this module
//! re-exports its key types.

pub use zid::{
    IdentityId, IdentitySigningKey, IdentityVerifyingKey, MachineId, MachineKeyCapabilities,
    MachineKeyPair, MachinePublicKey, NeuralKey,
};

use crate::{constants::*, errors::*};

/// Generate a new [`NeuralKey`] from the OS CSPRNG.
///
/// zid redraws samples that fail its entropy checks; its error is mapped into
/// this crate's [`CryptoError`].
pub fn generate_neural_key() -> Result<NeuralKey> {
    NeuralKey::generate().map_err(|e| CryptoError::RandomGenerationFailed(e.to_string()))
}

/// Generate a cryptographically random nonce for XChaCha20-Poly1305
pub fn generate_nonce() -> Result<[u8; NONCE_SIZE]> {
    let mut nonce = [0u8; NONCE_SIZE];
    getrandom::getrandom(&mut nonce)
        .map_err(|e| CryptoError::RandomGenerationFailed(e.to_string()))?;
    Ok(nonce)
}

/// Generate a random challenge nonce
pub fn generate_challenge_nonce() -> Result<[u8; CHALLENGE_NONCE_SIZE]> {
    let mut nonce = [0u8; CHALLENGE_NONCE_SIZE];
    getrandom::getrandom(&mut nonce)
        .map_err(|e| CryptoError::RandomGenerationFailed(e.to_string()))?;
    Ok(nonce)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_machine_key_capabilities() {
        let full = MachineKeyCapabilities::FULL_DEVICE;
        assert!(full.contains(MachineKeyCapabilities::AUTHENTICATE));
        assert!(full.contains(MachineKeyCapabilities::SIGN));
        assert!(full.contains(MachineKeyCapabilities::ENCRYPT));

        let limited = MachineKeyCapabilities::LIMITED_DEVICE;
        assert!(limited.contains(MachineKeyCapabilities::AUTHENTICATE));
        assert!(!limited.contains(MachineKeyCapabilities::VAULT_OPERATIONS));
    }

    #[test]
    fn test_generate_nonce() {
        let nonce1 = generate_nonce().unwrap();
        let nonce2 = generate_nonce().unwrap();

        assert_eq!(nonce1.len(), NONCE_SIZE);
        assert_ne!(nonce1, nonce2);
    }
}
