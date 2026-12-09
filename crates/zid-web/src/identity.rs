//! Self-custody identity creation and recovery, done entirely in the browser.
//!
//! Mirrors zid-client (`commands/identity.rs`, `commands/recovery.rs`): the
//! Neural Key and a separate per-device root are generated here, the identity
//! key signs the first (or recovered) machine, and the Neural Key is split
//! 3-of-5. Two shards go into the encrypted vault, three are returned once
//! for the user to write down. Only public keys and signatures are put in the
//! request bodies sent to the server.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;
use zeroize::Zeroizing;
use zid_crypto::{
    canonicalize_identity_creation_message, canonicalize_recovery_message,
    derive_identity_signing_keypair, sign_as_identity, MachineKeyCapabilities, MachineKeyPair,
    NeuralKey, ShamirShare, SignaturePurpose,
};

use crate::error::{Result, WebError};
use crate::vault::{self, KdfParams, VaultMeta, VaultSecrets};

const SHARDS_TOTAL: usize = 5;
const SHARDS_THRESHOLD: usize = 3;

/// The device being set up, as named by the user.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceLabel {
    /// User-facing device name.
    pub device_name: String,
    /// Platform label (e.g. "web").
    pub device_platform: String,
}

impl DeviceLabel {
    pub(crate) fn validate(&self) -> Result<()> {
        for (what, value) in [
            ("Device name", &self.device_name),
            ("Platform", &self.device_platform),
        ] {
            let len = value.trim().chars().count();
            if len == 0 || len > 128 {
                return Err(WebError::InvalidInput(format!(
                    "{what} must be 1 to 128 characters"
                )));
            }
        }
        Ok(())
    }
}

/// A new self-custody identity, ready to register.
#[derive(Serialize)]
pub struct CreatedIdentity {
    /// Body of `POST /v1/identity`.
    pub request: Value,
    /// Encrypted vault JSON to keep on this device.
    pub vault: String,
    /// The three shards the user must keep; shown once.
    pub user_shards: Vec<String>,
    /// Identity ID.
    pub identity_id: Uuid,
    /// This device's machine ID.
    pub machine_id: Uuid,
    /// Fingerprint of this device's machine key.
    pub fingerprint: String,
}

/// The device's capabilities, as zid-client gives them.
pub(crate) fn device_capabilities() -> MachineKeyCapabilities {
    MachineKeyCapabilities::AUTHENTICATE
        | MachineKeyCapabilities::SIGN
        | MachineKeyCapabilities::ENCRYPT
}

/// Derive this device's machine key from its root.
pub(crate) fn device_machine_key(
    device_root: &NeuralKey,
    identity_id: &Uuid,
    machine_id: &Uuid,
) -> Result<MachineKeyPair> {
    Ok(zid_crypto::derive_machine_keypair(
        device_root,
        identity_id,
        machine_id,
        0,
        device_capabilities(),
    )?)
}

/// Create a new identity whose first machine is this browser.
pub fn create_identity(
    device: &DeviceLabel,
    namespace_name: &str,
    passphrase: &str,
    now: u64,
    kdf: KdfParams,
) -> Result<CreatedIdentity> {
    device.validate()?;
    vault::check_passphrase(passphrase)?;
    let neural_key = zid_crypto::generate_neural_key()?;
    let identity_id = Uuid::new_v4();
    let machine_id = Uuid::new_v4();
    let (identity_public_key, identity_key) =
        derive_identity_signing_keypair(&neural_key, &identity_id)?;
    let device_root = zid_crypto::generate_neural_key()?;
    let machine_key = device_machine_key(&device_root, &identity_id, &machine_id)?;
    let machine_public_key = machine_key.public_key().to_bytes();

    let message = canonicalize_identity_creation_message(
        &identity_id,
        &identity_public_key,
        &machine_id,
        &machine_public_key,
        now,
    );
    let signature = sign_as_identity(&identity_key, SignaturePurpose::IdentityCreation, &message)?;
    let request = json!({
        "identity_id": identity_id,
        "identity_signing_public_key": hex::encode(&identity_public_key),
        "authorization_signature": hex::encode(signature),
        "machine_key": machine_key_body(&machine_id, &machine_public_key, device),
        "namespace_name": namespace_name,
        "created_at": now,
    });
    let ids = (identity_id, machine_id);
    let (vault, user_shards) =
        split_and_seal(&neural_key, &device_root, ids, device, passphrase, kdf)?;
    Ok(CreatedIdentity {
        request,
        vault,
        user_shards,
        identity_id,
        machine_id,
        fingerprint: zid_crypto::machine_key_fingerprint(&machine_public_key),
    })
}

