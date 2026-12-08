//! Machine enrollment requests and identity recovery proofs.
//!
//! # Enrollment
//!
//! A new machine creates its own random device root and derives its machine
//! key from it, so no machine key ever comes from the identity's Neural Key.
//! The new machine hands a [`MachineEnrollmentRequest`] (public data only) to
//! a machine that can rebuild the identity key; that machine signs the new
//! machine's public key ([`SignaturePurpose::MachineEnrollment`]) and enrolls
//! it. The new machine then logs in with its passphrase alone.
//!
//! The request travels as a single-line token (`zidenroll1.` followed by
//! base64url JSON) so it can be copied or saved to a file. Both sides show
//! [`MachineEnrollmentRequest::fingerprint`] so the user can check that the
//! key being signed is the one the new machine made.
//!
//! # Recovery
//!
//! Recovery needs no session: the client rebuilds the identity key from its
//! shards and signs a [`RecoveryProof`] over the new machine's public key,
//! with a timestamp and a random nonce against replay
//! ([`SignaturePurpose::IdentityRecovery`]).

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zid::{IdentitySigningKey, MachineKeyCapabilities};

use crate::contexts::{decode_machine_public_key, sign_as_identity, SignaturePurpose};
use crate::errors::{CryptoError, Result};
use crate::messages::{canonicalize_enrollment_message, canonicalize_recovery_message};
use crate::utils::{
    base64_url_decode, base64_url_encode, current_timestamp, generate_random_bytes,
};

/// Prefix of an encoded enrollment request token.
pub const ENROLLMENT_TOKEN_PREFIX: &str = "zidenroll1.";

/// Longest device name or platform accepted in a request.
const MAX_DEVICE_FIELD_LEN: usize = 128;

/// Longest token accepted; a machine public key is about 4.2 KB.
const MAX_TOKEN_LEN: usize = 16 * 1024;

/// What a new machine asks an identity to enroll. Holds no secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineEnrollmentRequest {
    /// Identity the machine joins.
    pub identity_id: Uuid,
    /// The new machine's ID, chosen by the new machine.
    pub machine_id: Uuid,
    /// Encoded zid machine public key, derived from the new machine's root.
    #[serde(with = "hex_bytes")]
    pub machine_public_key: Vec<u8>,
    /// Capability bits the machine key was derived with.
    pub capabilities: u32,
    /// Human-readable device name.
    pub device_name: String,
    /// Device platform (e.g. "linux").
    pub device_platform: String,
}

impl MachineEnrollmentRequest {
    /// Encode as a single-line token.
    pub fn to_token(&self) -> Result<String> {
        let json = serde_json::to_vec(self)
            .map_err(|e| CryptoError::SerializationError(format!("enrollment request: {e}")))?;
        Ok(format!(
            "{ENROLLMENT_TOKEN_PREFIX}{}",
            base64_url_encode(&json)
        ))
    }

    /// Decode and validate a token made by [`Self::to_token`].
    pub fn from_token(token: &str) -> Result<Self> {
        let token = token.trim();
        if token.len() > MAX_TOKEN_LEN {
            return Err(CryptoError::InvalidInput(
                "enrollment request token is too long".into(),
            ));
        }
        let body = token
            .strip_prefix(ENROLLMENT_TOKEN_PREFIX)
            .ok_or_else(|| CryptoError::InvalidInput("not an enrollment request token".into()))?;
        let json = base64_url_decode(body)
            .map_err(|e| CryptoError::InvalidInput(format!("enrollment request encoding: {e}")))?;
        let request: Self = serde_json::from_slice(&json)
            .map_err(|e| CryptoError::DeserializationError(format!("enrollment request: {e}")))?;
        request.validate()?;
        Ok(request)
    }

    /// Check the public key, capabilities and device fields.
    pub fn validate(&self) -> Result<()> {
        decode_machine_public_key(&self.machine_public_key)?;
        self.machine_capabilities()?;
        validate_device_field("device name", &self.device_name)?;
        validate_device_field("device platform", &self.device_platform)
    }

    /// The capability flags of the request.
    pub fn machine_capabilities(&self) -> Result<MachineKeyCapabilities> {
        MachineKeyCapabilities::from_bits(self.capabilities).ok_or_else(|| {
            CryptoError::InvalidInput(format!(
                "unknown machine capability bits {:#x}",
                self.capabilities
            ))
        })
    }

    /// Short fingerprint of the machine public key, for the user to compare
    /// on both machines (e.g. `1a2b-3c4d-5e6f-7a8b`).
    pub fn fingerprint(&self) -> String {
        machine_key_fingerprint(&self.machine_public_key)
    }

    /// Sign the enrollment with the identity key; returns the signature and
    /// the timestamp it covers (sent as `created_at`).
    ///
    /// The enrollment goes into the identity's personal namespace, whose ID
    /// is the identity ID.
    pub fn authorize(&self, identity_key: &IdentitySigningKey) -> Result<(Vec<u8>, u64)> {
        let created_at = current_timestamp();
        let message = canonicalize_enrollment_message(
            &self.machine_id,
            &self.identity_id,
            &self.machine_public_key,
            self.capabilities,
            created_at,
        );
        let signature =
            sign_as_identity(identity_key, SignaturePurpose::MachineEnrollment, &message)?;
        Ok((signature, created_at))
    }
}

/// Short, human-comparable fingerprint of an encoded machine public key.
pub fn machine_key_fingerprint(machine_public_key: &[u8]) -> String {
    let hash = blake3::hash(machine_public_key);
    hash.as_bytes()[..8]
        .chunks(2)
        .map(hex::encode)
        .collect::<Vec<_>>()
        .join("-")
}

