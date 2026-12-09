//! A new device asking to join an existing identity.
//!
//! As in zid-client's `request-enrollment`: the device makes its own root and
//! machine key, seals the root (no shards) under its passphrase and produces
//! a token for a signed-in device to authorize.

use serde::Serialize;
use uuid::Uuid;
use zid_crypto::MachineEnrollmentRequest;

use crate::error::{Result, WebError};
use crate::identity::{device_capabilities, device_machine_key, DeviceLabel};
use crate::vault::{self, KdfParams, VaultMeta, VaultSecrets};

/// What the new device keeps and shows.
#[derive(Serialize)]
pub struct PreparedEnrollment {
    /// Token to paste on a signed-in device.
    pub token: String,
    /// Encrypted vault JSON to keep on this device.
    pub vault: String,
    /// This device's machine ID.
    pub machine_id: Uuid,
    /// Fingerprint both devices show.
    pub fingerprint: String,
}

/// Prepare this browser to join `identity_id`.
pub fn prepare_enrollment(
    identity_id: Uuid,
    device: &DeviceLabel,
    passphrase: &str,
    kdf: KdfParams,
) -> Result<PreparedEnrollment> {
    device.validate()?;
    vault::check_passphrase(passphrase)?;
    let machine_id = Uuid::new_v4();
    let device_root = zid_crypto::generate_neural_key()?;
    let machine_key = device_machine_key(&device_root, &identity_id, &machine_id)?;
    let request = MachineEnrollmentRequest {
        identity_id,
        machine_id,
        machine_public_key: machine_key.public_key().to_bytes(),
        capabilities: device_capabilities().bits(),
        device_name: device.device_name.trim().to_string(),
        device_platform: device.device_platform.trim().to_string(),
    };
    request
        .validate()
        .map_err(|e| WebError::InvalidInput(e.to_string()))?;
    let secrets = VaultSecrets {
        device_root: hex::encode(device_root.as_bytes()),
        shards: Vec::new(),
        commitment: None,
    };
    let meta = VaultMeta {
        identity_id,
        machine_id,
        device_name: request.device_name.clone(),
        device_platform: request.device_platform.clone(),
        has_shards: false,
    };
    Ok(PreparedEnrollment {
        token: request.to_token()?,
        vault: vault::seal(meta, &secrets, passphrase, kdf)?.to_json()?,
        machine_id,
        fingerprint: request.fingerprint(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{inspect_enrollment_token, Device};
    use crate::identity::create_identity;
    use crate::vault::tests::TEST_KDF;
    use zid_crypto::{canonicalize_enrollment_message, SignaturePurpose};

    fn label(name: &str) -> DeviceLabel {
        DeviceLabel {
            device_name: name.into(),
            device_platform: "web".into(),
        }
    }

    #[test]
    fn signed_in_device_authorizes_a_new_device() {
        let created = create_identity(&label("A"), "Personal", "passphrase1", 1, TEST_KDF).unwrap();
        let prepared =
            prepare_enrollment(created.identity_id, &label("B"), "passphrase2", TEST_KDF).unwrap();
        let summary = inspect_enrollment_token(&prepared.token).unwrap();
        assert_eq!(summary.fingerprint, prepared.fingerprint);

        let device = Device::unlock(&created.vault, "passphrase1").unwrap();
        let body = device
            .authorize_enrollment(&prepared.token, &created.user_shards[..1], 5)
            .unwrap();
        let isk = hex::decode(
            created.request["identity_signing_public_key"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let mpk = hex::decode(body["public_key"].as_str().unwrap()).unwrap();
        let message = canonicalize_enrollment_message(
            &prepared.machine_id,
            &created.identity_id,
            &mpk,
            device_capabilities().bits(),
            5,
        );
        let sig = hex::decode(body["authorization_signature"].as_str().unwrap()).unwrap();
        zid_crypto::verify_identity_signature(
            &isk,
            SignaturePurpose::MachineEnrollment,
            &message,
            &sig,
        )
        .unwrap();

        let new_device = Device::unlock(&prepared.vault, "passphrase2").unwrap();
        assert_eq!(new_device.fingerprint(), prepared.fingerprint);
    }

    #[test]
    fn shard_of_another_identity_is_refused() {
        let a = create_identity(&label("A"), "Personal", "passphrase1", 1, TEST_KDF).unwrap();
        let b = create_identity(&label("B"), "Personal", "passphrase1", 1, TEST_KDF).unwrap();
        let prepared =
            prepare_enrollment(a.identity_id, &label("C"), "passphrase2", TEST_KDF).unwrap();
        let device = Device::unlock(&a.vault, "passphrase1").unwrap();
        assert!(device
            .authorize_enrollment(&prepared.token, &b.user_shards[..1], 5)
            .is_err());
    }

    #[test]
    fn token_for_another_identity_is_refused() {
        let a = create_identity(&label("A"), "Personal", "passphrase1", 1, TEST_KDF).unwrap();
        let prepared =
            prepare_enrollment(Uuid::new_v4(), &label("C"), "passphrase2", TEST_KDF).unwrap();
        let device = Device::unlock(&a.vault, "passphrase1").unwrap();
        assert!(device
            .authorize_enrollment(&prepared.token, &a.user_shards[..1], 5)
            .is_err());
    }
}
