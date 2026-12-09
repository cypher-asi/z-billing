//! M7 regressions: a frozen identity can always be unfrozen, through the
//! approval ceremony or through recovery followed by it.

use std::sync::Arc;

use uuid::Uuid;
use zid_crypto::{
    canonicalize_recovery_message, sign_as_identity, sign_as_machine, IdentitySigningKey,
    MachineKeyCapabilities, MachineKeyPair, SignaturePurpose,
};
use zid_policy::PolicyEngineImpl;
use zid_storage::{EncryptedStorage, Storage, CF_MACHINE_KEYS, CF_MACHINE_KEYS_BY_IDENTITY};

use super::super::{check_approval_timestamp, APPROVAL_EXPIRY_SECS, APPROVAL_MAX_FUTURE_SKEW_SECS};
use crate::errors::IdentityCoreError;
use crate::service::{test_support, IdentityCoreService};
use crate::traits::{mocks::MockEventPublisher, IdentityCore};
use crate::types::*;

type Service =
    IdentityCoreService<PolicyEngineImpl<EncryptedStorage>, MockEventPublisher, EncryptedStorage>;

/// A machine of the test identity whose key the test holds.
struct Device {
    machine_id: Uuid,
    keypair: MachineKeyPair,
}

fn service() -> Service {
    let storage = Arc::new(EncryptedStorage::open_test().unwrap());
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    IdentityCoreService::new(policy, Arc::new(MockEventPublisher), storage)
}

/// An identity; returns its ID and identity signing key. Its first machine's
/// key is not kept, so it stands in for a device the user no longer holds.
async fn identity(service: &Service) -> (Uuid, IdentitySigningKey) {
    let (request, key) = test_support::create_identity_request_with_key();
    let identity_id = request.identity_id;
    service.create_identity(request).await.unwrap();
    (identity_id, key)
}

/// Add an active machine to the identity, keeping its key.
async fn add_device(service: &Service, identity_id: Uuid) -> Device {
    let (record, keypair) = test_support::machine_key_and_pair(
        identity_id,
        Uuid::new_v4(),
        MachineKeyCapabilities::FULL_DEVICE,
    );
    let machine_id = record.machine_id;
    let storage = &service.storage;
    storage
        .put(CF_MACHINE_KEYS, &machine_id, &record)
        .await
        .unwrap();
    storage
        .put(CF_MACHINE_KEYS_BY_IDENTITY, &(identity_id, machine_id), &())
        .await
        .unwrap();
    Device {
        machine_id,
        keypair,
    }
}

fn approve(device: &Device, purpose: SignaturePurpose, message: &[u8], ts: u64) -> Approval {
    Approval {
        machine_id: device.machine_id,
        signature: sign_as_machine(&device.keypair, purpose, message).unwrap(),
        timestamp: ts,
    }
}

async fn freeze(service: &Service, identity_id: Uuid, device: &Device, ts: u64) {
    let reason = FreezeReason::SecurityIncident;
    let message = freeze_approval_message(identity_id, &reason, ts);
    let approval = approve(device, SignaturePurpose::FreezeApproval, &message, ts);
    service
        .freeze_identity(identity_id, reason, vec![approval])
        .await
        .unwrap();
}

fn unfreeze_approvals(identity_id: Uuid, devices: &[&Device], ts: u64) -> Vec<Approval> {
    let message = unfreeze_approval_message(identity_id, ts);
    devices
        .iter()
        .map(|device| approve(device, SignaturePurpose::UnfreezeApproval, &message, ts))
        .collect()
}

async fn status(service: &Service, identity_id: Uuid) -> IdentityStatus {
    service.get_identity(identity_id).await.unwrap().status
}

#[tokio::test]
async fn frozen_identity_unfreezes_with_two_approvals() {
    let service = service();
    let (identity_id, _) = identity(&service).await;
    let (a, b) = (
        add_device(&service, identity_id).await,
        add_device(&service, identity_id).await,
    );
    let now = current_timestamp();
    freeze(&service, identity_id, &a, now).await;
    assert_eq!(status(&service, identity_id).await, IdentityStatus::Frozen);

    let approvals = unfreeze_approvals(identity_id, &[&a, &b], now);
    service
        .unfreeze_identity(identity_id, approvals)
        .await
        .unwrap();
    let identity = service.get_identity(identity_id).await.unwrap();
    assert_eq!(identity.status, IdentityStatus::Active);
    assert_eq!(identity.frozen_reason, None);
}

#[tokio::test]
async fn one_machine_cannot_approve_twice() {
    let service = service();
    let (identity_id, _) = identity(&service).await;
    let a = add_device(&service, identity_id).await;
    let now = current_timestamp();
    freeze(&service, identity_id, &a, now).await;

    let approvals = unfreeze_approvals(identity_id, &[&a, &a], now);
    let result = service.unfreeze_identity(identity_id, approvals).await;
    assert!(
        matches!(result, Err(IdentityCoreError::DuplicateApproval(id)) if id == a.machine_id),
        "{result:?}"
    );
    assert_eq!(status(&service, identity_id).await, IdentityStatus::Frozen);
}