/// Recover `identity_id` onto this browser from 3 to 5 of the user's shards.
///
/// The server keeps the identity, enrolls this machine and revokes all
/// others. The returned identity carries a fresh 2+3 shard split.
pub fn recover_identity(
    identity_id: Uuid,
    shards: &[String],
    device: &DeviceLabel,
    passphrase: &str,
    now: u64,
    kdf: KdfParams,
) -> Result<CreatedIdentity> {
    device.validate()?;
    vault::check_passphrase(passphrase)?;
    let neural_key = neural_key_from_shards(&parse_shards(shards)?)?;
    let (_, identity_key) = derive_identity_signing_keypair(&neural_key, &identity_id)?;
    let machine_id = Uuid::new_v4();
    let device_root = zid_crypto::generate_neural_key()?;
    let machine_key = device_machine_key(&device_root, &identity_id, &machine_id)?;
    let machine_public_key = machine_key.public_key().to_bytes();

    let nonce = vault::random_bytes::<32>()?;
    let message = canonicalize_recovery_message(
        &identity_id,
        &machine_id,
        &machine_public_key,
        device_capabilities().bits(),
        now,
        &nonce,
    );
    let signature = sign_as_identity(&identity_key, SignaturePurpose::IdentityRecovery, &message)?;
    let request = json!({
        "identity_id": identity_id,
        "machine_key": machine_key_body(&machine_id, &machine_public_key, device),
        "timestamp": now,
        "nonce": hex::encode(nonce),
        "signature": hex::encode(signature),
    });
    let ids = (identity_id, machine_id);
    let (vault, user_shards) =
        split_and_seal(&neural_key, &device_root, ids, device, passphrase, kdf)?;
    Ok(CreatedIdentity {
        request,
        vault,
        user_shards,
        identity_id,
        machine_id,
        fingerprint: zid_crypto::machine_key_fingerprint(&machine_public_key),
    })
}

/// The `machine_key` object of creation and recovery requests.
pub(crate) fn machine_key_body(
    machine_id: &Uuid,
    public_key: &[u8],
    device: &DeviceLabel,
) -> Value {
    json!({
        "machine_id": machine_id,
        "public_key": hex::encode(public_key),
        "capabilities": device_capabilities().to_string_vec(),
        "device_name": device.device_name.trim(),
        "device_platform": device.device_platform.trim(),
    })
}

/// Split the Neural Key 3-of-5, seal two shards with the device root, and
/// return the vault JSON and the three user shards.
pub(crate) fn split_and_seal(
    neural_key: &NeuralKey,
    device_root: &NeuralKey,
    (identity_id, machine_id): (Uuid, Uuid),
    device: &DeviceLabel,
    passphrase: &str,
    kdf: KdfParams,
) -> Result<(String, Vec<String>)> {
    let shards = zid_crypto::shamir_split(neural_key.as_bytes(), SHARDS_TOTAL, SHARDS_THRESHOLD)
        .map_err(|e| WebError::Crypto(format!("Shamir split: {e}")))?;
    let hexes: Vec<Zeroizing<String>> = shards.iter().map(|s| s.to_hex()).collect();
    let secrets = VaultSecrets {
        device_root: hex::encode(device_root.as_bytes()),
        shards: hexes[..2].iter().map(|s| s.to_string()).collect(),
        commitment: Some(hex::encode(blake3::hash(neural_key.as_bytes()).as_bytes())),
    };
    let meta = VaultMeta {
        identity_id,
        machine_id,
        device_name: device.device_name.trim().to_string(),
        device_platform: device.device_platform.trim().to_string(),
        has_shards: true,
    };
    let vault = vault::seal(meta, &secrets, passphrase, kdf)?.to_json()?;
    Ok((vault, hexes[2..].iter().map(|s| s.to_string()).collect()))
}

