//! Identity creation never overwrites an existing identity, namespace or
//! machine, on the in-memory backend and on Postgres.
//!
//! Every value is sealed under a random nonce, so rewriting a record, even
//! with the same content, changes its stored bytes: comparing the raw rows
//! before and after a refused request proves nothing was written.

use std::sync::Arc;

use uuid::Uuid;
use zid_crypto::{
    canonicalize_enrollment_message, sign_as_identity, IdentitySigningKey, SignaturePurpose,
};
use zid_policy::PolicyEngineImpl;
use zid_storage::testing::{fresh_database_url, test_cipher, test_config};
use zid_storage::{
    EncryptedStorage, KvBackend, MemoryBackend, PostgresBackend, CF_IDENTITIES,
    CF_IDENTITY_NAMESPACE_MEMBERSHIPS, CF_MACHINE_KEYS, CF_MACHINE_KEYS_BY_IDENTITY, CF_NAMESPACES,
    CF_NAMESPACES_BY_IDENTITY,
};

use crate::errors::IdentityCoreError;
use crate::service::{test_support, IdentityCoreService};
use crate::traits::{mocks::MockEventPublisher, IdentityCore};
use crate::types::*;

type Service =
    IdentityCoreService<PolicyEngineImpl<EncryptedStorage>, MockEventPublisher, EncryptedStorage>;

/// Every column family identity creation writes.
const RECORD_FAMILIES: [&str; 6] = [
    CF_IDENTITIES,
    CF_NAMESPACES,
    CF_IDENTITY_NAMESPACE_MEMBERSHIPS,
    CF_NAMESPACES_BY_IDENTITY,
    CF_MACHINE_KEYS,
    CF_MACHINE_KEYS_BY_IDENTITY,
];

type Rows = Vec<(Vec<u8>, Vec<u8>)>;

/// A service and the raw backend under its storage.
struct Fixture {
    service: Service,
    backend: Arc<dyn KvBackend>,
}

impl Fixture {
    fn over(backend: Arc<dyn KvBackend>) -> Self {
        let storage = Arc::new(EncryptedStorage::new(Arc::clone(&backend), test_cipher()));
        let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
        let service = IdentityCoreService::new(policy, Arc::new(MockEventPublisher), storage);
        Self { service, backend }
    }

    /// The raw stored rows of every record family.
    async fn snapshot(&self) -> Vec<Rows> {
        let mut families = Vec::with_capacity(RECORD_FAMILIES.len());
        for cf in RECORD_FAMILIES {
            families.push(self.backend.scan_prefix(cf, &[]).await.unwrap());
        }
        families
    }

    /// Creates an identity; returns the request it was created from.
    async fn identity(&self) -> (CreateIdentityRequest, IdentitySigningKey) {
        let (request, key) = test_support::create_identity_request_with_key();
        self.service.create_identity(request.clone()).await.unwrap();
        (request, key)
    }
}

fn memory() -> Fixture {
    Fixture::over(Arc::new(MemoryBackend::new()))
}

async fn postgres() -> Fixture {
    let url = fresh_database_url().await.unwrap();
    let backend = PostgresBackend::connect(&test_config(&url)).await.unwrap();
    Fixture::over(Arc::new(backend))
}

/// Runs `$check` once on each backend.
macro_rules! on_each_backend {
    ($check:ident) => {
        mod $check {
            #[tokio::test]
            async fn memory() {
                super::$check(super::memory()).await;
            }

            #[tokio::test]
            async fn postgres() {
                super::$check(super::postgres().await).await;
            }
        }
    };
}

on_each_backend!(creation_writes_every_record);
on_each_backend!(recreating_an_identity_is_refused_and_changes_nothing);
on_each_backend!(reusing_a_machine_id_is_refused_and_changes_nothing);
on_each_backend!(reusing_a_namespace_id_is_refused_and_changes_nothing);
on_each_backend!(enrolling_a_taken_machine_id_is_refused_and_changes_nothing);
on_each_backend!(a_stale_status_change_does_not_overwrite_a_freeze);

async fn creation_writes_every_record(fixture: Fixture) {
    let (request, _) = fixture.identity().await;

    for rows in fixture.snapshot().await {
        assert_eq!(rows.len(), 1);
    }
    let identity = fixture
        .service
        .get_identity(request.identity_id)
        .await
        .unwrap();
    assert_eq!(identity.status, IdentityStatus::Active);
    let machine = fixture
        .service
        .get_machine_key(request.machine_key.machine_id)
        .await
        .unwrap();
    assert_eq!(machine.identity_id, request.identity_id);
}

