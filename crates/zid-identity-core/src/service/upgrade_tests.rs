use std::sync::Arc;

use uuid::Uuid;
use zid_crypto::{
    canonicalize_enrollment_message, canonicalize_upgrade_message, derive_identity_signing_keypair,
    generate_neural_key, sign_as_identity, verify_identity_signature, IdentitySigningKey,
    MachineKeyCapabilities, SignaturePurpose,
};
use zid_policy::PolicyEngineImpl;
use zid_storage::{
    EncryptedStorage, Storage, CF_IDENTITIES, CF_IDENTITY_UPGRADES, CF_MACHINE_KEYS,
    CF_MANAGED_IDENTITY_KEYS,
};

use super::*;
use crate::managed_keys::{ManagedIdentityKey, ManagedKeyring};
use crate::service::{test_support, CreateManagedIdentityRequest};
use crate::traits::mocks::MockEventPublisher;

type Service =
    IdentityCoreService<PolicyEngineImpl<EncryptedStorage>, MockEventPublisher, EncryptedStorage>;

fn service() -> (Service, Arc<EncryptedStorage>) {
    let storage = Arc::new(EncryptedStorage::open_test().unwrap());
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    let service = IdentityCoreService::new(policy, Arc::new(MockEventPublisher), storage.clone())
        .with_managed_keys(ManagedKeyring::new(1, [0x5a; 32]));
    (service, storage)
}

async fn managed_identity(service: &Service, storage: &EncryptedStorage) -> Identity {
    let request = CreateManagedIdentityRequest {
        method_type: "email".to_string(),
        namespace_name: None,
    };
    let mut batch = storage.batch();
    let staged = service
        .stage_managed_identity(request, batch.as_mut())
        .unwrap();
    batch.commit().await.unwrap();
    staged.identity
}

/// A correctly signed upgrade of `identity_id`, signed in just now, and the
/// new identity signing key.
fn upgrade_request(identity_id: Uuid) -> (UpgradeIdentityRequest, IdentitySigningKey) {
    let neural_key = generate_neural_key().unwrap();
    let (public_key, key) = derive_identity_signing_keypair(&neural_key, &identity_id).unwrap();
    let commitment = zid_crypto::blake3_hash(neural_key.as_bytes());
    let message = canonicalize_upgrade_message(&identity_id, &public_key, &commitment);
    let new_key_signature =
        sign_as_identity(&key, SignaturePurpose::IdentityUpgrade, &message).unwrap();
    let machine_key = test_support::machine_key(identity_id, Uuid::new_v4());
    let machine_authorization_signature = sign_machine(&key, &machine_key);
    let request = UpgradeIdentityRequest {
        identity_id,
        new_identity_signing_public_key: public_key,
        neural_key_commitment: commitment,
        new_key_signature,
        machine_key,
        machine_authorization_signature,
        authenticated_at: current_timestamp(),
    };
    (request, key)
}

fn sign_machine(key: &IdentitySigningKey, machine: &MachineKey) -> Vec<u8> {
    let message = canonicalize_enrollment_message(
        &machine.machine_id,
        &machine.namespace_id,
        &machine.public_key,
        machine.capabilities.bits(),
        machine.created_at,
    );
    sign_as_identity(key, SignaturePurpose::MachineEnrollment, &message).unwrap()
}

async fn managed_key_record(storage: &EncryptedStorage, id: Uuid) -> Option<ManagedIdentityKey> {
    storage.get(CF_MANAGED_IDENTITY_KEYS, &id).await.unwrap()
}

/// The identity is still managed with its key, and nothing was enrolled.
async fn assert_untouched(service: &Service, storage: &EncryptedStorage, before: &Identity) {
    let id = before.identity_id;
    let identity = service.get_identity_internal(id).await.unwrap();
    assert_eq!(identity.tier, IdentityTier::Managed);
    assert_eq!(
        identity.identity_signing_public_key,
        before.identity_signing_public_key
    );
    assert!(managed_key_record(storage, id).await.is_some());
    assert!(service.managed_signing_key(id).await.is_ok());
    let record: Option<IdentityUpgradeRecord> =
        storage.get(CF_IDENTITY_UPGRADES, &id).await.unwrap();
    assert!(record.is_none());
}

