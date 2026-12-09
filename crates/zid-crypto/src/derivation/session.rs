//! Session-related key derivations (JWT).

use crate::{constants::*, errors::*};
use zeroize::Zeroizing;

use super::hkdf_derive_32;

/// Derive the JWT signing key seed of `key_epoch` from the token-signing key.
///
/// Formula: jwt_signing_seed = HKDF(token_signing_key, DOMAIN_JWT_SIGNING || key_epoch).
/// `token_signing_key` is the server's token-signing purpose key, itself
/// derived from the service master key; the master is never passed here.
pub fn derive_jwt_signing_seed(
    token_signing_key: &[u8; 32],
    key_epoch: u64,
) -> Result<Zeroizing<[u8; 32]>> {
    // Build info: "cypher:auth:jwt:v1" || key_epoch
    let mut info = Vec::with_capacity(DOMAIN_JWT_SIGNING.len() + 8);
    info.extend_from_slice(DOMAIN_JWT_SIGNING.as_bytes());
    info.extend_from_slice(&key_epoch.to_be_bytes());

    let seed = hkdf_derive_32(token_signing_key, &info)?;
    Ok(Zeroizing::new(seed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_derive_jwt_signing_seed() {
        let service_master_key = [42u8; 32];
        let key_epoch = 1u64;

        let seed = derive_jwt_signing_seed(&service_master_key, key_epoch).unwrap();
        assert_eq!(seed.len(), 32);
    }

    #[test]
    fn test_jwt_seed_different_epochs() {
        let service_master_key = [42u8; 32];

        let seed1 = derive_jwt_signing_seed(&service_master_key, 1).unwrap();
        let seed2 = derive_jwt_signing_seed(&service_master_key, 2).unwrap();

        assert_ne!(*seed1, *seed2);
    }
}
