//! Machine revocation is authorized by the caller's identity: any device of
//! an identity can revoke any machine of that identity, and nothing else.
//! Policy looks at the acting device, never at the device being removed.

use std::sync::Arc;

use uuid::Uuid;
use zid_crypto::{
    canonicalize_enrollment_message, sign_as_identity, IdentitySigningKey,
    MachineKeyCapabilities as Caps, SignaturePurpose,
};
use zid_policy::{capabilities, PolicyEngineImpl};
use zid_storage::EncryptedStorage;

use crate::errors::IdentityCoreError;
use crate::service::{test_support, IdentityCoreService};
use crate::traits::{mocks::MockEventPublisher, IdentityCore};

type Service =
    IdentityCoreService<PolicyEngineImpl<EncryptedStorage>, MockEventPublisher, EncryptedStorage>;

/// What zid-client, the web app and zid-prove enroll for a device.
const CLI_DEVICE: Caps = Caps::AUTHENTICATE.union(Caps::SIGN).union(Caps::ENCRYPT);

fn service() -> Service {
    let storage = Arc::new(EncryptedStorage::open_test().unwrap());
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    IdentityCoreService::new(policy, Arc::new(MockEventPublisher), storage)
}

/// Creates an identity; returns its ID, first machine ID and signing key.
async fn identity(service: &Service) -> (Uuid, Uuid, IdentitySigningKey) {
    let (request, key) = test_support::create_identity_request_with_key();
    let (identity_id, machine_id) = (request.identity_id, request.machine_key.machine_id);
    service.create_identity(request).await.unwrap();
    (identity_id, machine_id, key)
}

/// Enrolls a full device for the identity; returns its ID.
async fn enroll(service: &Service, identity_id: Uuid, key: &IdentitySigningKey) -> Uuid {
    enroll_with(service, identity_id, key, Caps::FULL_DEVICE).await
}

/// Enrolls a device with the given capabilities; returns its ID.
async fn enroll_with(
    service: &Service,
    identity_id: Uuid,
    key: &IdentitySigningKey,
    capabilities: Caps,
) -> Uuid {
    let machine = test_support::machine_key_with(identity_id, Uuid::new_v4(), capabilities);
    let message = canonicalize_enrollment_message(
        &machine.machine_id,
        &machine.namespace_id,
        &machine.public_key,
        machine.capabilities.bits(),
        machine.created_at,
    );
    let signature = sign_as_identity(key, SignaturePurpose::MachineEnrollment, &message).unwrap();
    service
        .enroll_machine_key(identity_id, machine, signature, ip(), agent())
        .await
        .unwrap()
}

/// Revokes `machine_id` for `requested_by`, acting from `acting`.
async fn revoke(
    service: &Service,
    machine_id: Uuid,
    requested_by: Uuid,
    acting: Uuid,
) -> Result<(), IdentityCoreError> {
    service
        .revoke_machine_key(
            machine_id,
            requested_by,
            acting,
            "lost".to_string(),
            ip(),
            agent(),
        )
        .await
}

async fn is_revoked(service: &Service, machine_id: Uuid) -> bool {
    service.get_machine_key(machine_id).await.unwrap().revoked
}

fn ip() -> String {
    "127.0.0.1".to_string()
}

fn agent() -> String {
    "test".to_string()
}

#[tokio::test]
async fn a_device_revokes_another_device_of_the_same_identity() {
    let service = service();
    let (identity_id, phone, key) = identity(&service).await;
    let laptop = enroll(&service, identity_id, &key).await;

    revoke(&service, phone, identity_id, laptop).await.unwrap();

    assert!(is_revoked(&service, phone).await);
    assert!(!is_revoked(&service, laptop).await);
}

#[tokio::test]
async fn a_device_revokes_itself() {
    let service = service();
    let (identity_id, machine_id, _) = identity(&service).await;

    revoke(&service, machine_id, identity_id, machine_id)
        .await
        .unwrap();

    assert!(is_revoked(&service, machine_id).await);
}

/// The reported bug: CLI and web devices lack MLS_MESSAGING (0x10), which
/// the policy mistook for a REVOKE bit, so they could not be removed.
#[tokio::test]
async fn the_owner_removes_a_cli_device_from_another_cli_device() {
    let service = service();
    let (identity_id, _, key) = identity(&service).await;
    let lost = enroll_with(&service, identity_id, &key, CLI_DEVICE).await;
    let acting = enroll_with(&service, identity_id, &key, CLI_DEVICE).await;

    revoke(&service, lost, identity_id, acting).await.unwrap();

    assert!(is_revoked(&service, lost).await);
}