fn validate_device_field(what: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() || value.chars().count() > MAX_DEVICE_FIELD_LEN {
        return Err(CryptoError::InvalidInput(format!(
            "{what} must be 1 to {MAX_DEVICE_FIELD_LEN} characters"
        )));
    }
    Ok(())
}

/// An identity-key signature authorizing recovery onto a new machine.
#[derive(Debug, Clone)]
pub struct RecoveryProof {
    /// Unix time the proof was made; the server accepts it for a few minutes.
    pub timestamp: u64,
    /// Random nonce; the server accepts each nonce once.
    pub nonce: [u8; 32],
    /// Identity signature over [`canonicalize_recovery_message`].
    pub signature: Vec<u8>,
}

/// Sign a recovery of `identity_id` onto a new machine.
pub fn sign_recovery(
    identity_key: &IdentitySigningKey,
    identity_id: &Uuid,
    machine_id: &Uuid,
    machine_public_key: &[u8],
    capabilities: MachineKeyCapabilities,
) -> Result<RecoveryProof> {
    let timestamp = current_timestamp();
    let nonce: [u8; 32] = generate_random_bytes();
    let message = canonicalize_recovery_message(
        identity_id,
        machine_id,
        machine_public_key,
        capabilities.bits(),
        timestamp,
        &nonce,
    );
    let signature = sign_as_identity(identity_key, SignaturePurpose::IdentityRecovery, &message)?;
    Ok(RecoveryProof {
        timestamp,
        nonce,
        signature,
    })
}

mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(deserializer)?;
        hex::decode(s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contexts::verify_identity_signature;
    use zid::{IdentityId, MachineId, NeuralKey};

    fn request() -> MachineEnrollmentRequest {
        let (identity_id, machine_id) = (Uuid::new_v4(), Uuid::new_v4());
        let caps = MachineKeyCapabilities::FULL_DEVICE;
        let keypair = zid::derive_machine_keypair(
            &NeuralKey::from_bytes(&[3u8; 32]),
            IdentityId::from(*identity_id.as_bytes()),
            MachineId::from(*machine_id.as_bytes()),
            0,
            caps,
        )
        .unwrap();
        MachineEnrollmentRequest {
            identity_id,
            machine_id,
            machine_public_key: keypair.public_key().to_bytes(),
            capabilities: caps.bits(),
            device_name: "Work Laptop".into(),
            device_platform: "linux".into(),
        }
    }

    fn identity_key(identity_id: &Uuid) -> IdentitySigningKey {
        zid::derive_identity_signing_key(
            &NeuralKey::from_bytes(&[9u8; 32]),
            IdentityId::from(*identity_id.as_bytes()),
        )
        .unwrap()
    }

    #[test]
    fn token_round_trips() {
        let request = request();
        let token = request.to_token().unwrap();
        assert!(token.starts_with(ENROLLMENT_TOKEN_PREFIX));
        let parsed = MachineEnrollmentRequest::from_token(&format!("  {token}\n")).unwrap();
        assert_eq!(parsed, request);
        assert_eq!(parsed.fingerprint(), request.fingerprint());
    }

    #[test]
    fn invalid_tokens_are_rejected() {
        let mut bad_key = request();
        bad_key.machine_public_key.truncate(100);
        let mut bad_caps = request();
        bad_caps.capabilities = 0x8000_0000;
        let mut empty_name = request();
        empty_name.device_name = " ".into();

        let cases = [
            "not-a-token".to_string(),
            format!("{ENROLLMENT_TOKEN_PREFIX}!!!"),
            format!("{ENROLLMENT_TOKEN_PREFIX}{}", base64_url_encode(b"{}")),
            bad_key.to_token().unwrap(),
            bad_caps.to_token().unwrap(),
            empty_name.to_token().unwrap(),
            format!("{ENROLLMENT_TOKEN_PREFIX}{}", "A".repeat(MAX_TOKEN_LEN)),
        ];
        for token in cases {
            assert!(MachineEnrollmentRequest::from_token(&token).is_err());
        }
    }

    #[test]
    fn authorization_verifies_as_enrollment_of_this_machine() {
        let request = request();
        let key = identity_key(&request.identity_id);
        let (signature, created_at) = request.authorize(&key).unwrap();
        let message = canonicalize_enrollment_message(
            &request.machine_id,
            &request.identity_id,
            &request.machine_public_key,
            request.capabilities,
            created_at,
        );
        let vk = key.verifying_key().to_bytes();
        assert!(verify_identity_signature(
            &vk,
            SignaturePurpose::MachineEnrollment,
            &message,
            &signature
        )
        .is_ok());
    }

    #[test]
    fn recovery_proof_verifies_only_as_recovery() {
        let request = request();
        let key = identity_key(&request.identity_id);
        let caps = request.machine_capabilities().unwrap();
        let proof = sign_recovery(
            &key,
            &request.identity_id,
            &request.machine_id,
            &request.machine_public_key,
            caps,
        )
        .unwrap();
        let message = canonicalize_recovery_message(
            &request.identity_id,
            &request.machine_id,
            &request.machine_public_key,
            caps.bits(),
            proof.timestamp,
            &proof.nonce,
        );
        let vk = key.verifying_key().to_bytes();
        let verify = |purpose| verify_identity_signature(&vk, purpose, &message, &proof.signature);
        assert!(verify(SignaturePurpose::IdentityRecovery).is_ok());
        assert!(verify(SignaturePurpose::MachineEnrollment).is_err());
    }

    #[test]
    fn fingerprint_is_short_and_grouped() {
        let fingerprint = machine_key_fingerprint(&[1, 2, 3]);
        assert_eq!(fingerprint.len(), 19);
        assert_eq!(fingerprint.matches('-').count(), 3);
    }
}
