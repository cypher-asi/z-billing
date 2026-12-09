//! RocksDB backend tests: the shared suite plus what only a local directory
//! does (reopening, migrating a legacy plaintext directory).

use super::*;
use crate::column_families::{CF_AUTH_LINKS_BY_METHOD, CF_IDENTITIES, CF_USED_NONCES};
use crate::conformance::{conformance_cipher, Fixture};
use crate::traits::Storage;
use crate::EncryptedStorage;
use tempfile::TempDir;

async fn rocksdb_backend() -> Fixture<dyn KvBackend> {
    let dir = tempfile::tempdir().unwrap();
    let backend = RocksDbBackend::open_blocking(&dir.path().join("db")).unwrap();
    Fixture::with_guard(Arc::new(backend), dir)
}

crate::kv_backend_conformance!(conformance, rocksdb_backend);

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("zid.db")
}

/// Write rows the way releases before the encrypted format did: plain
/// bincode keys and values, one RocksDB column family per zid family, plus
/// a family the schema no longer has.
fn write_legacy(path: &Path, rows: &[(&str, Vec<u8>, Vec<u8>)]) {
    let mut opts = Options::default();
    opts.create_if_missing(true);
    opts.create_missing_column_families(true);
    let mut cfs = all_column_families();
    cfs.push("retired_family");
    let db = DB::open_cf(&opts, path, &cfs).unwrap();
    for (cf, key, value) in rows {
        db.put_cf(db.cf_handle(cf).unwrap(), key, value).unwrap();
    }
    db.put_cf(db.cf_handle("retired_family").unwrap(), b"k", b"v")
        .unwrap();
}

fn bin<T: serde::Serialize>(value: &T) -> Vec<u8> {
    bincode::serialize(value).unwrap()
}

#[tokio::test]
async fn reopens_with_its_data() {
    let dir = tempfile::tempdir().unwrap();
    let key = uuid::Uuid::new_v4();
    {
        let storage = EncryptedStorage::rocksdb(db_path(&dir), conformance_cipher())
            .await
            .unwrap();
        storage.put(CF_IDENTITIES, &key, &1u8).await.unwrap();
        assert_eq!(storage.backend_name(), "rocksdb");
    }
    let storage = EncryptedStorage::rocksdb(db_path(&dir), conformance_cipher())
        .await
        .unwrap();
    assert_eq!(storage.get(CF_IDENTITIES, &key).await.unwrap(), Some(1u8));
}

#[tokio::test]
async fn legacy_plaintext_directory_is_migrated_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    let (identity, email) = (uuid::Uuid::new_v4(), "email:ann@example.com".to_string());
    write_legacy(
        &path,
        &[
            (
                CF_IDENTITIES,
                bin(&identity),
                bin(&"ann's identity".to_string()),
            ),
            (CF_AUTH_LINKS_BY_METHOD, bin(&email), bin(&identity)),
            (CF_USED_NONCES, bin(&"n1".to_string()), bin(&99u64)),
        ],
    );

    let storage = EncryptedStorage::rocksdb(&path, conformance_cipher())
        .await
        .unwrap();
    let name: Option<String> = storage.get(CF_IDENTITIES, &identity).await.unwrap();
    assert_eq!(name.as_deref(), Some("ann's identity"));
    let owner: Option<uuid::Uuid> = storage.get(CF_AUTH_LINKS_BY_METHOD, &email).await.unwrap();
    assert_eq!(owner, Some(identity));
    let nonce: Option<u64> = storage
        .get(CF_USED_NONCES, &"n1".to_string())
        .await
        .unwrap();
    assert_eq!(nonce, Some(99));

    let backup = path.with_file_name("zid.db.v1-backup");
    assert!(backup.exists(), "backup kept until the next start");
    assert!(!path.with_file_name("zid.db.v2").exists());
    drop(storage);

    let storage = EncryptedStorage::rocksdb(&path, conformance_cipher())
        .await
        .unwrap();
    assert!(!backup.exists(), "backup removed on the next start");
    let name: Option<String> = storage.get(CF_IDENTITIES, &identity).await.unwrap();
    assert_eq!(name.as_deref(), Some("ann's identity"));
}

#[tokio::test]
async fn migrated_directory_holds_no_plaintext() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    let email = "email:secret-person@example.com".to_string();
    write_legacy(
        &path,
        &[(CF_AUTH_LINKS_BY_METHOD, bin(&email), bin(&"marker-value"))],
    );
    drop(
        EncryptedStorage::rocksdb(&path, conformance_cipher())
            .await
            .unwrap(),
    );

    let backend = RocksDbBackend::open_blocking(&path).unwrap();
    let rows = backend
        .scan_prefix(CF_AUTH_LINKS_BY_METHOD, &[])
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    for (key, value) in rows {
        assert!(!crate::conformance::contains(&key, b"secret-person"));
        assert!(!crate::conformance::contains(&value, b"marker-value"));
    }
}

#[tokio::test]
async fn failed_migration_leaves_the_legacy_directory_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    let key = uuid::Uuid::new_v4();
    write_legacy(&path, &[(CF_IDENTITIES, bin(&key), bin(&7u8))]);
    // A file where the migration target goes cannot be cleared.
    let target = path.with_file_name("zid.db.v2");
    std::fs::write(&target, b"in the way").unwrap();

    let result = EncryptedStorage::rocksdb(&path, conformance_cipher()).await;
    let message = result.unwrap_err().to_string();
    assert!(message.contains(&path.display().to_string()), "{message}");
    assert!(!path.with_file_name("zid.db.v1-backup").exists());

    let legacy = crate::rocksdb_impl::LegacyRocksDb::open(&path).unwrap();
    let mut rows = 0;
    legacy
        .for_each_row(CF_IDENTITIES, |_, value| {
            assert_eq!(value, bin(&7u8));
            rows += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(rows, 1);
}

#[tokio::test]
async fn interrupted_swap_is_finished_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_path(&dir);
    let key = uuid::Uuid::new_v4();
    write_legacy(&path, &[(CF_IDENTITIES, bin(&key), bin(&3u8))]);
    drop(
        EncryptedStorage::rocksdb(&path, conformance_cipher())
            .await
            .unwrap(),
    );
    // Simulate a crash between the two renames.
    std::fs::rename(&path, path.with_file_name("zid.db.v2")).unwrap();

    let storage = EncryptedStorage::rocksdb(&path, conformance_cipher())
        .await
        .unwrap();
    assert_eq!(storage.get(CF_IDENTITIES, &key).await.unwrap(), Some(3u8));
}
