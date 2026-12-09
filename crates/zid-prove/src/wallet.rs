//! A throwaway EVM wallet (secp256k1) that signs like `personal_sign`.

use anyhow::{anyhow, Result};
use k256::ecdsa::SigningKey;
use sha3::{Digest, Keccak256};

pub struct Wallet {
    key: SigningKey,
    /// Lowercase 0x address.
    pub address: String,
}

impl Wallet {
    pub fn generate() -> Self {
        let key = SigningKey::random(&mut rand::rngs::OsRng);
        let point = key.verifying_key().to_encoded_point(false);
        // Address: last 20 bytes of keccak256 over the 64-byte public key.
        let hash = keccak256(&point.as_bytes()[1..]);
        let address = format!("0x{}", hex::encode(&hash[12..]));
        Self { key, address }
    }

    /// EIP-191 signature of `message` as 65 hex bytes (r || s || v).
    pub fn sign(&self, message: &str) -> Result<String> {
        let prefixed = format!("\x19Ethereum Signed Message:\n{}{}", message.len(), message);
        let digest = keccak256(prefixed.as_bytes());
        let (signature, recovery_id) = self
            .key
            .sign_prehash_recoverable(&digest)
            .map_err(|e| anyhow!("wallet signing: {e}"))?;
        let mut bytes = signature.to_bytes().to_vec();
        bytes.push(27 + recovery_id.to_byte());
        Ok(hex::encode(bytes))
    }
}

fn keccak256(data: &[u8]) -> [u8; 32] {
    Keccak256::digest(data).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};

    fn wallet_from_secret_one() -> Wallet {
        let mut secret = [0u8; 32];
        secret[31] = 1;
        let key = SigningKey::from_slice(&secret).unwrap();
        let point = key.verifying_key().to_encoded_point(false);
        let address = format!(
            "0x{}",
            hex::encode(&keccak256(&point.as_bytes()[1..])[12..])
        );
        Wallet { key, address }
    }

    #[test]
    fn address_matches_the_known_vector_for_secret_one() {
        assert_eq!(
            wallet_from_secret_one().address,
            "0x7e5f4552091a69125d5dfcb7b8c2659029395bdf"
        );
    }

    #[test]
    fn signature_recovers_the_signing_key() {
        let wallet = Wallet::generate();
        let bytes = hex::decode(wallet.sign("Sign in to zid").unwrap()).unwrap();
        assert_eq!(bytes.len(), 65);
        let prefixed = "\x19Ethereum Signed Message:\n14Sign in to zid";
        let digest = keccak256(prefixed.as_bytes());
        let signature = Signature::from_slice(&bytes[..64]).unwrap();
        let recovery_id = RecoveryId::from_byte(bytes[64] - 27).unwrap();
        let recovered =
            VerifyingKey::recover_from_prehash(&digest, &signature, recovery_id).unwrap();
        assert_eq!(&recovered, wallet.key.verifying_key());
    }
}
