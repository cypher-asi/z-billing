//! Guarantees of [`EncryptedStorage`] over a backend: nothing readable at
//! rest, rows bound to their key, and the legacy plain-key migration.

use super::{conformance_cipher, contains, sample, TestData};
use crate::backend::KvBackend;
use crate::cipher::StorageCipher;
use crate::column_families::{
    CF_AUTH_CREDENTIALS, CF_AUTH_LINKS_BY_METHOD, CF_IDENTITIES, CF_STORAGE_MIGRATIONS,
};
use crate::encrypted::EncryptedStorage;
use crate::errors::StorageError;
use crate::key_migration::{marker_key, KeyMigrationReport};
use crate::traits::Storage;
use std::sync::Arc;

const LEGACY_CF: &str = CF_AUTH_CREDENTIALS;

fn storage_over(backend: &Arc<dyn KvBackend>) -> EncryptedStorage {
    EncryptedStorage::new(Arc::clone(backend), conformance_cipher())
}

/// Raw backend rows hold neither the value nor a hashed-family key in
/// plaintext.
pub async fn sealed_backend_holds_no_plaintext(backend: Arc<dyn KvBackend>) {
    let storage = storage_over(&backend);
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

/// Rows written under one master key do not open under another.
pub async fn sealed_other_master_key_cannot_read(backend: Arc<dyn KvBackend>) {
    let writer = storage_over(&backend);
    let data = sample("x");
    writer.put(CF_IDENTITIES, &data.id, &data).await.unwrap();

    let other = StorageCipher::from_master_key(&[0x43; 32]).unwrap();
    let reader = EncryptedStorage::new(backend, other);
    let err = reader
        .get::<_, TestData>(CF_IDENTITIES, &data.id)
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::Crypto(_)), "{err:?}");
}

/// A value changed at rest fails to open instead of returning garbage.
pub async fn sealed_tampered_value_rejected(backend: Arc<dyn KvBackend>) {
    let storage = storage_over(&backend);
    let data = sample("tamper");
    storage.put(CF_IDENTITIES, &data.id, &data).await.unwrap();
    let key = bincode::serialize(&data.id).unwrap();
    let mut sealed = backend.get(CF_IDENTITIES, &key).await.unwrap().unwrap();
    let last = sealed.len() - 1;
    sealed[last] ^= 0x01;
    backend.put(CF_IDENTITIES, &key, &sealed).await.unwrap();

    let err = storage
        .get::<_, TestData>(CF_IDENTITIES, &data.id)
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::Crypto(_)), "{err:?}");
}

/// A sealed value copied to another row does not open there.
pub async fn sealed_value_bound_to_its_row(backend: Arc<dyn KvBackend>) {
    let storage = storage_over(&backend);
    let (data, other) = (sample("original"), sample("victim"));
    storage.put(CF_IDENTITIES, &data.id, &data).await.unwrap();
    let from = bincode::serialize(&data.id).unwrap();
    let to = bincode::serialize(&other.id).unwrap();
    let sealed = backend.get(CF_IDENTITIES, &from).await.unwrap().unwrap();
    backend.put(CF_IDENTITIES, &to, &sealed).await.unwrap();

    let err = storage
        .get::<_, TestData>(CF_IDENTITIES, &other.id)
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::Crypto(_)), "{err:?}");
}

fn email_key(email: &str) -> Vec<u8> {
    bincode::serialize(&email.to_string()).unwrap()
}

/// Write `value` for `email` the way rows were stored before hashing.
pub async fn put_legacy(
    storage: &EncryptedStorage,
    backend: &dyn KvBackend,
    email: &str,
    value: &str,
) {
    let key = email_key(email);
    let value = bincode::serialize(&value.to_string()).unwrap();
    let sealed = storage
        .codec()
        .seal_legacy(LEGACY_CF, &key, &value)
        .unwrap();
    backend.put(LEGACY_CF, &key, &sealed).await.unwrap();
}

