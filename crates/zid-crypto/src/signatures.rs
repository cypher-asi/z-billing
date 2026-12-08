//! Challenges, canonical signed messages and external wallet (Ed25519) signatures.

use crate::{constants::*, errors::*};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Challenge for authentication
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Challenge {
    /// Unique challenge ID
    pub challenge_id: Uuid,
    /// Machine ID or entity ID this challenge is for
    pub entity_id: Uuid,
    /// Entity type (machine, wallet, email)
    pub entity_type: EntityType,
    /// Purpose of the challenge
    pub purpose: String,
    /// Audience (service URL)
    pub aud: String,
    /// Issued at timestamp
    pub iat: u64,
    /// Expiry timestamp
    pub exp: u64,
    /// Random nonce
    pub nonce: [u8; 32],
    /// Whether challenge has been used (replay protection)
    pub used: bool,
}

/// Entity type for challenges
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[repr(u8)]
pub enum EntityType {
    /// Machine key authentication
    Machine = 0x01,
    /// Wallet signature authentication
    Wallet = 0x02,
    /// Email + password authentication
    Email = 0x03,
}

impl Challenge {
    /// Create a new challenge for machine authentication
    pub fn new_for_machine(machine_id: Uuid) -> Self {
        let timestamp = crate::current_timestamp();
        let mut nonce = [0u8; CHALLENGE_NONCE_SIZE];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut nonce);

        Self {
            challenge_id: Uuid::new_v4(),
            entity_id: machine_id,
            entity_type: EntityType::Machine,
            purpose: "authentication".to_string(),
            aud: "cypher".to_string(),
            iat: timestamp,
            exp: timestamp + CHALLENGE_EXPIRY_SECONDS,
            nonce,
            used: false,
        }
    }

    /// Create a new challenge for wallet authentication
    ///
    /// For wallets, the entity_id is derived from the wallet address hash.
    pub fn new_for_wallet(wallet_address: &str) -> Self {
        let timestamp = crate::current_timestamp();
        let mut nonce = [0u8; CHALLENGE_NONCE_SIZE];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut nonce);

        // Derive a UUID from wallet address for entity_id
        let address_hash = crate::hashing::blake3_hash(wallet_address.as_bytes());
        let mut uuid_bytes = [0u8; 16];
        uuid_bytes.copy_from_slice(&address_hash[..16]);
        let entity_id = Uuid::from_bytes(uuid_bytes);

        Self {
            challenge_id: Uuid::new_v4(),
            entity_id,
            entity_type: EntityType::Wallet,
            purpose: "wallet_auth".to_string(),
            aud: "cypher".to_string(),
            iat: timestamp,
            exp: timestamp + CHALLENGE_EXPIRY_SECONDS,
            nonce,
            used: false,
        }
    }

    /// Create a new challenge for email authentication
    pub fn new_for_email(email: &str) -> Self {
        let timestamp = crate::current_timestamp();
        let mut nonce = [0u8; CHALLENGE_NONCE_SIZE];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut nonce);

        // Derive a UUID from email for entity_id
        let email_hash = crate::hashing::blake3_hash(email.as_bytes());
        let mut uuid_bytes = [0u8; 16];
        uuid_bytes.copy_from_slice(&email_hash[..16]);
        let entity_id = Uuid::from_bytes(uuid_bytes);

        Self {
            challenge_id: Uuid::new_v4(),
            entity_id,
            entity_type: EntityType::Email,
            purpose: "email_auth".to_string(),
            aud: "cypher".to_string(),
            iat: timestamp,
            exp: timestamp + CHALLENGE_EXPIRY_SECONDS,
            nonce,
            used: false,
        }
    }

    /// Get the challenge ID
    pub fn id(&self) -> Uuid {
        self.challenge_id
    }

    /// Check if challenge is expired
    pub fn is_expired(&self) -> bool {
        crate::current_timestamp() > self.exp
    }
}

