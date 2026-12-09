use std::sync::Arc;

use uuid::Uuid;
use zid_crypto::{
    sign_as_identity, verify_identity_signature, IdentitySigningKey, SignaturePurpose,
};
use zid_policy::PolicyEngineImpl;
use zid_storage::{EncryptedStorage, Storage, CF_IDENTITIES, CF_MANAGED_IDENTITY_KEYS};

use super::ManagedKeyMigrationReport;
use crate::managed_keys::{ManagedIdentityKey, ManagedKeyring};
use crate::service::{CreateManagedIdentityRequest, IdentityCoreService};
use crate::traits::mocks::MockEventPublisher;
use crate::types::*;

type Service =
    IdentityCoreService<PolicyEngineImpl<EncryptedStorage>, MockEventPublisher, EncryptedStorage>;

const WRAP_KEY: [u8; 32] = [0x44; 32];

fn keyring() -> ManagedKeyring {
    ManagedKeyring::new(1, WRAP_KEY)
}

fn service_over(storage: Arc<EncryptedStorage>) -> Service {
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    IdentityCoreService::new(policy, Arc::new(MockEventPublisher), storage)
        .with_managed_keys(keyring())
}

fn service() -> (Service, Arc<EncryptedStorage>) {
    let storage = Arc::new(EncryptedStorage::open_test().unwrap());
    (service_over(Arc::clone(&storage)), storage)
}

/// Public key of the kind managed identities had before keys were random:
/// derived from a fixed seed, its private half held by nobody.
fn legacy_public_key() -> Vec<u8> {
    IdentitySigningKey::from_seed(&[0x07; 32])
        .verifying_key()
        .to_bytes()
}

/// Store an identity the way an older server did: no key record.
async fn legacy_identity(storage: &EncryptedStorage, tier: IdentityTier) -> Uuid {
    let identity_id = Uuid::new_v4();
    let identity = Identity {
        identity_id,
        identity_signing_public_key: legacy_public_key(),
        status: IdentityStatus::Active,
        tier,
        neural_key_commitment: None,
        created_at: 1,
        updated_at: 1,
        frozen_at: None,
        frozen_reason: None,
    };
    storage
        .put(CF_IDENTITIES, &identity_id, &identity)
        .await
        .unwrap();
    identity_id
}

async fn stored_public_key(service: &Service, identity_id: Uuid) -> Vec<u8> {
    service
        .get_identity_internal(identity_id)
        .await
        .unwrap()
        .identity_signing_public_key
}

fn assert_signs_for(key: &IdentitySigningKey, public_key: &[u8]) {
    let purpose = SignaturePurpose::IdentityCreation;
    let signature = sign_as_identity(key, purpose, b"upgrade").unwrap();
    verify_identity_signature(public_key, purpose, b"upgrade", &signature).unwrap();
}

#[tokio::test]
async fn migration_gives_a_legacy_managed_identity_a_random_sealed_key() {
    let (service, storage) = service();
    let identity_id = legacy_identity(&storage, IdentityTier::Managed).await;

    let report = service.migrate_managed_identity_keys().await.unwrap();
    assert_eq!(report.managed_identities, 1);
    assert_eq!(report.migrated, 1);

    let public_key = stored_public_key(&service, identity_id).await;
    assert_ne!(public_key, legacy_public_key());
    let key = service.managed_signing_key(identity_id).await.unwrap();
    assert_signs_for(&key, &public_key);
    let record: ManagedIdentityKey = storage
        .get(CF_MANAGED_IDENTITY_KEYS, &identity_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record.public_key, public_key);
    assert!(ManagedKeyring::new(1, [0x45; 32]).open(&record).is_err());
}

#[tokio::test]
async fn migration_runs_once_and_keeps_the_key() {
    let (service, storage) = service();
    let identity_id = legacy_identity(&storage, IdentityTier::Managed).await;
    service.migrate_managed_identity_keys().await.unwrap();
    let public_key = stored_public_key(&service, identity_id).await;

    let again = service.migrate_managed_identity_keys().await.unwrap();
    assert_eq!(
        again,
        ManagedKeyMigrationReport {
            already_complete: true,
            ..Default::default()
        }
    );
    service.managed_signing_key(identity_id).await.unwrap();
    assert_eq!(stored_public_key(&service, identity_id).await, public_key);
}

