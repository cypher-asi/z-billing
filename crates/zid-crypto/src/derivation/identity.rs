//! Identity key derivations.

use crate::errors::*;
use zid::IdentitySigningKey;

/// Derive the identity signing key (ML-DSA-87) of `identity_id` from a Neural Key.
///
/// Returns the encoded verifying key and the signing key.
pub fn derive_identity_signing_keypair(
    neural_key: &crate::keys::NeuralKey,
    identity_id: &uuid::Uuid,
) -> Result<(Vec<u8>, IdentitySigningKey)> {
    let id = zid::IdentityId::from(*identity_id.as_bytes());
    let isk = zid::derive_identity_signing_key(neural_key, id)
        .map_err(|e| CryptoError::KeyDerivationFailed(e.to_string()))?;
    Ok((isk.verifying_key().to_bytes(), isk))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::IDENTITY_VERIFYING_KEY_SIZE;
    use crate::contexts::{sign_as_identity, verify_identity_signature, SignaturePurpose};
    use crate::keys::NeuralKey;

    fn assert_signs(vk_bytes: &[u8], isk: &IdentitySigningKey) {
        let purpose = SignaturePurpose::IdentityCreation;
        let sig = sign_as_identity(isk, purpose, b"test").unwrap();
        assert!(verify_identity_signature(vk_bytes, purpose, b"test", &sig).is_ok());
    }

    #[test]
    fn test_derive_identity_signing_keypair() {
        let neural_key = NeuralKey::generate().unwrap();
        let identity_id = uuid::Uuid::new_v4();
        let (vk_bytes, isk) = derive_identity_signing_keypair(&neural_key, &identity_id).unwrap();
        assert_eq!(vk_bytes.len(), IDENTITY_VERIFYING_KEY_SIZE);
        assert_signs(&vk_bytes, &isk);
    }
}