/// The takeover from the C1 finding: the victim's identity ID with the
/// attacker's own key and machine, correctly self-signed. Neither that nor
/// a replay of the original request may touch the victim, which also keeps
/// its disabled status.
async fn recreating_an_identity_is_refused_and_changes_nothing(fixture: Fixture) {
    let (victim, _) = fixture.identity().await;
    let victim_id = victim.identity_id;
    fixture.service.disable_identity(victim_id).await.unwrap();
    let before = fixture.snapshot().await;

    let (takeover, _) = test_support::create_identity_request_for(victim_id, Uuid::new_v4());
    let attacker_machine = takeover.machine_key.machine_id;
    for request in [takeover, victim.clone()] {
        let result = fixture.service.create_identity(request).await;
        assert!(
            matches!(result, Err(IdentityCoreError::IdentityAlreadyExists(id)) if id == victim_id),
            "{result:?}"
        );
    }

    assert_eq!(fixture.snapshot().await, before);
    let identity = fixture.service.get_identity(victim_id).await.unwrap();
    assert_eq!(
        identity.identity_signing_public_key,
        victim.identity_signing_public_key
    );
    assert_eq!(identity.status, IdentityStatus::Disabled);
    assert!(matches!(
        fixture.service.get_machine_key(attacker_machine).await,
        Err(IdentityCoreError::MachineNotFound(_))
    ));
}

async fn reusing_a_machine_id_is_refused_and_changes_nothing(fixture: Fixture) {
    let (victim, _) = fixture.identity().await;
    let machine_id = victim.machine_key.machine_id;
    let before = fixture.snapshot().await;

    let (request, _) = test_support::create_identity_request_for(Uuid::new_v4(), machine_id);
    let new_id = request.identity_id;
    let result = fixture.service.create_identity(request).await;
    assert!(
        matches!(result, Err(IdentityCoreError::MachineAlreadyExists(id)) if id == machine_id),
        "{result:?}"
    );

    assert_eq!(fixture.snapshot().await, before);
    assert!(matches!(
        fixture.service.get_identity(new_id).await,
        Err(IdentityCoreError::NotFound(_))
    ));
}

/// An identity's personal namespace has the identity's ID, so a new
/// identity must not take the ID of someone's existing namespace.
async fn reusing_a_namespace_id_is_refused_and_changes_nothing(fixture: Fixture) {
    let (owner, _) = fixture.identity().await;
    let namespace_id = fixture
        .service
        .create_namespace("team".to_string(), owner.identity_id)
        .await
        .unwrap()
        .namespace_id;
    let before = fixture.snapshot().await;

    let (request, _) = test_support::create_identity_request_for(namespace_id, Uuid::new_v4());
    let result = fixture.service.create_identity(request).await;
    assert!(
        matches!(result, Err(IdentityCoreError::NamespaceAlreadyExists(id)) if id == namespace_id),
        "{result:?}"
    );
    assert_eq!(fixture.snapshot().await, before);
}

/// An identity enrolling a machine under another identity's machine ID
/// must not replace that machine.
async fn enrolling_a_taken_machine_id_is_refused_and_changes_nothing(fixture: Fixture) {
    let (victim, _) = fixture.identity().await;
    let (attacker, attacker_key) = fixture.identity().await;
    let machine_id = victim.machine_key.machine_id;
    let before = fixture.snapshot().await;

    let machine = test_support::machine_key(attacker.identity_id, machine_id);
    let signature = enrollment_signature(&attacker_key, &machine);
    let result = fixture
        .service
        .enroll_machine_key(
            attacker.identity_id,
            machine,
            signature,
            "127.0.0.1".to_string(),
            "test".to_string(),
        )
        .await;
    assert!(
        matches!(result, Err(IdentityCoreError::MachineAlreadyExists(id)) if id == machine_id),
        "{result:?}"
    );
    assert_eq!(fixture.snapshot().await, before);
}

fn enrollment_signature(key: &IdentitySigningKey, machine: &MachineKey) -> Vec<u8> {
    let message = canonicalize_enrollment_message(
        &machine.machine_id,
        &machine.namespace_id,
        &machine.public_key,
        machine.capabilities.bits(),
        machine.created_at,
    );
    sign_as_identity(key, SignaturePurpose::MachineEnrollment, &message).unwrap()
}

/// L13: a status change computed from a record read before a concurrent
/// freeze fails instead of overwriting the freeze.
async fn a_stale_status_change_does_not_overwrite_a_freeze(fixture: Fixture) {
    let (request, _) = fixture.identity().await;
    let id = request.identity_id;
    let service = &fixture.service;
    let stale = service.get_identity(id).await.unwrap();
    let frozen = Identity {
        status: IdentityStatus::Frozen,
        ..stale.clone()
    };
    service.swap_identity(&stale, &frozen).await.unwrap();

    let disabled = Identity {
        status: IdentityStatus::Disabled,
        ..stale.clone()
    };
    let result = service.swap_identity(&stale, &disabled).await;

    assert!(matches!(
        result,
        Err(IdentityCoreError::ConcurrentUpdate { id: i, .. }) if i == id
    ));
    let identity = service.get_identity(id).await.unwrap();
    assert_eq!(identity.status, IdentityStatus::Frozen);
}
