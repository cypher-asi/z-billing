use std::sync::Arc;

use uuid::Uuid;
use zid_crypto::{
    canonicalize_recovery_message, sign_as_identity, IdentitySigningKey, SignaturePurpose,
};
use zid_policy::PolicyEngineImpl;
use zid_storage::EncryptedStorage;

use super::{check_timestamp, RECOVERY_MAX_SKEW_SECS};
use crate::errors::IdentityCoreError;
use crate::service::{test_support, IdentityCoreService};
use crate::traits::{mocks::MockEventPublisher, IdentityCore};
use crate::types::*;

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

fn signed_recovery(
    key: &IdentitySigningKey,
    identity_id: Uuid,
    purpose: SignaturePurpose,
    timestamp: u64,
) -> RecoveryRequest {
    let machine_key = test_support::machine_key(identity_id, Uuid::new_v4());
    let nonce: [u8; 32] = zid_crypto::generate_random_bytes();
    let message = canonicalize_recovery_message(
        &identity_id,
        &machine_key.machine_id,
        &machine_key.public_key,
        machine_key.capabilities.bits(),
        timestamp,
        &nonce,
    );
    RecoveryRequest {
        identity_id,
        signature: sign_as_identity(key, purpose, &message).unwrap(),
        machine_key,
        timestamp,
        nonce,
    }
}

fn recovery(key: &IdentitySigningKey, identity_id: Uuid) -> RecoveryRequest {
    signed_recovery(
        key,
        identity_id,
        SignaturePurpose::IdentityRecovery,
        current_timestamp(),
    )
}

#[tokio::test]
async fn recovery_keeps_the_identity_and_revokes_other_machines() {
    let service = service();
    let (identity_id, old_machine, key) = identity(&service).await;

    let request = recovery(&key, identity_id);
    let new_machine = service.recover_identity(request).await.unwrap();

    let identity = service.get_identity(identity_id).await.unwrap();
    assert_eq!(identity.identity_id, identity_id);
    assert!(service.get_machine_key(old_machine).await.unwrap().revoked);
    let active = service
        .list_machines(identity_id, identity_id)
        .await
        .unwrap();
    let ids: Vec<Uuid> = active.iter().map(|m| m.machine_id).collect();
    assert_eq!(ids, vec![new_machine]);
}

#[tokio::test]
async fn recovery_rejects_another_identitys_key() {
    let service = service();
    let (identity_id, _, _) = identity(&service).await;
    let (_, _, other_key) = identity(&service).await;

    let result = service
        .recover_identity(recovery(&other_key, identity_id))
        .await;
    assert!(matches!(
        result,
        Err(IdentityCoreError::InvalidAuthorizationSignature)
    ));
}

#[tokio::test]
async fn recovery_rejects_a_signature_made_for_another_purpose() {
    let service = service();
    let (identity_id, _, key) = identity(&service).await;
    let request = signed_recovery(
        &key,
        identity_id,
        SignaturePurpose::MachineEnrollment,
        current_timestamp(),
    );
    assert!(matches!(
        service.recover_identity(request).await,
        Err(IdentityCoreError::InvalidAuthorizationSignature)
    ));
}

#[tokio::test]
async fn recovery_rejects_a_tampered_machine_key() {
    let service = service();
    let (identity_id, _, key) = identity(&service).await;
    let mut request = recovery(&key, identity_id);
    request.machine_key.public_key =
        test_support::machine_key(identity_id, Uuid::new_v4()).public_key;
    assert!(matches!(
        service.recover_identity(request).await,
        Err(IdentityCoreError::InvalidAuthorizationSignature)
    ));
}

#[tokio::test]
async fn recovery_rejects_a_replayed_request() {
    let service = service();
    let (identity_id, _, key) = identity(&service).await;
    let request = recovery(&key, identity_id);
    service.recover_identity(request.clone()).await.unwrap();

    assert!(matches!(
        service.recover_identity(request).await,
        Err(IdentityCoreError::RecoveryRequestReplayed)
    ));
}

#[tokio::test]
async fn recovery_rejects_a_stale_request() {
    let service = service();
    let (identity_id, _, key) = identity(&service).await;
    let stale = current_timestamp() - RECOVERY_MAX_SKEW_SECS - 1;
    let request = signed_recovery(&key, identity_id, SignaturePurpose::IdentityRecovery, stale);
    assert!(matches!(
        service.recover_identity(request).await,
        Err(IdentityCoreError::RecoveryRequestExpired)
    ));
}

#[tokio::test]
async fn recovery_of_an_unknown_identity_fails() {
    let service = service();
    let (_, _, key) = identity(&service).await;
    assert!(matches!(
        service
            .recover_identity(recovery(&key, Uuid::new_v4()))
            .await,
        Err(IdentityCoreError::NotFound(_))
    ));
}

#[test]
fn timestamp_window_is_symmetric() {
    let now = 1_000_000;
    for (timestamp, ok) in [
        (now, true),
        (now - RECOVERY_MAX_SKEW_SECS, true),
        (now + RECOVERY_MAX_SKEW_SECS, true),
        (now - RECOVERY_MAX_SKEW_SECS - 1, false),
        (now + RECOVERY_MAX_SKEW_SECS + 1, false),
    ] {
        assert_eq!(check_timestamp(timestamp, now).is_ok(), ok, "{timestamp}");
    }
}
