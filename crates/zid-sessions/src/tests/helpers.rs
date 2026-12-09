//! Test helpers and mocks for session service tests.

use crate::*;
use async_trait::async_trait;
use std::sync::Arc;
use tempfile::TempDir;
use uuid::Uuid;
use zid_identity_core::{IdentityCore, IdentityCoreService};
use zid_policy::PolicyEngineImpl;
use zid_storage::EncryptedStorage;

/// Mock event publisher for tests
pub struct MockIdentityCoreEventPublisher;

#[async_trait]
impl zid_identity_core::EventPublisher for MockIdentityCoreEventPublisher {
    async fn publish(
        &self,
        _event: zid_identity_core::RevocationEvent,
    ) -> zid_identity_core::Result<()> {
        Ok(())
    }
}

pub type TestIdentityService = IdentityCoreService<
    PolicyEngineImpl<EncryptedStorage>,
    MockIdentityCoreEventPublisher,
    EncryptedStorage,
>;

/// Helper to create test storage (in memory; the directory is kept for
/// callers that hold it for the test's lifetime)
pub fn create_test_storage() -> (Arc<EncryptedStorage>, TempDir) {
    let temp_dir = tempfile::tempdir().unwrap();
    let db = EncryptedStorage::open_test().unwrap();
    (Arc::new(db), temp_dir)
}

/// Helper to create test identity service
pub fn create_test_identity_service(storage: Arc<EncryptedStorage>) -> Arc<TestIdentityService> {
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    let event_publisher = Arc::new(MockIdentityCoreEventPublisher);
    Arc::new(IdentityCoreService::new(policy, event_publisher, storage))
}

/// Helper to create test session service
pub async fn create_test_session_service(
    storage: Arc<EncryptedStorage>,
    identity_core: Arc<TestIdentityService>,
) -> SessionService<EncryptedStorage, TestIdentityService, NoOpEventPublisher> {
    create_session_service_with_key(storage, identity_core, [42u8; 32]).await
}

/// Session service whose token-signing key is `token_signing_key`.
pub async fn create_session_service_with_key(
    storage: Arc<EncryptedStorage>,
    identity_core: Arc<TestIdentityService>,
    token_signing_key: [u8; 32],
) -> SessionService<EncryptedStorage, TestIdentityService, NoOpEventPublisher> {
    let issuer = "zid.test".to_string();
    let default_audience = vec!["zero-vault.test".to_string()];

    let service = SessionService::new(
        storage,
        identity_core,
        token_signing_key,
        issuer,
        default_audience,
    );

    service.initialize().await.unwrap();
    service
}

/// Helper to create test identity with machine
pub async fn create_test_identity_with_machine(
    identity_core: &TestIdentityService,
) -> (Uuid, Uuid, Uuid) {
    use zid_crypto::{
        canonicalize_identity_creation_message, derive_identity_signing_keypair,
        derive_machine_keypair, sign_as_identity, MachineKeyCapabilities, NeuralKey,
        SignaturePurpose,
    };
    use zid_identity_core::{CreateIdentityRequest, MachineKey};

    let now = crate::current_timestamp();
    let identity_id = Uuid::new_v4();
    let machine_id = Uuid::new_v4();
    let namespace_id = identity_id; // Personal namespace has same ID as identity

    let neural_key = NeuralKey::from_bytes(&[42u8; 32]);
    let (identity_signing_public_key, identity_signing_key) =
        derive_identity_signing_keypair(&neural_key, &identity_id).unwrap();

    // Full device capabilities for testing all operations
    let capabilities = MachineKeyCapabilities::FULL_DEVICE;
    let device_root = NeuralKey::from_bytes(&[43u8; 32]);
    let machine =
        derive_machine_keypair(&device_root, &identity_id, &machine_id, 1, capabilities).unwrap();
    let machine_key = MachineKey {
        machine_id,
        identity_id,
        namespace_id,
        public_key: machine.public_key().to_bytes(),
        capabilities,
        epoch: 1,
        created_at: now,
        expires_at: None,
        last_used_at: None,
        device_name: "test-device".to_string(),
        device_platform: "test-platform".to_string(),
        revoked: false,
        revoked_at: None,
    };

    let message = canonicalize_identity_creation_message(
        &identity_id,
        &identity_signing_public_key,
        &machine_id,
        &machine_key.public_key,
        now,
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
        created_at: now,
    };

    identity_core.create_identity(request).await.unwrap();

    (identity_id, machine_id, namespace_id)
}