async fn credential(storage: &EncryptedStorage, email: &str) -> Option<String> {
    storage.get(LEGACY_CF, &email.to_string()).await.unwrap()
}

async fn stored_keys(backend: &dyn KvBackend) -> Vec<Vec<u8>> {
    let rows = backend.scan_prefix(LEGACY_CF, &[]).await.unwrap();
    rows.into_iter().map(|(key, _)| key).collect()
}

/// Legacy plain-key rows move to hashed keys and stay readable.
pub async fn legacy_rows_are_rekeyed(backend: Arc<dyn KvBackend>) {
    let storage = storage_over(&backend);
    put_legacy(
        &storage,
        backend.as_ref(),
        "alice@example.com",
        "alice-cred",
    )
    .await;
    put_legacy(&storage, backend.as_ref(), "bob@example.com", "bob-cred").await;
    let current = "carol@example.com".to_string();
    storage
        .put(LEGACY_CF, &current, &"carol-cred".to_string())
        .await
        .unwrap();
    assert_eq!(credential(&storage, "alice@example.com").await, None);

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
        assert_eq!(credential(&storage, email).await.as_deref(), Some(value));
    }
    let keys = stored_keys(backend.as_ref()).await;
    assert_eq!(keys.len(), 3);
    for key in keys {
        assert_eq!(key.len(), 32, "stored key is not a hash");
        assert!(!key.windows(5).any(|w| w == b"alice" || w == b"bob@e"));
    }
}

/// A hashed row written after the legacy one wins over it.
pub async fn newer_hashed_row_wins(backend: Arc<dyn KvBackend>) {
    let storage = storage_over(&backend);
    let email = "dave@example.com";
    put_legacy(&storage, backend.as_ref(), email, "old-cred").await;
    storage
        .put(LEGACY_CF, &email.to_string(), &"new-cred".to_string())
        .await
        .unwrap();

    let report = storage.migrate_legacy_keys().await.unwrap();
    assert_eq!((report.rekeyed, report.superseded), (0, 1));
    let read = credential(&storage, email).await;
    assert_eq!(read.as_deref(), Some("new-cred"));
    assert_eq!(stored_keys(backend.as_ref()).await.len(), 1);
}

/// A second run is skipped by its marker, and a rescan changes nothing.
pub async fn key_migration_is_idempotent(backend: Arc<dyn KvBackend>) {
    let storage = storage_over(&backend);
    put_legacy(&storage, backend.as_ref(), "erin@example.com", "erin-cred").await;
    assert_eq!(storage.migrate_legacy_keys().await.unwrap().rekeyed, 1);

    let skipped = storage.migrate_legacy_keys().await.unwrap();
    assert_eq!(skipped, KeyMigrationReport::default());

    storage
        .delete(CF_STORAGE_MIGRATIONS, &marker_key(LEGACY_CF))
        .await
        .unwrap();
    let rescanned = storage.migrate_legacy_keys().await.unwrap();
    assert_eq!((rescanned.families_scanned, rescanned.rekeyed), (1, 0));
    let read = credential(&storage, "erin@example.com").await;
    assert_eq!(read.as_deref(), Some("erin-cred"));
}

/// A row that does not decrypt fails the migration and leaves no marker.
pub async fn undecryptable_row_fails_key_migration(backend: Arc<dyn KvBackend>) {
    let storage = storage_over(&backend);
    let key = email_key("mallory@example.com");
    backend
        .put(LEGACY_CF, &key, b"not an envelope")
        .await
        .unwrap();

    let err = storage.migrate_legacy_keys().await.unwrap_err();
    assert!(matches!(err, StorageError::Crypto(_)), "{err:?}");
    let marked = storage
        .exists(CF_STORAGE_MIGRATIONS, &marker_key(LEGACY_CF))
        .await
        .unwrap();
    assert!(!marked);
}