#[tokio::test]
async fn an_unfreeze_request_is_accepted_once() {
    let service = service();
    let (identity_id, _) = identity(&service).await;
    let (a, b) = (
        add_device(&service, identity_id).await,
        add_device(&service, identity_id).await,
    );
    let now = current_timestamp();
    freeze(&service, identity_id, &a, now).await;
    let approvals = unfreeze_approvals(identity_id, &[&a, &b], now);
    service
        .unfreeze_identity(identity_id, approvals.clone())
        .await
        .unwrap();

    freeze(&service, identity_id, &a, now + 1).await;
    let replay = service.unfreeze_identity(identity_id, approvals).await;
    assert!(
        matches!(replay, Err(IdentityCoreError::CeremonyReplayed(_))),
        "{replay:?}"
    );
    assert_eq!(status(&service, identity_id).await, IdentityStatus::Frozen);
}

#[tokio::test]
async fn a_future_dated_approval_is_refused() {
    let service = service();
    let (identity_id, _) = identity(&service).await;
    let (a, b) = (
        add_device(&service, identity_id).await,
        add_device(&service, identity_id).await,
    );
    freeze(&service, identity_id, &a, current_timestamp()).await;

    let future = current_timestamp() + APPROVAL_MAX_FUTURE_SKEW_SECS + 60;
    let approvals = unfreeze_approvals(identity_id, &[&a, &b], future);
    let result = service.unfreeze_identity(identity_id, approvals).await;
    assert!(
        matches!(result, Err(IdentityCoreError::ApprovalNotYetValid)),
        "{result:?}"
    );
}

/// Recovery onto a new machine whose key the test holds.
fn recovery(key: &IdentitySigningKey, identity_id: Uuid) -> (RecoveryRequest, Device) {
    let (machine_key, keypair) = test_support::machine_key_and_pair(
        identity_id,
        Uuid::new_v4(),
        MachineKeyCapabilities::FULL_DEVICE,
    );
    let (timestamp, nonce) = (current_timestamp(), zid_crypto::generate_random_bytes());
    let message = canonicalize_recovery_message(
        &identity_id,
        &machine_key.machine_id,
        &machine_key.public_key,
        machine_key.capabilities.bits(),
        timestamp,
        &nonce,
    );
    let signature = sign_as_identity(key, SignaturePurpose::IdentityRecovery, &message).unwrap();
    let device = Device {
        machine_id: machine_key.machine_id,
        keypair,
    };
    let request = RecoveryRequest {
        identity_id,
        machine_key,
        timestamp,
        nonce,
        signature,
    };
    (request, device)
}

/// A stolen device froze the identity; the user holds no second device, so
/// the two-approval unfreeze is out of reach. Recovery still works, keeps
/// the freeze, and the recovered machine alone approves the unfreeze.
#[tokio::test]
async fn frozen_identity_without_enough_devices_recovers_then_unfreezes() {
    let service = service();
    let (identity_id, key) = identity(&service).await;
    let stolen = add_device(&service, identity_id).await;
    let now = current_timestamp();
    freeze(&service, identity_id, &stolen, now).await;

    let (request, recovered) = recovery(&key, identity_id);
    service.recover_identity(request).await.unwrap();
    assert_eq!(status(&service, identity_id).await, IdentityStatus::Frozen);

    let by_stolen = unfreeze_approvals(identity_id, &[&stolen], now);
    let refused = service.unfreeze_identity(identity_id, by_stolen).await;
    assert!(matches!(
        refused,
        Err(IdentityCoreError::InvalidApprovingMachine)
    ));

    let approvals = unfreeze_approvals(identity_id, &[&recovered], now);
    service
        .unfreeze_identity(identity_id, approvals)
        .await
        .unwrap();
    assert_eq!(status(&service, identity_id).await, IdentityStatus::Active);
}

#[test]
fn approval_window_is_bounded_both_ways() {
    let now = 1_000_000;
    for (timestamp, ok) in [
        (now, true),
        (now - APPROVAL_EXPIRY_SECS, true),
        (now + APPROVAL_MAX_FUTURE_SKEW_SECS, true),
        (now - APPROVAL_EXPIRY_SECS - 1, false),
        (now + APPROVAL_MAX_FUTURE_SKEW_SECS + 1, false),
    ] {
        assert_eq!(
            check_approval_timestamp(timestamp, now).is_ok(),
            ok,
            "{timestamp}"
        );
    }
}

/// L13: a freeze landing between a rotation's read and its commit
/// survives; the rotation fails and changes neither key nor machines.
#[tokio::test]
async fn freeze_between_read_and_commit_survives_the_rotation() {
    let service = service();
    let (identity_id, _) = identity(&service).await;
    let device = add_device(&service, identity_id).await;
    let stale = service.get_identity(identity_id).await.unwrap();
    freeze(&service, identity_id, &device, current_timestamp()).await;
    let active = service.list_active_machines(identity_id).await.unwrap();

    let result = service
        .execute_rotation_batch(stale.clone(), identity_id, vec![7; 32], Vec::new(), active)
        .await;

    assert!(matches!(
        result,
        Err(IdentityCoreError::ConcurrentUpdate { id, .. }) if id == identity_id
    ));
    let identity = service.get_identity(identity_id).await.unwrap();
    assert_eq!(identity.status, IdentityStatus::Frozen);
    assert_eq!(
        identity.identity_signing_public_key,
        stale.identity_signing_public_key
    );
    let machine = service.get_machine_key(device.machine_id).await.unwrap();
    assert!(!machine.revoked);
}