#[tokio::test]
async fn upgrade_hands_the_identity_to_the_new_key() {
    let (service, storage) = service();
    let before = managed_identity(&service, &storage).await;
    let id = before.identity_id;
    let (request, _) = upgrade_request(id);
    let machine_id = request.machine_key.machine_id;
    let new_key = request.new_identity_signing_public_key.clone();

    let response = service.upgrade_identity(request).await.unwrap();

    let identity = service.get_identity_internal(id).await.unwrap();
    assert_eq!(identity.tier, IdentityTier::SelfSovereign);
    assert_eq!(identity.identity_signing_public_key, new_key);
    assert!(identity.neural_key_commitment.is_some());
    let machine: Option<MachineKey> = storage.get(CF_MACHINE_KEYS, &machine_id).await.unwrap();
    assert_eq!(machine.map(|m| m.identity_id), Some(id));
    let record: IdentityUpgradeRecord = storage
        .get(CF_IDENTITY_UPGRADES, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        record.previous_public_key,
        before.identity_signing_public_key
    );
    let message = canonicalize_upgrade_message(&id, &new_key, &record.neural_key_commitment);
    verify_identity_signature(
        &before.identity_signing_public_key,
        SignaturePurpose::IdentityUpgrade,
        &message,
        &response.record.handover_signature,
    )
    .unwrap();
}

#[tokio::test]
async fn managed_key_is_gone_after_the_upgrade() {
    let (service, storage) = service();
    let id = managed_identity(&service, &storage).await.identity_id;
    service
        .upgrade_identity(upgrade_request(id).0)
        .await
        .unwrap();

    assert!(managed_key_record(&storage, id).await.is_none());
    assert!(service.managed_signing_key(id).await.is_err());
    let report = service.migrate_managed_identity_keys().await.unwrap();
    assert_eq!(report.managed_identities, 0);
    assert!(managed_key_record(&storage, id).await.is_none());
}

#[tokio::test]
async fn stale_sign_in_is_refused_and_writes_nothing() {
    let (service, storage) = service();
    let before = managed_identity(&service, &storage).await;
    let (mut request, _) = upgrade_request(before.identity_id);
    request.authenticated_at = current_timestamp() - REAUTH_MAX_AGE_SECS - 1;

    let result = service.upgrade_identity(request).await;

    assert!(matches!(
        result,
        Err(IdentityCoreError::ReauthenticationRequired { max_age_secs }) if max_age_secs == REAUTH_MAX_AGE_SECS
    ));
    assert_untouched(&service, &storage, &before).await;
}

#[tokio::test]
async fn second_upgrade_is_refused() {
    let (service, storage) = service();
    let id = managed_identity(&service, &storage).await.identity_id;
    service
        .upgrade_identity(upgrade_request(id).0)
        .await
        .unwrap();
    let upgraded = service.get_identity_internal(id).await.unwrap();

    let result = service.upgrade_identity(upgrade_request(id).0).await;

    assert!(matches!(result, Err(IdentityCoreError::AlreadySelfSovereign(i)) if i == id));
    let identity = service.get_identity_internal(id).await.unwrap();
    assert_eq!(
        identity.identity_signing_public_key,
        upgraded.identity_signing_public_key
    );
}

#[tokio::test]
async fn created_self_sovereign_identity_cannot_upgrade() {
    let (service, _) = service();
    let created = service
        .create_identity_internal(test_support::create_identity_request())
        .await
        .unwrap();
    let id = created.identity_id;
    let result = service.upgrade_identity(upgrade_request(id).0).await;
    assert!(matches!(
        result,
        Err(IdentityCoreError::AlreadySelfSovereign(_))
    ));
}

