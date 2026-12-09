//! Client-side key material for a self-custody identity.
//!
//! Everything here happens on the client, as a real zauth client does it:
//! the Neural Key (root secret) is generated locally, the ML-DSA-87 identity
//! signing key is derived from it, and each machine gets its own random root
//! from which its ML-DSA-87 + ML-KEM-1024 machine key is derived. The server
//! only ever receives public keys and signatures.

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use uuid::Uuid;
use zid_crypto::{
    blake3_hash, canonicalize_challenge, canonicalize_enrollment_message,
    canonicalize_identity_creation_message, canonicalize_upgrade_message,
    derive_identity_signing_keypair, derive_machine_keypair, generate_neural_key, shamir_combine,
    shamir_split, sign_as_identity, sign_as_machine, Challenge, IdentitySigningKey,
    MachineKeyCapabilities, MachineKeyPair, NeuralKey, SignaturePurpose,
};

/// Capabilities the proof's machines are created with (same as zid-client).
pub fn machine_capabilities() -> MachineKeyCapabilities {
    MachineKeyCapabilities::AUTHENTICATE
        | MachineKeyCapabilities::SIGN
        | MachineKeyCapabilities::ENCRYPT
}

/// One machine (device) of an identity.
pub struct Machine {
    pub machine_id: Uuid,
    pub keypair: MachineKeyPair,
    pub device_name: String,
}

impl Machine {
    /// A new machine with its own random device root.
    pub fn generate(identity_id: &Uuid, device_name: &str) -> Result<Self> {
        let device_root = generate_neural_key().context("generating device root")?;
        let machine_id = Uuid::new_v4();
        let keypair = derive_machine_keypair(
            &device_root,
            identity_id,
            &machine_id,
            0,
            machine_capabilities(),
        )
        .context("deriving machine key")?;
        Ok(Self {
            machine_id,
            keypair,
            device_name: device_name.to_string(),
        })
    }

    pub fn public_key(&self) -> Vec<u8> {
        self.keypair.public_key().to_bytes()
    }

    /// The `machine_key` object of identity creation and recovery bodies.
    pub fn to_json(&self) -> Value {
        json!({
            "machine_id": self.machine_id,
            "public_key": hex::encode(self.public_key()),
            "capabilities": machine_capabilities().to_string_vec(),
            "device_name": self.device_name,
            "device_platform": "zauth-proof",
        })
    }

    /// Sign the base64 challenge of `GET /v1/auth/challenge`.
    pub fn sign_challenge(&self, challenge_b64: &str) -> Result<String> {
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(challenge_b64)
            .context("challenge is not base64")?;
        let challenge: Challenge =
            serde_json::from_slice(&bytes).context("challenge is not a zid Challenge")?;
        let message = canonicalize_challenge(&challenge);
        let signature =
            sign_as_machine(&self.keypair, SignaturePurpose::MachineChallenge, &message)?;
        Ok(hex::encode(signature))
    }
}

/// A self-custody identity: Neural Key, identity key and first machine.
pub struct SelfCustody {
    pub identity_id: Uuid,
    pub neural_key: NeuralKey,
    pub identity_key: IdentitySigningKey,
    pub identity_public_key: Vec<u8>,
    pub machine: Machine,
}

impl SelfCustody {
    /// Generate all keys for a new identity, entirely client-side.
    pub fn generate(device_name: &str) -> Result<Self> {
        Self::for_identity(Uuid::new_v4(), device_name)
    }

    /// Keys for the existing `identity_id`, as a managed identity's upgrade
    /// to self-custody generates them.
    pub fn for_identity(identity_id: Uuid, device_name: &str) -> Result<Self> {
        let neural_key = generate_neural_key().context("generating Neural Key")?;
        let (identity_public_key, identity_key) =
            derive_identity_signing_keypair(&neural_key, &identity_id)
                .context("deriving identity signing key")?;
        let machine = Machine::generate(&identity_id, device_name)?;
        Ok(Self {
            identity_id,
            neural_key,
            identity_key,
            identity_public_key,
            machine,
        })
    }