#[tokio::test]
async fn self_sovereign_identities_are_left_alone() {
    let (service, storage) = service();
    let identity_id = legacy_identity(&storage, IdentityTier::SelfSovereign).await;
    let report = service.migrate_managed_identity_keys().await.unwrap();
    assert_eq!(report.managed_identities, 0);
    assert_eq!(
        stored_public_key(&service, identity_id).await,
        legacy_public_key()
    );
    assert!(service.managed_signing_key(identity_id).await.is_err());
}

#[tokio::test]
async fn identity_created_after_the_migration_gets_its_key_on_first_use() {
    let (service, storage) = service();
    service.migrate_managed_identity_keys().await.unwrap();
    let identity_id = legacy_identity(&storage, IdentityTier::Managed).await;

    let key = service.managed_signing_key(identity_id).await.unwrap();
    assert_signs_for(&key, &stored_public_key(&service, identity_id).await);
}

#[tokio::test]
async fn interrupted_migration_is_repaired() {
    let (service, storage) = service();
    let identity_id = legacy_identity(&storage, IdentityTier::Managed).await;
    let (record, _) = keyring().generate(identity_id, 1).unwrap();
    storage
        .put(CF_MANAGED_IDENTITY_KEYS, &identity_id, &record)
        .await
        .unwrap();

    let report = service.migrate_managed_identity_keys().await.unwrap();
    assert_eq!(report.migrated, 1);
    assert_eq!(
        stored_public_key(&service, identity_id).await,
        record.public_key
    );
}

#[tokio::test]
async fn new_managed_identity_holds_its_key_from_the_start() {
    let (service, storage) = service();
    let mut batch = storage.batch();
    let request = CreateManagedIdentityRequest {
        method_type: "email".to_string(),
        namespace_name: None,
    };
    let staged = service
        .stage_managed_identity(request, batch.as_mut())
        .unwrap();
    batch.commit().await.unwrap();
    let identity_id = staged.identity.identity_id;

    let key = service.managed_signing_key(identity_id).await.unwrap();
    assert_signs_for(&key, &staged.identity.identity_signing_public_key);
    let report = service.migrate_managed_identity_keys().await.unwrap();
    assert_eq!((report.managed_identities, report.migrated), (1, 0));
}

#[tokio::test]
async fn record_under_an_unknown_wrap_key_is_never_replaced() {
    let (service, storage) = service();
    let identity_id = legacy_identity(&storage, IdentityTier::Managed).await;
    let (foreign, _) = ManagedKeyring::new(1, [0x99; 32])
        .generate(identity_id, 1)
        .unwrap();
    storage
        .put(CF_MANAGED_IDENTITY_KEYS, &identity_id, &foreign)
        .await
        .unwrap();

    assert!(service.migrate_managed_identity_keys().await.is_err());
    assert_eq!(
        stored_public_key(&service, identity_id).await,
        legacy_public_key()
    );
}

#[tokio::test]
async fn managed_keys_need_a_keyring() {
    let storage = Arc::new(EncryptedStorage::open_test().unwrap());
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    let service: Service = IdentityCoreService::new(policy, Arc::new(MockEventPublisher), storage);
    assert!(service.migrate_managed_identity_keys().await.is_err());
}

async fn postgres_service(url: &str) -> Arc<Service> {
    let config = zid_storage::testing::test_config(url);
    let cipher = zid_storage::testing::test_cipher();
    let storage = EncryptedStorage::postgres(&config, cipher).await.unwrap();
    Arc::new(service_over(Arc::new(storage)))
}

/// Two instances sharing one Postgres database migrate together and end up
/// with one key per identity, the one the identity record names.
#[tokio::test]
async fn concurrent_instances_on_postgres_agree_on_one_key() {
    let url = zid_storage::testing::fresh_database_url().await.unwrap();
    let first = postgres_service(&url).await;
    let second = postgres_service(&url).await;
    let mut ids = Vec::new();
    for _ in 0..4 {
        ids.push(legacy_identity(&first.storage, IdentityTier::Managed).await);
    }

    let (a, b) = tokio::join!(
        first.migrate_managed_identity_keys(),
        second.migrate_managed_identity_keys()
    );
    a.unwrap();
    b.unwrap();

    for identity_id in ids {
        let public_key = stored_public_key(&second, identity_id).await;
        assert_ne!(public_key, legacy_public_key());
        let from_first = first.managed_signing_key(identity_id).await.unwrap();
        let from_second = second.managed_signing_key(identity_id).await.unwrap();
        assert_signs_for(&from_first, &public_key);
        assert_signs_for(&from_second, &public_key);
    }
}
