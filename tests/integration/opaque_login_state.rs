//! OPAQUE email-login state on both server backends: it is written, read
//! back and removed by the cleanup task once its 60-second TTL has passed.
//! On Postgres the stored row must also be sealed.

use std::sync::Arc;
use uuid::Uuid;
use zid_crypto::{current_timestamp, OpaqueLoginState, OPAQUE_LOGIN_STATE_TTL_SECS};
use zid_identity_core::IdentityCoreService;
use zid_methods::AuthMethodsService;
use zid_policy::PolicyEngineImpl;
use zid_storage::testing::{fresh_database_url, test_cipher, test_config};
use zid_storage::{EncryptedStorage, KvBackend, PostgresBackend, Storage, CF_OPAQUE_LOGIN_STATE};

struct NoEvents;

#[async_trait::async_trait]
impl zid_identity_core::EventPublisher for NoEvents {
    async fn publish(
        &self,
        _event: zid_identity_core::RevocationEvent,
    ) -> zid_identity_core::Result<()> {
        Ok(())
    }
}

fn auth_methods<S: Storage + 'static>(
    storage: Arc<S>,
) -> AuthMethodsService<IdentityCoreService<PolicyEngineImpl<S>, NoEvents, S>, PolicyEngineImpl<S>, S>
{
    let policy = Arc::new(PolicyEngineImpl::new(storage.clone()));
    let identity = Arc::new(
        IdentityCoreService::new(policy.clone(), Arc::new(NoEvents), storage.clone())
            .with_managed_keys(zid_identity_core::ManagedKeyring::new(1, [0x4d; 32])),
    );
    let setup = Arc::new(zid_crypto::generate_server_setup());
    AuthMethodsService::new(identity, policy, storage, setup)
}

fn login_state(email: &str, created_at: u64) -> OpaqueLoginState {
    OpaqueLoginState {
        server_login_bytes: b"server-login-state-bytes".to_vec(),
        email: email.to_string(),
        created_at,
        credential_fingerprint: None,
        client_bucket: "203.0.113.7".to_string(),
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Write an expired and a fresh state, read the fresh one back, run the
/// cleanup and check that only the expired one is gone.
async fn check_login_state_lifecycle<S: Storage + 'static>(storage: Arc<S>) {
    let now = current_timestamp();
    let (expired_id, fresh_id) = (Uuid::new_v4(), Uuid::new_v4());
    let expired = login_state(
        "expired@example.com",
        now - OPAQUE_LOGIN_STATE_TTL_SECS - 10,
    );
    let fresh = login_state("fresh@example.com", now);
    storage
        .put(CF_OPAQUE_LOGIN_STATE, &expired_id, &expired)
        .await
        .unwrap();
    storage
        .put(CF_OPAQUE_LOGIN_STATE, &fresh_id, &fresh)
        .await
        .unwrap();

    let read: OpaqueLoginState = storage
        .get(CF_OPAQUE_LOGIN_STATE, &fresh_id)
        .await
        .unwrap()
        .expect("fresh login state");
    assert_eq!(read.email, fresh.email);
    assert_eq!(read.created_at, fresh.created_at);
    assert_eq!(read.server_login_bytes, fresh.server_login_bytes);

    let stats = auth_methods(storage.clone())
        .cleanup_expired_data()
        .await
        .unwrap();
    assert_eq!(stats.opaque_login_states_removed, 1);
    assert!(!storage
        .exists(CF_OPAQUE_LOGIN_STATE, &expired_id)
        .await
        .unwrap());
    assert!(storage
        .exists(CF_OPAQUE_LOGIN_STATE, &fresh_id)
        .await
        .unwrap());
}

#[tokio::test]
async fn opaque_login_state_lifecycle_on_postgres_is_sealed() {
    let url = fresh_database_url().await.unwrap();
    let backend = Arc::new(PostgresBackend::connect(&test_config(&url)).await.unwrap());
    let storage = Arc::new(EncryptedStorage::new(backend.clone(), test_cipher()));
    check_login_state_lifecycle(storage).await;

    let rows = backend
        .scan_prefix(CF_OPAQUE_LOGIN_STATE, &[])
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    for (_, value) in &rows {
        assert!(!contains(value, b"@example.com"));
        assert!(!contains(value, b"server-login-state-bytes"));
    }
}

#[tokio::test]
async fn opaque_login_state_lifecycle_on_rocksdb() {
    let dir = tempfile::tempdir().unwrap();
    let storage = EncryptedStorage::rocksdb(dir.path().join("db"), test_cipher())
        .await
        .unwrap();
    let storage = Arc::new(storage);
    check_login_state_lifecycle(storage).await;
}

/// A state in the shape written before the fingerprint and client bucket
/// were added.
#[derive(serde::Serialize)]
struct EarlierLoginState {
    server_login_bytes: Vec<u8>,
    email: String,
    created_at: u64,
}

#[tokio::test]
async fn cleanup_removes_expired_states_of_the_earlier_shape() {
    let dir = tempfile::tempdir().unwrap();
    let storage = EncryptedStorage::rocksdb(dir.path().join("db"), test_cipher())
        .await
        .unwrap();
    let storage = Arc::new(storage);
    let id = Uuid::new_v4();
    let earlier = EarlierLoginState {
        server_login_bytes: b"server-login-state-bytes".to_vec(),
        email: "earlier@example.com".to_string(),
        created_at: current_timestamp() - OPAQUE_LOGIN_STATE_TTL_SECS - 10,
    };
    storage
        .put(CF_OPAQUE_LOGIN_STATE, &id, &earlier)
        .await
        .unwrap();
    let stats = auth_methods(storage.clone())
        .cleanup_expired_data()
        .await
        .unwrap();
    assert_eq!(stats.opaque_login_states_removed, 1);
    assert!(!storage.exists(CF_OPAQUE_LOGIN_STATE, &id).await.unwrap());
}