    /// Body of `POST /v1/identity`, signed by the identity key at `created_at`.
    pub fn creation_body(&self, namespace_name: &str, created_at: u64) -> Result<Value> {
        let message = canonicalize_identity_creation_message(
            &self.identity_id,
            &self.identity_public_key,
            &self.machine.machine_id,
            &self.machine.public_key(),
            created_at,
        );
        let signature = sign_as_identity(
            &self.identity_key,
            SignaturePurpose::IdentityCreation,
            &message,
        )?;
        Ok(json!({
            "identity_id": self.identity_id,
            "identity_signing_public_key": hex::encode(&self.identity_public_key),
            "authorization_signature": hex::encode(signature),
            "machine_key": self.machine.to_json(),
            "namespace_name": namespace_name,
            "created_at": created_at,
        }))
    }

    /// Body of `POST /v1/machines/enroll` for `machine`, signed by the identity key.
    pub fn enrollment_body(&self, machine: &Machine, created_at: u64) -> Result<Value> {
        let message = canonicalize_enrollment_message(
            &machine.machine_id,
            &self.identity_id,
            &machine.public_key(),
            machine_capabilities().bits(),
            created_at,
        );
        let signature = sign_as_identity(
            &self.identity_key,
            SignaturePurpose::MachineEnrollment,
            &message,
        )?;
        Ok(json!({
            "machine_id": machine.machine_id,
            "namespace_id": self.identity_id,
            "public_key": hex::encode(machine.public_key()),
            "capabilities": machine_capabilities().to_string_vec(),
            "device_name": machine.device_name,
            "device_platform": "zauth-proof",
            "authorization_signature": hex::encode(signature),
            "created_at": created_at,
        }))
    }

    /// Body of `POST /v1/identity/upgrade`: the new identity key signs the
    /// upgrade and enrolls the first machine at `created_at`.
    pub fn upgrade_body(&self, created_at: u64) -> Result<Value> {
        let commitment = blake3_hash(self.neural_key.as_bytes());
        let message =
            canonicalize_upgrade_message(&self.identity_id, &self.identity_public_key, &commitment);
        let signature = sign_as_identity(
            &self.identity_key,
            SignaturePurpose::IdentityUpgrade,
            &message,
        )?;
        let enrollment = self.enrollment_body(&self.machine, created_at)?;
        Ok(json!({
            "new_isk_public": hex::encode(&self.identity_public_key),
            "commitment": hex::encode(commitment),
            "new_isk_signature": hex::encode(signature),
            "machine_key": self.machine.to_json(),
            "machine_authorization_signature": enrollment["authorization_signature"],
            "created_at": created_at,
        }))
    }

    /// Split the Neural Key 3-of-5 and rebuild the identity key from 3 shards,
    /// as recovery on a new device does. Returns the rebuilt key.
    pub fn rebuild_from_shards(&self) -> Result<IdentitySigningKey> {
        let shards = shamir_split(self.neural_key.as_bytes(), 5, 3)
            .map_err(|e| anyhow!("splitting Neural Key: {e:?}"))?;
        let bytes =
            shamir_combine(&shards[2..5]).map_err(|e| anyhow!("combining shards: {e:?}"))?;
        let rebuilt = NeuralKey::from_bytes(&bytes);
        let (public_key, identity_key) =
            derive_identity_signing_keypair(&rebuilt, &self.identity_id)?;
        if public_key != self.identity_public_key {
            return Err(anyhow!("3 of 5 shards rebuilt a different identity key"));
        }
        Ok(identity_key)
    }
}

/// Current Unix time in seconds.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zid_crypto::verify_identity_signature;

    #[test]
    fn creation_body_carries_a_valid_identity_signature() {
        let keys = SelfCustody::generate("test").unwrap();
        let body = keys.creation_body("ns", 1_700_000_000).unwrap();
        let message = canonicalize_identity_creation_message(
            &keys.identity_id,
            &keys.identity_public_key,
            &keys.machine.machine_id,
            &keys.machine.public_key(),
            1_700_000_000,
        );
        let signature = hex::decode(body["authorization_signature"].as_str().unwrap()).unwrap();
        verify_identity_signature(
            &keys.identity_public_key,
            SignaturePurpose::IdentityCreation,
            &message,
            &signature,
        )
        .unwrap();
    }

    #[test]
    fn three_shards_rebuild_the_identity_key() {
        let keys = SelfCustody::generate("test").unwrap();
        let rebuilt = keys.rebuild_from_shards().unwrap();
        assert_eq!(rebuilt.verifying_key().to_bytes(), keys.identity_public_key);
    }
}
