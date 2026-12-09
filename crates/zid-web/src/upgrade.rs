//! Managed-to-self-custody upgrade, keys made entirely in the browser.
//!
//! Mirrors zid-prove's `SelfCustody::upgrade_body` and the checks of
//! zid-identity-core's `service/upgrade.rs`: a new Neural Key is generated
//! for the existing `identity_id`, its identity signing key (ISK) signs the
//! upgrade message and enrolls this browser as the first self-custody
//! machine. The server adds the managed key's handover signature itself.
//!
//! The Neural Key is split 3-of-5 exactly as at sign-up: two shards go into
//! the encrypted vault, three are returned once for the user to save before
//! the request is sent. Only public keys and signatures go into the body.

use serde_json::json;
use uuid::Uuid;
use zid_crypto::{
    canonicalize_enrollment_message, canonicalize_upgrade_message, derive_identity_signing_keypair,
    sign_as_identity, SignaturePurpose,
};

use crate::error::Result;
use crate::identity::{
    device_capabilities, device_machine_key, machine_key_body, split_and_seal, CreatedIdentity,
    DeviceLabel,
};
use crate::vault::{self, KdfParams};

/// New keys for the managed `identity_id` and the body of
/// `POST /v1/identity/upgrade`, signed at `now` (Unix seconds).
pub fn upgrade_identity(
    identity_id: Uuid,
    device: &DeviceLabel,
    passphrase: &str,
    now: u64,
    kdf: KdfParams,
) -> Result<CreatedIdentity> {
    device.validate()?;
    vault::check_passphrase(passphrase)?;
    let neural_key = zid_crypto::generate_neural_key()?;
    let (identity_public_key, identity_key) =
        derive_identity_signing_keypair(&neural_key, &identity_id)?;
    let commitment: [u8; 32] = *blake3::hash(neural_key.as_bytes()).as_bytes();
    let upgrade_message =
        canonicalize_upgrade_message(&identity_id, &identity_public_key, &commitment);
    let upgrade_signature = sign_as_identity(
        &identity_key,
        SignaturePurpose::IdentityUpgrade,
        &upgrade_message,
    )?;

    let machine_id = Uuid::new_v4();
    let device_root = zid_crypto::generate_neural_key()?;
    let machine_key = device_machine_key(&device_root, &identity_id, &machine_id)?;
    let machine_public_key = machine_key.public_key().to_bytes();
    // The server enrolls the machine in the personal namespace, whose ID is
    // the identity ID, with `created_at` as its creation time.
    let enrollment_message = canonicalize_enrollment_message(
        &machine_id,
        &identity_id,
        &machine_public_key,
        device_capabilities().bits(),
        now,
    );
    let enrollment_signature = sign_as_identity(
        &identity_key,
        SignaturePurpose::MachineEnrollment,
        &enrollment_message,
    )?;

    let request = json!({
        "new_isk_public": hex::encode(&identity_public_key),
        "commitment": hex::encode(commitment),
        "new_isk_signature": hex::encode(upgrade_signature),
        "machine_key": machine_key_body(&machine_id, &machine_public_key, device),
        "machine_authorization_signature": hex::encode(enrollment_signature),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::Device;
    use crate::identity::{neural_key_from_shards, parse_shards};
    use crate::vault::tests::TEST_KDF;
    use serde_json::Value;
    use zid_crypto::verify_identity_signature;

    const NOW: u64 = 1_765_000_000;

    fn device() -> DeviceLabel {
        DeviceLabel {
            device_name: "Upgrade browser".into(),
            device_platform: "web".into(),
        }
    }

    fn bytes(request: &Value, field: &str) -> Vec<u8> {
        hex::decode(request[field].as_str().unwrap()).unwrap()
    }

    fn upgraded() -> (Uuid, CreatedIdentity) {
        let identity_id = Uuid::new_v4();
        let upgrade =
            upgrade_identity(identity_id, &device(), "passphrase1", NOW, TEST_KDF).unwrap();
        (identity_id, upgrade)
    }

    #[test]
    fn upgrade_signature_verifies_like_the_server() {
        let (identity_id, upgrade) = upgraded();
        let req = &upgrade.request;
        let isk = bytes(req, "new_isk_public");
        let commitment: [u8; 32] = bytes(req, "commitment").try_into().unwrap();
        let message = canonicalize_upgrade_message(&identity_id, &isk, &commitment);
        verify_identity_signature(
            &isk,
            SignaturePurpose::IdentityUpgrade,
            &message,
            &bytes(req, "new_isk_signature"),
        )
        .unwrap();
        assert_eq!(req["created_at"], json!(NOW));
    }

    #[test]
    fn machine_enrollment_verifies_like_the_server() {
        let (identity_id, upgrade) = upgraded();
        let req = &upgrade.request;
        let machine = &req["machine_key"];
        assert_eq!(machine["machine_id"], json!(upgrade.machine_id));
        assert_eq!(
            machine["capabilities"],
            json!(["AUTHENTICATE", "SIGN", "ENCRYPT"])
        );
        assert_eq!(machine["device_name"], "Upgrade browser");
        let mpk = hex::decode(machine["public_key"].as_str().unwrap()).unwrap();
        let message = canonicalize_enrollment_message(
            &upgrade.machine_id,
            &identity_id,
            &mpk,
            device_capabilities().bits(),
            NOW,
        );
        verify_identity_signature(
            &bytes(req, "new_isk_public"),
            SignaturePurpose::MachineEnrollment,
            &message,
            &bytes(req, "machine_authorization_signature"),
        )
        .unwrap();
    }

    #[test]
    fn user_shards_rebuild_the_committed_neural_key() {
        let (identity_id, upgrade) = upgraded();
        assert_eq!(upgrade.user_shards.len(), 3);
        let neural_key =
            neural_key_from_shards(&parse_shards(&upgrade.user_shards).unwrap()).unwrap();
        let commitment = blake3::hash(neural_key.as_bytes());
        assert_eq!(
            hex::encode(commitment.as_bytes()),
            upgrade.request["commitment"]
        );
        let (public_key, _) = derive_identity_signing_keypair(&neural_key, &identity_id).unwrap();
        assert_eq!(hex::encode(public_key), upgrade.request["new_isk_public"]);
    }

    #[test]
    fn vault_unlocks_as_the_new_machine() {
        let (identity_id, upgrade) = upgraded();
        let unlocked = Device::unlock(&upgrade.vault, "passphrase1").unwrap();
        assert_eq!(unlocked.meta().identity_id, identity_id);
        assert_eq!(unlocked.meta().machine_id, upgrade.machine_id);
        assert!(unlocked.meta().has_shards);
        assert_eq!(unlocked.fingerprint(), upgrade.fingerprint);
    }

    #[test]
    fn short_passphrase_is_refused() {
        let err = upgrade_identity(Uuid::new_v4(), &device(), "short", NOW, TEST_KDF);
        assert!(err.is_err());
    }
}