/// Verify an Ed25519 signature
///
/// # Arguments
///
/// * `public_key` - The Ed25519 public key (32 bytes)
/// * `message` - The message that was signed
/// * `signature` - The signature to verify (64 bytes)
///
/// # Returns
///
/// `Ok(())` if signature is valid, `Err` otherwise
pub fn verify_ed25519_signature(
    public_key: &[u8; ED25519_PUBLIC_KEY_SIZE],
    message: &[u8],
    signature: &[u8; ED25519_SIGNATURE_SIZE],
) -> Result<()> {
    let verifying_key = VerifyingKey::from_bytes(public_key)
        .map_err(|e| CryptoError::Ed25519Error(e.to_string()))?;

    let sig = Signature::from_bytes(signature);

    verifying_key
        .verify(message, &sig)
        .map_err(|_| CryptoError::SignatureVerificationFailed)
}

/// Canonicalize challenge into binary format for signing
///
/// Binary layout (130 bytes total):
/// - version: u8 (1 byte)
/// - challenge_id: UUID (16 bytes)
/// - entity_id: UUID (16 bytes)
/// - entity_type: u8 (1 byte)
/// - purpose: [u8; 16] padded (16 bytes)
/// - aud: [u8; 32] padded (32 bytes)
/// - iat: u64 big-endian (8 bytes)
/// - exp: u64 big-endian (8 bytes)
/// - nonce: [u8; 32] (32 bytes)
pub fn canonicalize_challenge(challenge: &Challenge) -> [u8; 130] {
    let mut message = [0u8; 130];

    // Version
    message[0] = 0x01;

    // Challenge ID
    message[1..17].copy_from_slice(challenge.challenge_id.as_bytes());

    // Entity ID
    message[17..33].copy_from_slice(challenge.entity_id.as_bytes());

    // Entity type
    message[33] = challenge.entity_type as u8;

    // Purpose (padded to 16 bytes)
    let purpose_bytes = challenge.purpose.as_bytes();
    let purpose_len = purpose_bytes.len().min(16);
    message[34..(34 + purpose_len)].copy_from_slice(&purpose_bytes[..purpose_len]);

    // Audience (padded to 32 bytes)
    let aud_bytes = challenge.aud.as_bytes();
    let aud_len = aud_bytes.len().min(32);
    message[50..(50 + aud_len)].copy_from_slice(&aud_bytes[..aud_len]);

    // IAT (issued at)
    message[82..90].copy_from_slice(&challenge.iat.to_be_bytes());

    // EXP (expiry)
    message[90..98].copy_from_slice(&challenge.exp.to_be_bytes());

    // Nonce
    message[98..130].copy_from_slice(&challenge.nonce);

    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_verify_ed25519_signature() {
        let seed = [42u8; 32];
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
        let verifying_key = signing_key.verifying_key();
        let message = b"test message";

        use ed25519_dalek::Signer;
        let signature = signing_key.sign(message);
        let pk_bytes = verifying_key.to_bytes();
        let sig_bytes = signature.to_bytes();

        assert!(verify_ed25519_signature(&pk_bytes, message, &sig_bytes).is_ok());
    }

    #[test]
    fn test_verify_invalid_signature() {
        let seed = [42u8; 32];
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
        let verifying_key = signing_key.verifying_key();
        let message = b"test message";
        let pk_bytes = verifying_key.to_bytes();

        let wrong_signature = [0u8; ED25519_SIGNATURE_SIZE];
        assert!(verify_ed25519_signature(&pk_bytes, message, &wrong_signature).is_err());
    }

    #[test]
    fn test_verify_wrong_message() {
        let seed = [42u8; 32];
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
        let verifying_key = signing_key.verifying_key();
        let message = b"original message";
        let wrong_message = b"tampered message";

        use ed25519_dalek::Signer;
        let signature = signing_key.sign(message);
        let pk_bytes = verifying_key.to_bytes();
        let sig_bytes = signature.to_bytes();

        assert!(verify_ed25519_signature(&pk_bytes, wrong_message, &sig_bytes).is_err());
    }
}
