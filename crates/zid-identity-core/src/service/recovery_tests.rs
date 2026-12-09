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

/// Runs copies of one request at once, spread round-robin over `services`,
/// and returns their results.
async fn race_copies(
    services: &[Arc<Service>],
    request: &RecoveryRequest,
    copies: usize,
) -> Vec<Result<Uuid, IdentityCoreError>> {
    let attempts: Vec<_> = (0..copies)
        .map(|i| {
            let service = Arc::clone(&services[i % services.len()]);
            let request = request.clone();
            tokio::spawn(async move { service.recover_identity(request).await })
        })
        .collect();
    let mut results = Vec::with_capacity(copies);
    for attempt in attempts {
        results.push(attempt.await.unwrap());
    }
    results
}

/// Exactly one copy enrolled the machine; every other one saw a replay.
fn assert_one_winner(results: &[Result<Uuid, IdentityCoreError>], machine_id: Uuid) {
    let winners: Vec<Uuid> = results
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .copied()
        .collect();
    assert_eq!(winners, vec![machine_id]);
    for result in results.iter().filter(|r| r.is_err()) {
        assert!(
            matches!(result, Err(IdentityCoreError::RecoveryRequestReplayed)),
            "{result:?}"
        );
    }
}

async fn postgres_service(url: &str) -> Arc<Service> {
    let config = zid_storage::testing::test_config(url);
    let cipher = zid_storage::testing::test_cipher();
    let storage = Arc::new(EncryptedStorage::postgres(&config, cipher).await.unwrap());
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    Arc::new(IdentityCoreService::new(
        policy,
        Arc::new(MockEventPublisher),
        storage,
    ))
}

#[tokio::test]
async fn concurrent_copies_of_a_request_have_one_winner() {
    let service = Arc::new(service());
    let (identity_id, _, key) = identity(&service).await;
    let request = recovery(&key, identity_id);

    let results = race_copies(&[service], &request, 8).await;
    assert_one_winner(&results, request.machine_key.machine_id);
}

/// Two service instances with their own connection pools stand in for two
/// server processes sharing one Postgres database.
#[tokio::test]
async fn concurrent_copies_across_instances_have_one_winner() {
    let url = zid_storage::testing::fresh_database_url().await.unwrap();
    let first = postgres_service(&url).await;
    let second = postgres_service(&url).await;
    let (identity_id, old_machine, key) = identity(&first).await;
    let request = recovery(&key, identity_id);
    let machine_id = request.machine_key.machine_id;

    let results = race_copies(&[first, Arc::clone(&second)], &request, 16).await;
    assert_one_winner(&results, machine_id);

    assert!(second.get_machine_key(old_machine).await.unwrap().revoked);
    let active = second
        .list_machines(identity_id, identity_id)
        .await
        .unwrap();
    let ids: Vec<Uuid> = active.iter().map(|m| m.machine_id).collect();
    assert_eq!(ids, vec![machine_id]);
}