/// A password or OAuth session acts from a virtual machine that can only
/// authenticate; that is enough to remove a device.
#[tokio::test]
async fn a_session_that_can_only_authenticate_removes_a_device() {
    let service = service();
    let (identity_id, phone, key) = identity(&service).await;
    let web = enroll_with(&service, identity_id, &key, Caps::AUTHENTICATE).await;

    revoke(&service, phone, identity_id, web).await.unwrap();

    assert!(is_revoked(&service, phone).await);
}

#[tokio::test]
async fn another_identitys_device_cannot_be_revoked() {
    let service = service();
    let (_, victim_machine, _) = identity(&service).await;
    let (attacker_id, attacker_machine, _) = identity(&service).await;

    let result = revoke(&service, victim_machine, attacker_id, attacker_machine).await;

    assert!(matches!(result, Err(IdentityCoreError::MachineNotFound(id)) if id == victim_machine));
    assert!(!is_revoked(&service, victim_machine).await);
}

#[tokio::test]
async fn another_identitys_cli_device_cannot_be_revoked() {
    let service = service();
    let (victim_id, _, victim_key) = identity(&service).await;
    let victim_cli = enroll_with(&service, victim_id, &victim_key, CLI_DEVICE).await;
    let (attacker_id, attacker_machine, _) = identity(&service).await;

    let result = revoke(&service, victim_cli, attacker_id, attacker_machine).await;

    assert!(matches!(result, Err(IdentityCoreError::MachineNotFound(_))));
    assert!(!is_revoked(&service, victim_cli).await);
}

#[tokio::test]
async fn the_requesting_machine_id_is_not_an_authority() {
    let service = service();
    let (_, victim_machine, _) = identity(&service).await;

    let result = revoke(&service, victim_machine, victim_machine, victim_machine).await;

    assert!(matches!(result, Err(IdentityCoreError::MachineNotFound(_))));
    assert!(!is_revoked(&service, victim_machine).await);
}

/// The acting device must belong to the requesting identity.
#[tokio::test]
async fn acting_from_another_identitys_machine_is_a_policy_refusal() {
    let service = service();
    let (owner_id, phone, _) = identity(&service).await;
    let (_, foreign_machine, _) = identity(&service).await;

    let result = revoke(&service, phone, owner_id, foreign_machine).await;

    assert!(matches!(result, Err(IdentityCoreError::PolicyDenied(_))));
    assert!(!is_revoked(&service, phone).await);
}

/// A revoked device cannot remove the others: a policy refusal, which the
/// API answers with 403, not an internal error.
#[tokio::test]
async fn a_revoked_device_cannot_remove_another_device() {
    let service = service();
    let (identity_id, phone, key) = identity(&service).await;
    let laptop = enroll_with(&service, identity_id, &key, CLI_DEVICE).await;
    revoke(&service, laptop, identity_id, phone).await.unwrap();

    let result = revoke(&service, phone, identity_id, laptop).await;

    assert!(
        matches!(&result, Err(IdentityCoreError::PolicyDenied(reason)) if reason.contains("revoked")),
        "{result:?}"
    );
    assert!(!is_revoked(&service, phone).await);
}

#[tokio::test]
async fn another_identity_cannot_tell_a_machine_is_already_revoked() {
    let service = service();
    let (owner_id, machine_id, _) = identity(&service).await;
    let (attacker_id, attacker_machine, _) = identity(&service).await;
    revoke(&service, machine_id, owner_id, machine_id)
        .await
        .unwrap();

    let result = revoke(&service, machine_id, attacker_id, attacker_machine).await;

    assert!(matches!(result, Err(IdentityCoreError::MachineNotFound(_))));
}

#[tokio::test]
async fn revoking_twice_reports_already_revoked_to_the_owner() {
    let service = service();
    let (identity_id, machine_id, key) = identity(&service).await;
    let laptop = enroll(&service, identity_id, &key).await;
    revoke(&service, machine_id, identity_id, laptop)
        .await
        .unwrap();

    let result = revoke(&service, machine_id, identity_id, laptop).await;

    assert!(matches!(result, Err(IdentityCoreError::AlreadyRevoked(_))));
}

/// The policy compares its capability bits with the ones stored on
/// machines, so they must be zid's bits exactly.
#[test]
fn policy_capability_bits_are_zids() {
    for (bit, name) in capabilities::NAMED {
        let zid = Caps::from_name(name).map(|caps| caps.bits());
        assert_eq!(zid, Some(bit), "{name}");
    }
    let all = capabilities::NAMED
        .iter()
        .fold(0, |all, (bit, _)| all | bit);
    assert_eq!(all, Caps::all().bits());
}
