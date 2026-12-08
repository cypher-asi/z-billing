//! Identity key derivations.

use crate::errors::*;
use zeroize::Zeroizing;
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

/// Derive a managed identity signing key (server-side).
///
/// Managed identities have no Neural Key: their key is derived from the
/// service master key and the authentication method, so the server can
/// rebuild it. Returns the encoded verifying key and the signing key.
pub fn derive_managed_identity_signing_keypair(
    service_master_key: &[u8; 32],
    method_type: &str,
    method_id: &str,
) -> Result<(Vec<u8>, IdentitySigningKey)> {
    use super::hkdf_derive_32;
    use crate::constants::DOMAIN_MANAGED_IDENTITY;

    let mut ikm = Zeroizing::new(Vec::with_capacity(32 + method_type.len() + method_id.len()));
    ikm.extend_from_slice(service_master_key);
    ikm.extend_from_slice(method_type.as_bytes());
    ikm.extend_from_slice(method_id.as_bytes());

    let seed = Zeroizing::new(hkdf_derive_32(&ikm, DOMAIN_MANAGED_IDENTITY.as_bytes())?);
    let isk = IdentitySigningKey::from_seed(&seed);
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

    #[test]
    fn test_derive_managed_identity_signing_keypair() {
        let (vk_bytes, isk) =
            derive_managed_identity_signing_keypair(&[42u8; 32], "oauth:google", "user-123")
                .unwrap();
        assert_eq!(vk_bytes.len(), IDENTITY_VERIFYING_KEY_SIZE);
        assert_signs(&vk_bytes, &isk);
    }

    #[test]
    fn test_managed_identity_derivation_is_deterministic() {
        let key = [42u8; 32];
        let (vk1, _) =
            derive_managed_identity_signing_keypair(&key, "email", "user@example.com").unwrap();
        let (vk2, _) =
            derive_managed_identity_signing_keypair(&key, "email", "user@example.com").unwrap();
        assert_eq!(vk1, vk2);
    }

    #[test]
    fn test_managed_identity_different_methods() {
        let key = [42u8; 32];
        let (pk_google, _) =
            derive_managed_identity_signing_keypair(&key, "oauth:google", "user-123").unwrap();
        let (pk_email, _) =
            derive_managed_identity_signing_keypair(&key, "email", "user@test.com").unwrap();
        assert_ne!(pk_google, pk_email);
    }
}