#[tokio::test]
async fn bad_signatures_and_machines_are_refused() {
    let (service, storage) = service();
    let before = managed_identity(&service, &storage).await;
    let id = before.identity_id;
    let other_key = upgrade_request(id).1;
    let mut cases: Vec<UpgradeIdentityRequest> = Vec::new();

    let (mut forged, _) = upgrade_request(id);
    forged.new_key_signature = upgrade_request(id).0.new_key_signature;
    cases.push(forged);
    let (mut machine_by_other, _) = upgrade_request(id);
    machine_by_other.machine_authorization_signature =
        sign_machine(&other_key, &machine_by_other.machine_key);
    cases.push(machine_by_other);
    let (mut no_login, key) = upgrade_request(id);
    no_login.machine_key = test_support::machine_key_with(
        id,
        Uuid::new_v4(),
        MachineKeyCapabilities::SIGN | MachineKeyCapabilities::ENCRYPT,
    );
    no_login.machine_authorization_signature = sign_machine(&key, &no_login.machine_key);
    cases.push(no_login);
    let (mut foreign_machine, key) = upgrade_request(id);
    foreign_machine.machine_key = test_support::machine_key(Uuid::new_v4(), Uuid::new_v4());
    foreign_machine.machine_authorization_signature =
        sign_machine(&key, &foreign_machine.machine_key);
    cases.push(foreign_machine);

    for request in cases {
        assert!(service.upgrade_identity(request).await.is_err());
    }
    assert_untouched(&service, &storage, &before).await;
}

#[test]
fn freshness_window_is_enforced_both_ways() {
    let now = 1_000_000;
    let cases = [
        (now, true),
        (now - REAUTH_MAX_AGE_SECS, true),
        (now - REAUTH_MAX_AGE_SECS - 1, false),
        (0, false),
        (now + MAX_CLOCK_SKEW_SECS, true),
        (now + MAX_CLOCK_SKEW_SECS + 1, false),
    ];
    for (authenticated_at, fresh) in cases {
        let result = ensure_fresh_authentication(authenticated_at, now);
        assert_eq!(result.is_ok(), fresh, "authenticated_at {authenticated_at}");
    }
}

#[tokio::test]
async fn tier_status_offers_the_upgrade_only_to_managed_identities() {
    let (service, storage) = service();
    let id = managed_identity(&service, &storage).await.identity_id;
    let status = service.get_tier_status(id, 1).await.unwrap();
    assert!(status.can_upgrade, "{:?}", status.upgrade_requirements);
    service
        .upgrade_identity(upgrade_request(id).0)
        .await
        .unwrap();
    let status = service.get_tier_status(id, 1).await.unwrap();
    assert_eq!(status.tier, IdentityTier::SelfSovereign);
    assert!(!status.can_upgrade);
}

/// L13: a freeze landing between the upgrade's read and its commit
/// survives; the upgrade fails and writes nothing.
#[tokio::test]
async fn freeze_between_read_and_commit_survives_the_upgrade() {
    let (service, storage) = service();
    let stale = managed_identity(&service, &storage).await;
    let id = stale.identity_id;
    let (request, _) = upgrade_request(id);
    let record = upgrade_record(&stale, &request, vec![0; 64]);
    let frozen = Identity {
        status: IdentityStatus::Frozen,
        frozen_reason: Some("concurrent".to_string()),
        ..stale.clone()
    };
    storage.put(CF_IDENTITIES, &id, &frozen).await.unwrap();

    let result = service.commit_upgrade(stale, &request, &record).await;

    assert!(matches!(
        result,
        Err(IdentityCoreError::ConcurrentUpdate { id: i, .. }) if i == id
    ));
    let identity = service.get_identity_internal(id).await.unwrap();
    assert_eq!(identity.status, IdentityStatus::Frozen);
    assert_eq!(identity.tier, IdentityTier::Managed);
    assert!(managed_key_record(&storage, id).await.is_some());
    let stored: Option<IdentityUpgradeRecord> =
        storage.get(CF_IDENTITY_UPGRADES, &id).await.unwrap();
    assert!(stored.is_none());
}

/// When the batch after the identity swap fails, the identity is put back.
#[tokio::test]
async fn failed_upgrade_batch_restores_the_identity() {
    let (service, storage) = service();
    let before = managed_identity(&service, &storage).await;
    let id = before.identity_id;
    let (request, _) = upgrade_request(id);
    let record = upgrade_record(&before, &request, vec![0; 64]);
    let machine = &request.machine_key;
    storage
        .put(CF_MACHINE_KEYS, &machine.machine_id, machine)
        .await
        .unwrap();

    let result = service
        .commit_upgrade(before.clone(), &request, &record)
        .await;

    assert!(matches!(
        result,
        Err(IdentityCoreError::MachineAlreadyExists(m)) if m == machine.machine_id
    ));
    assert_untouched(&service, &storage, &before).await;
}
