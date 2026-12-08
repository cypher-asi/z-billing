//! Behavior of [`EncryptedStorage`], written once and run on every backend.
//!
//! The `check_*` functions are shared with the Postgres backend tests.

use super::*;
use crate::column_families::{
    CF_AUTH_LINKS_BY_METHOD, CF_IDENTITIES, CF_MACHINE_KEYS_BY_IDENTITY, CF_RATE_LIMITS,
};
use crate::traits::BatchExt;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct TestData {
    pub id: Uuid,
    pub name: String,
    pub value: u64,
}

pub(crate) fn sample(name: &str) -> TestData {
    TestData {
        id: Uuid::new_v4(),
        name: name.to_owned(),
        value: 42,
    }
}

pub(crate) fn test_cipher() -> StorageCipher {
    StorageCipher::from_master_key(&[0x42; 32]).unwrap()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

pub(crate) async fn check_put_get_exists_delete<S: Storage>(storage: &S) {
    let data = sample("round-trip");
    assert_eq!(
        storage
            .get::<_, TestData>(CF_IDENTITIES, &data.id)
            .await
            .unwrap(),
        None
    );
    assert!(!storage.exists(CF_IDENTITIES, &data.id).await.unwrap());

    storage.put(CF_IDENTITIES, &data.id, &data).await.unwrap();
    let read: Option<TestData> = storage.get(CF_IDENTITIES, &data.id).await.unwrap();
    assert_eq!(read, Some(data.clone()));
    assert!(storage.exists(CF_IDENTITIES, &data.id).await.unwrap());

    storage.delete(CF_IDENTITIES, &data.id).await.unwrap();
    assert!(!storage.exists(CF_IDENTITIES, &data.id).await.unwrap());
}

pub(crate) async fn check_batch_commit_and_rollback<S: Storage>(storage: &S) {
    let (one, two, dropped) = (sample("one"), sample("two"), sample("dropped"));
    let mut batch = storage.batch();
    batch.put(CF_IDENTITIES, &one.id, &one).unwrap();
    batch.put(CF_IDENTITIES, &two.id, &two).unwrap();
    batch.commit().await.unwrap();
    assert_eq!(
        storage.get(CF_IDENTITIES, &one.id).await.unwrap(),
        Some(one.clone())
    );
    assert_eq!(
        storage.get(CF_IDENTITIES, &two.id).await.unwrap(),
        Some(two.clone())
    );

    let mut batch = storage.begin_transaction().await.unwrap();
    batch.delete(CF_IDENTITIES, &one.id).unwrap();
    batch.put(CF_IDENTITIES, &dropped.id, &dropped).unwrap();
    batch.rollback();
    assert!(storage.exists(CF_IDENTITIES, &one.id).await.unwrap());
    assert!(!storage.exists(CF_IDENTITIES, &dropped.id).await.unwrap());
}

pub(crate) async fn check_prefix_scans<S: Storage>(storage: &S) {
    let (id1, id2) = (Uuid::new_v4(), Uuid::new_v4());
    let keys = [
        (id1, Uuid::new_v4()),
        (id1, Uuid::new_v4()),
        (id2, Uuid::new_v4()),
    ];
    for key in &keys {
        storage
            .put(CF_MACHINE_KEYS_BY_IDENTITY, key, &())
            .await
            .unwrap();
    }
    let found: Vec<(Vec<u8>, ())> = storage
        .get_by_prefix(CF_MACHINE_KEYS_BY_IDENTITY, &id1)
        .await
        .unwrap();
    assert_eq!(found.len(), 2);
    for (key, ()) in &found {
        let (identity, _): (Uuid, Uuid) = bincode::deserialize(key).unwrap();
        assert_eq!(identity, id1);
    }
    let all: Vec<(Vec<u8>, ())> = storage.scan_all(CF_MACHINE_KEYS_BY_IDENTITY).await.unwrap();
    assert_eq!(all.len(), 3);
}

pub(crate) async fn check_hashed_key_families<S: Storage>(storage: &S) {
    let method = "email:alice@example.com".to_string();
    let identity = Uuid::new_v4();
    storage
        .put(CF_AUTH_LINKS_BY_METHOD, &method, &identity)
        .await
        .unwrap();
    assert_eq!(
        storage.get(CF_AUTH_LINKS_BY_METHOD, &method).await.unwrap(),
        Some(identity)
    );

    storage
        .put(CF_RATE_LIMITS, &"ip:10.0.0.1".to_string(), &7u64)
        .await
        .unwrap();
    storage
        .put(CF_RATE_LIMITS, &"ip:10.0.0.2".to_string(), &8u64)
        .await
        .unwrap();
    let all: Vec<(Vec<u8>, u64)> = storage.scan_all(CF_RATE_LIMITS).await.unwrap();
    let keys: Vec<String> = all
        .iter()
        .map(|(k, _)| bincode::deserialize(k).unwrap())
        .collect();
    assert_eq!(keys, vec!["ip:10.0.0.1", "ip:10.0.0.2"]);

    let mut batch = storage.batch();
    batch.delete_raw(CF_RATE_LIMITS, all[0].0.clone()).unwrap();
    batch.commit().await.unwrap();
    let left: Vec<(Vec<u8>, u64)> = storage.scan_all(CF_RATE_LIMITS).await.unwrap();
    assert_eq!(left.len(), 1);
}

pub(crate) async fn check_put_if_absent<S: Storage>(storage: &S) {
    let (first, second) = (sample("first"), sample("second"));
    let key = "setup".to_string();
    let cf = crate::column_families::CF_OPAQUE_SERVER_SETUP;
    assert!(storage.put_if_absent(cf, &key, &first).await.unwrap());
    assert!(!storage.put_if_absent(cf, &key, &second).await.unwrap());
    assert_eq!(storage.get(cf, &key).await.unwrap(), Some(first));
}

/// Raw backend rows must hold neither the value nor a hashed-cf key in plaintext.
pub(crate) async fn check_backend_holds_no_plaintext(
    storage: &EncryptedStorage,
    backend: &dyn KvBackend,
) {
    let data = sample("plaintext-marker-value");
    storage.put(CF_IDENTITIES, &data.id, &data).await.unwrap();
    let email = "email:secret-person@example.com".to_string();
    storage
        .put(CF_AUTH_LINKS_BY_METHOD, &email, &data.id)
        .await
        .unwrap();

    let identities = backend.scan_prefix(CF_IDENTITIES, &[]).await.unwrap();
    assert!(!identities.is_empty());
    for (_, value) in &identities {
        assert!(!contains(value, b"plaintext-marker-value"));
        assert!(!contains(value, data.id.as_bytes()));
    }
    let links = backend
        .scan_prefix(CF_AUTH_LINKS_BY_METHOD, &[])
        .await
        .unwrap();
    assert_eq!(links.len(), 1);
    for (key, value) in &links {
        assert!(!contains(key, b"secret-person"));
        assert!(!contains(value, b"secret-person"));
    }
}

pub(crate) async fn check_unknown_cf_rejected<S: Storage>(storage: &S) {
    let err = storage.put("not_a_cf", &1u8, &1u8).await.unwrap_err();
    assert!(matches!(err, StorageError::InvalidColumnFamily(_)));
}

fn memory_storage() -> (EncryptedStorage, Arc<MemoryBackend>) {
    let backend = Arc::new(MemoryBackend::new());
    let storage = EncryptedStorage::new(backend.clone(), test_cipher());
    (storage, backend)
}

#[tokio::test]
async fn memory_put_get_exists_delete() {
    check_put_get_exists_delete(&memory_storage().0).await;
}

#[tokio::test]
async fn memory_batch_commit_and_rollback() {
    check_batch_commit_and_rollback(&memory_storage().0).await;
}

#[tokio::test]
async fn memory_prefix_scans() {
    check_prefix_scans(&memory_storage().0).await;
}

#[tokio::test]
async fn memory_hashed_key_families() {
    check_hashed_key_families(&memory_storage().0).await;
}

#[tokio::test]
async fn memory_put_if_absent() {
    check_put_if_absent(&memory_storage().0).await;
}

#[tokio::test]
async fn memory_backend_holds_no_plaintext() {
    let (storage, backend) = memory_storage();
    check_backend_holds_no_plaintext(&storage, backend.as_ref()).await;
}

#[tokio::test]
async fn memory_unknown_cf_rejected() {
    check_unknown_cf_rejected(&memory_storage().0).await;
}

#[tokio::test]
async fn other_master_key_cannot_read_values() {
    let backend = Arc::new(MemoryBackend::new());
    let writer = EncryptedStorage::new(backend.clone(), test_cipher());
    let data = sample("x");
    writer.put(CF_IDENTITIES, &data.id, &data).await.unwrap();

    let other = StorageCipher::from_master_key(&[0x43; 32]).unwrap();
    let reader = EncryptedStorage::new(backend, other);
    let err = reader
        .get::<_, TestData>(CF_IDENTITIES, &data.id)
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::Crypto(_)));
}
