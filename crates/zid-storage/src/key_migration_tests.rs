//! Behavior of the legacy key migration, run on every backend.
//!
//! The `check_*` functions are shared with the Postgres backend tests.

use super::*;
use crate::backend::memory::MemoryBackend;
use crate::column_families::CF_AUTH_CREDENTIALS;
use crate::encrypted::tests::test_cipher;
use crate::errors::StorageError;
use std::sync::Arc;

const CF: &str = CF_AUTH_CREDENTIALS;

fn memory_storage() -> (EncryptedStorage, Arc<MemoryBackend>) {
    let backend = Arc::new(MemoryBackend::new());
    (
        EncryptedStorage::new(backend.clone(), test_cipher()),
        backend,
    )
}

fn email_key(email: &str) -> Vec<u8> {
    bincode::serialize(&email.to_string()).unwrap()
}

/// Write `value` for `email` the way rows were stored before hashing.
pub(crate) async fn put_legacy(
    storage: &EncryptedStorage,
    backend: &dyn KvBackend,
    email: &str,
    value: &str,
) {
    let key = email_key(email);
    let value = bincode::serialize(&value.to_string()).unwrap();
    let sealed = storage.codec().seal_legacy(CF, &key, &value).unwrap();
    backend.put(CF, &key, &sealed).await.unwrap();
}

async fn credential(storage: &EncryptedStorage, email: &str) -> Option<String> {
    storage.get(CF, &email.to_string()).await.unwrap()
}

async fn stored_keys(backend: &dyn KvBackend) -> Vec<Vec<u8>> {
    let rows = backend.scan_prefix(CF, &[]).await.unwrap();
    rows.into_iter().map(|(key, _)| key).collect()
}

pub(crate) async fn check_legacy_rows_are_rekeyed(
    storage: &EncryptedStorage,
    backend: &dyn KvBackend,
) {
    put_legacy(storage, backend, "alice@example.com", "alice-cred").await;
    put_legacy(storage, backend, "bob@example.com", "bob-cred").await;
    let current = "carol@example.com".to_string();
    storage
        .put(CF, &current, &"carol-cred".to_string())
        .await
        .unwrap();
    assert_eq!(credential(storage, "alice@example.com").await, None);

    let report = storage.migrate_legacy_keys().await.unwrap();
    let expected = KeyMigrationReport {
        families_scanned: 1,
        rekeyed: 2,
        superseded: 0,
    };
    assert_eq!(report, expected);
    for (email, value) in [
        ("alice@example.com", "alice-cred"),
        ("bob@example.com", "bob-cred"),
        ("carol@example.com", "carol-cred"),
    ] {
        assert_eq!(credential(storage, email).await.as_deref(), Some(value));
        assert!(storage.exists(CF, &email.to_string()).await.unwrap());
    }
    let keys = stored_keys(backend).await;
    assert_eq!(keys.len(), 3);
    for key in keys {
        assert_eq!(key.len(), 32, "stored key is not a hash");
        assert!(!key.windows(5).any(|w| w == b"alice" || w == b"bob@e"));
    }
}

pub(crate) async fn check_newer_hashed_row_wins(
    storage: &EncryptedStorage,
    backend: &dyn KvBackend,
) {
    let email = "dave@example.com";
    put_legacy(storage, backend, email, "old-cred").await;
    storage
        .put(CF, &email.to_string(), &"new-cred".to_string())
        .await
        .unwrap();

    let report = storage.migrate_legacy_keys().await.unwrap();
    assert_eq!((report.rekeyed, report.superseded), (0, 1));
    assert_eq!(
        credential(storage, email).await.as_deref(),
        Some("new-cred")
    );
    assert_eq!(stored_keys(backend).await.len(), 1);
}

pub(crate) async fn check_migration_is_idempotent(
    storage: &EncryptedStorage,
    backend: &dyn KvBackend,
) {
    put_legacy(storage, backend, "erin@example.com", "erin-cred").await;
    assert_eq!(storage.migrate_legacy_keys().await.unwrap().rekeyed, 1);

    // The marker skips the scan entirely.
    let skipped = storage.migrate_legacy_keys().await.unwrap();
    assert_eq!(skipped, KeyMigrationReport::default());

    // Without the marker, a rescan finds nothing left to change.
    storage
        .delete(CF_STORAGE_MIGRATIONS, &marker_key(CF))
        .await
        .unwrap();
    let rescanned = storage.migrate_legacy_keys().await.unwrap();
    assert_eq!((rescanned.families_scanned, rescanned.rekeyed), (1, 0));
    assert_eq!(
        credential(storage, "erin@example.com").await.as_deref(),
        Some("erin-cred")
    );
}

pub(crate) async fn check_undecryptable_row_fails_without_marker(
    storage: &EncryptedStorage,
    backend: &dyn KvBackend,
) {
    let key = email_key("mallory@example.com");
    backend.put(CF, &key, b"not an envelope").await.unwrap();

    let err = storage.migrate_legacy_keys().await.unwrap_err();
    assert!(matches!(err, StorageError::Crypto(_)), "{err:?}");
    let marked = storage
        .exists(CF_STORAGE_MIGRATIONS, &marker_key(CF))
        .await
        .unwrap();
    assert!(!marked);
}

#[tokio::test]
async fn memory_legacy_rows_are_rekeyed() {
    let (storage, backend) = memory_storage();
    check_legacy_rows_are_rekeyed(&storage, backend.as_ref()).await;
}

#[tokio::test]
async fn memory_newer_hashed_row_wins() {
    let (storage, backend) = memory_storage();
    check_newer_hashed_row_wins(&storage, backend.as_ref()).await;
}

#[tokio::test]
async fn memory_migration_is_idempotent() {
    let (storage, backend) = memory_storage();
    check_migration_is_idempotent(&storage, backend.as_ref()).await;
}

#[tokio::test]
async fn memory_undecryptable_row_fails_without_marker() {
    let (storage, backend) = memory_storage();
    check_undecryptable_row_fails_without_marker(&storage, backend.as_ref()).await;
}

#[tokio::test]
async fn concurrent_migrations_agree() {
    let (storage, backend) = memory_storage();
    for i in 0..20 {
        let email = format!("user{i}@example.com");
        put_legacy(&storage, backend.as_ref(), &email, &format!("cred-{i}")).await;
    }
    let other = EncryptedStorage::new(backend.clone(), test_cipher());
    let (a, b) = tokio::join!(storage.migrate_legacy_keys(), other.migrate_legacy_keys());
    let (a, b) = (a.unwrap(), b.unwrap());
    assert!(a.rekeyed + a.superseded + b.rekeyed + b.superseded >= 20);
    for i in 0..20 {
        let email = format!("user{i}@example.com");
        let expected = format!("cred-{i}");
        assert_eq!(credential(&storage, &email).await, Some(expected));
    }
    assert_eq!(stored_keys(backend.as_ref()).await.len(), 20);
}
