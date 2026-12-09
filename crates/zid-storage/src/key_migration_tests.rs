//! Key migration tests that only make sense on one backend. The behavior
//! every backend shares is in [`crate::conformance::sealed`].

use super::*;
use crate::backend::memory::MemoryBackend;
use crate::column_families::CF_AUTH_CREDENTIALS;
use crate::conformance::{conformance_cipher, sealed::put_legacy};
use std::sync::Arc;

#[tokio::test]
async fn concurrent_migrations_agree() {
    let backend = Arc::new(MemoryBackend::new());
    let storage = EncryptedStorage::new(backend.clone(), conformance_cipher());
    for i in 0..20 {
        let email = format!("user{i}@example.com");
        put_legacy(&storage, backend.as_ref(), &email, &format!("cred-{i}")).await;
    }
    let other = EncryptedStorage::new(backend.clone(), conformance_cipher());
    let (a, b) = tokio::join!(storage.migrate_legacy_keys(), other.migrate_legacy_keys());
    let (a, b) = (a.unwrap(), b.unwrap());
    assert!(a.rekeyed + a.superseded + b.rekeyed + b.superseded >= 20);
    for i in 0..20 {
        let email = format!("user{i}@example.com");
        let read: Option<String> = storage.get(CF_AUTH_CREDENTIALS, &email).await.unwrap();
        assert_eq!(read, Some(format!("cred-{i}")));
    }
    let rows = backend.scan_prefix(CF_AUTH_CREDENTIALS, &[]).await.unwrap();
    assert_eq!(rows.len(), 20);
}
