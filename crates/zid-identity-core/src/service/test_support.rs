//! Test fixtures: identities and machines with real zid keys.

use uuid::Uuid;
use zid_crypto::{
    canonicalize_identity_creation_message, derive_identity_signing_keypair,
    derive_machine_keypair, generate_neural_key, sign_as_identity, IdentitySigningKey,
    MachineKeyCapabilities, MachineKeyPair, SignaturePurpose,
};

use crate::types::{current_timestamp, CreateIdentityRequest, MachineKey};

/// A machine record with a freshly derived machine public key.
pub(crate) fn machine_key(identity_id: Uuid, machine_id: Uuid) -> MachineKey {
    machine_key_with(identity_id, machine_id, MachineKeyCapabilities::FULL_DEVICE)
}

/// Like [`machine_key`], with the given capabilities.
pub(crate) fn machine_key_with(
    identity_id: Uuid,
    machine_id: Uuid,
    capabilities: MachineKeyCapabilities,
) -> MachineKey {
    machine_key_and_pair(identity_id, machine_id, capabilities).0
}

/// A machine record and the key pair that signs for it.
pub(crate) fn machine_key_and_pair(
    identity_id: Uuid,
    machine_id: Uuid,
    capabilities: MachineKeyCapabilities,
) -> (MachineKey, MachineKeyPair) {
    let device_root = generate_neural_key().unwrap();
    let keypair =
        derive_machine_keypair(&device_root, &identity_id, &machine_id, 0, capabilities).unwrap();
    let record = MachineKey {
        machine_id,
        identity_id,
        namespace_id: identity_id,
        public_key: keypair.public_key().to_bytes(),
        capabilities,
        epoch: 0,
        created_at: current_timestamp(),
        expires_at: None,
        last_used_at: None,
        device_name: "test-device".to_string(),
        device_platform: "test".to_string(),
        revoked: false,
        revoked_at: None,
    };
    (record, keypair)
}

/// A correctly signed request creating a new identity with one machine.
pub(crate) fn create_identity_request() -> CreateIdentityRequest {
    create_identity_request_with_key().0
}

/// Like [`create_identity_request`], also returning the identity signing key.
pub(crate) fn create_identity_request_with_key() -> (CreateIdentityRequest, IdentitySigningKey) {
    create_identity_request_for(Uuid::new_v4(), Uuid::new_v4())
}

/// A correctly signed request, under a fresh identity key, creating
/// `identity_id` with machine `machine_id`; also returns the key.
pub(crate) fn create_identity_request_for(
    identity_id: Uuid,
    machine_id: Uuid,
) -> (CreateIdentityRequest, IdentitySigningKey) {
    let neural_key = generate_neural_key().unwrap();
    let (identity_signing_public_key, identity_signing_key) =
        derive_identity_signing_keypair(&neural_key, &identity_id).unwrap();
    let machine_key = machine_key(identity_id, machine_id);
    // The request's timestamp is what the server checks the signature against.
    let created_at = machine_key.created_at;

    let message = canonicalize_identity_creation_message(
        &identity_id,
        &identity_signing_public_key,
        &machine_key.machine_id,
        &machine_key.public_key,
        created_at,
    );
    let authorization_signature = sign_as_identity(
        &identity_signing_key,
        SignaturePurpose::IdentityCreation,
        &message,
    )
    .unwrap();

    let request = CreateIdentityRequest {
        identity_id,
        identity_signing_public_key,
        machine_key,
        authorization_signature,
        namespace_name: Some("test-namespace".to_string()),
        created_at,
    };
    (request, identity_signing_key)
}
