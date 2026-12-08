//! Adding this device to an existing identity.
//!
//! Each new machine creates its own random device root and derives its
//! machine key from it; nothing comes from the identity's Neural Key. The
//! enrollment is authorized by the identity's signature over this machine's
//! public key, made on a machine that can rebuild the identity key (see
//! [`crate::service::machine::enroll`]). Until then the server does not know
//! this machine and login fails; afterwards the passphrase alone logs in.
//!
//! An enrolled device stores NO Neural Shards, so identity-key actions on it
//! (e.g. enrolling yet another machine) need three user shards.

use uuid::Uuid;
use zid_crypto::MachineEnrollmentRequest;

use crate::error::AppError;
use crate::infra::crypto_adapter;
use crate::service::key_shard;
use crate::state::StoredCredentials;

/// Make this device's root and machine key for `identity_id`, encrypt the
/// root under the passphrase, and build the request to hand to an existing
/// machine. Runs Argon2: call it off the UI thread.
pub fn prepare_device(
    identity_id: Uuid,
    device_name: &str,
    device_platform: &str,
    passphrase: &str,
) -> Result<(StoredCredentials, MachineEnrollmentRequest), AppError> {
    let machine_id = Uuid::new_v4();
    let device_root = crypto_adapter::new_neural_key()?;
    let machine = crypto_adapter::derive_machine(&device_root, &identity_id, &machine_id)?;
    let machine_public_key = crypto_adapter::machine_public_key(&machine);

    let request = MachineEnrollmentRequest {
        identity_id,
        machine_id,
        machine_public_key,
        capabilities: crypto_adapter::machine_capabilities().bits(),
        device_name: device_name.trim().to_string(),
        device_platform: device_platform.to_string(),
    };
    request
        .validate()
        .map_err(|e| AppError::InvalidInput(format!("Enrollment request: {e}")))?;

    let salt = crypto_adapter::generate_salt();
    let (encrypted_device_root, device_root_nonce) =
        key_shard::encrypt_device_root_for_storage(&device_root, passphrase, &salt, &identity_id)?;

    let credentials = StoredCredentials {
        kek_salt: salt.to_vec(),
        encrypted_device_root,
        device_root_nonce: device_root_nonce.to_vec(),
        shards: None,
        identity_id,
        machine_id,
        identity_signing_public_key: None,
        machine_public_key: hex::encode(&request.machine_public_key),
        device_name: request.device_name.clone(),
        device_platform: request.device_platform.clone(),
    };
    Ok((credentials, request))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepared_device_has_no_shards_and_unlocks_with_its_passphrase() {
        let identity_id = Uuid::new_v4();
        let (creds, request) =
            prepare_device(identity_id, " Laptop ", "linux", "join passphrase").unwrap();
        assert!(creds.shards.is_none());
        assert!(creds.identity_signing_public_key.is_none());
        assert_eq!(request.identity_id, identity_id);
        assert_eq!(request.machine_id, creds.machine_id);
        assert_eq!(request.device_name, "Laptop");

        let keypair = key_shard::unlock_machine_keypair(&creds, "join passphrase").unwrap();
        assert_eq!(
            crypto_adapter::machine_public_key(&keypair),
            request.machine_public_key
        );
        assert!(key_shard::unlock_machine_keypair(&creds, "wrong passphrase").is_err());
    }

    #[test]
    fn empty_device_name_is_rejected() {
        assert!(prepare_device(Uuid::new_v4(), "  ", "linux", "join passphrase").is_err());
    }
}
