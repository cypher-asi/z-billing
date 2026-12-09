//! Machine revocation is authorized by the caller's identity: any device of
//! an identity can revoke any machine of that identity, and nothing else.

use std::sync::Arc;

use uuid::Uuid;
use zid_crypto::{
    canonicalize_enrollment_message, sign_as_identity, IdentitySigningKey, SignaturePurpose,
};
use zid_policy::PolicyEngineImpl;
use zid_storage::EncryptedStorage;

use crate::errors::IdentityCoreError;
use crate::service::{test_support, IdentityCoreService};
use crate::traits::{mocks::MockEventPublisher, IdentityCore};

type Service =
    IdentityCoreService<PolicyEngineImpl<EncryptedStorage>, MockEventPublisher, EncryptedStorage>;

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

/// Enrolls a second machine for the identity; returns its ID.
async fn enroll(service: &Service, identity_id: Uuid, key: &IdentitySigningKey) -> Uuid {
    let machine = test_support::machine_key(identity_id, Uuid::new_v4());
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

async fn revoke(
    service: &Service,
    machine_id: Uuid,
    requested_by: Uuid,
) -> Result<(), IdentityCoreError> {
    service
        .revoke_machine_key(machine_id, requested_by, "lost".to_string(), ip(), agent())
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

    revoke(&service, phone, identity_id).await.unwrap();

    assert!(is_revoked(&service, phone).await);
    assert!(!is_revoked(&service, laptop).await);
}

#[tokio::test]
async fn a_device_revokes_itself() {
    let service = service();
    let (identity_id, machine_id, _) = identity(&service).await;

    revoke(&service, machine_id, identity_id).await.unwrap();

    assert!(is_revoked(&service, machine_id).await);
}

#[tokio::test]
async fn another_identitys_device_cannot_be_revoked() {
    let service = service();
    let (_, victim_machine, _) = identity(&service).await;
    let (attacker_id, _, _) = identity(&service).await;

    let result = revoke(&service, victim_machine, attacker_id).await;

    assert!(matches!(result, Err(IdentityCoreError::MachineNotFound(id)) if id == victim_machine));
    assert!(!is_revoked(&service, victim_machine).await);
}

#[tokio::test]
async fn the_requesting_machine_id_is_not_an_authority() {
    let service = service();
    let (_, victim_machine, _) = identity(&service).await;

    let result = revoke(&service, victim_machine, victim_machine).await;

    assert!(matches!(result, Err(IdentityCoreError::MachineNotFound(_))));
    assert!(!is_revoked(&service, victim_machine).await);
}

#[tokio::test]
async fn another_identity_cannot_tell_a_machine_is_already_revoked() {
    let service = service();
    let (owner_id, machine_id, _) = identity(&service).await;
    let (attacker_id, _, _) = identity(&service).await;
    revoke(&service, machine_id, owner_id).await.unwrap();

    let result = revoke(&service, machine_id, attacker_id).await;

    assert!(matches!(result, Err(IdentityCoreError::MachineNotFound(_))));
}

#[tokio::test]
async fn revoking_twice_reports_already_revoked_to_the_owner() {
    let service = service();
    let (identity_id, machine_id, _) = identity(&service).await;
    revoke(&service, machine_id, identity_id).await.unwrap();

    let result = revoke(&service, machine_id, identity_id).await;

    assert!(matches!(result, Err(IdentityCoreError::AlreadyRevoked(_))));
}