/// Parse shards typed by the user (whitespace tolerated).
pub(crate) fn parse_shards(shards: &[String]) -> Result<Vec<ShamirShare>> {
    shards
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let cleaned: String = s.chars().filter(|c| !c.is_whitespace()).collect();
            ShamirShare::from_hex(&cleaned)
                .map_err(|_| WebError::Shards(format!("Recovery phrase {} is not valid", i + 1)))
        })
        .collect()
}

/// Rebuild the Neural Key from 3 to 5 shards.
pub(crate) fn neural_key_from_shards(shards: &[ShamirShare]) -> Result<NeuralKey> {
    if !(SHARDS_THRESHOLD..=SHARDS_TOTAL).contains(&shards.len()) {
        return Err(WebError::Shards(format!(
            "Enter {SHARDS_THRESHOLD} to {SHARDS_TOTAL} recovery phrases"
        )));
    }
    let bytes = zid_crypto::shamir_combine(shards)
        .map_err(|_| WebError::Shards("These recovery phrases do not fit together".into()))?;
    Ok(NeuralKey::from_bytes(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{tests::TEST_KDF, Vault};

    fn device() -> DeviceLabel {
        DeviceLabel {
            device_name: "Browser".into(),
            device_platform: "web".into(),
        }
    }

    #[test]
    fn created_identity_signature_verifies_like_the_server() {
        let created = create_identity(
            &device(),
            "Personal",
            "passphrase1",
            1_700_000_000,
            TEST_KDF,
        )
        .unwrap();
        let req = &created.request;
        let isk = hex::decode(req["identity_signing_public_key"].as_str().unwrap()).unwrap();
        let mpk = hex::decode(req["machine_key"]["public_key"].as_str().unwrap()).unwrap();
        let message = canonicalize_identity_creation_message(
            &created.identity_id,
            &isk,
            &created.machine_id,
            &mpk,
            1_700_000_000,
        );
        let sig = hex::decode(req["authorization_signature"].as_str().unwrap()).unwrap();
        zid_crypto::verify_identity_signature(
            &isk,
            SignaturePurpose::IdentityCreation,
            &message,
            &sig,
        )
        .unwrap();
        assert_eq!(created.user_shards.len(), 3);
        assert_eq!(
            req["machine_key"]["capabilities"],
            json!(["AUTHENTICATE", "SIGN", "ENCRYPT"])
        );
    }

    #[test]
    fn user_shards_recover_the_same_identity_key() {
        let created = create_identity(&device(), "Personal", "passphrase1", 1, TEST_KDF).unwrap();
        let isk = created.request["identity_signing_public_key"]
            .as_str()
            .unwrap()
            .to_string();
        let recovered = recover_identity(
            created.identity_id,
            &created.user_shards,
            &device(),
            "passphrase2",
            2,
            TEST_KDF,
        )
        .unwrap();
        let req = &recovered.request;
        let mpk = hex::decode(req["machine_key"]["public_key"].as_str().unwrap()).unwrap();
        let nonce: [u8; 32] = hex::decode(req["nonce"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let message = canonicalize_recovery_message(
            &created.identity_id,
            &recovered.machine_id,
            &mpk,
            device_capabilities().bits(),
            2,
            &nonce,
        );
        let sig = hex::decode(req["signature"].as_str().unwrap()).unwrap();
        let isk = hex::decode(isk).unwrap();
        zid_crypto::verify_identity_signature(
            &isk,
            SignaturePurpose::IdentityRecovery,
            &message,
            &sig,
        )
        .unwrap();
        let vault = Vault::from_json(&recovered.vault).unwrap();
        assert!(vault.meta.has_shards);
    }

    #[test]
    fn too_few_shards_are_refused() {
        let created = create_identity(&device(), "Personal", "passphrase1", 1, TEST_KDF).unwrap();
        let err = recover_identity(
            created.identity_id,
            &created.user_shards[..2],
            &device(),
            "passphrase2",
            2,
            TEST_KDF,
        );
        assert!(matches!(err, Err(WebError::Shards(_))));
    }

    #[test]
    fn empty_device_name_is_refused() {
        let label = DeviceLabel {
            device_name: " ".into(),
            device_platform: "web".into(),
        };
        assert!(create_identity(&label, "Personal", "passphrase1", 1, TEST_KDF).is_err());
    }
}
