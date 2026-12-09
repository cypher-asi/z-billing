//! Postgres backend tests against a real server (see `crate::testing`).

use super::*;
use crate::column_families::CF_AUTH_CREDENTIALS;
use crate::encrypted::tests as conformance;
use crate::key_migration::tests as key_migration;
use crate::testing::{fresh_database_url, postgres_test_storage, test_cipher, test_config};
use crate::traits::Storage;
use crate::EncryptedStorage;
use std::sync::Arc;

async fn storage_and_backend() -> (EncryptedStorage, Arc<PostgresBackend>) {
    let url = fresh_database_url().await.unwrap();
    let backend = Arc::new(PostgresBackend::connect(&test_config(&url)).await.unwrap());
    let storage = EncryptedStorage::new(backend.clone(), test_cipher());
    (storage, backend)
}

#[tokio::test]
async fn postgres_put_get_exists_delete() {
    conformance::check_put_get_exists_delete(&postgres_test_storage().await.unwrap()).await;
}

#[tokio::test]
async fn postgres_batch_commit_and_rollback() {
    conformance::check_batch_commit_and_rollback(&postgres_test_storage().await.unwrap()).await;
}

#[tokio::test]
async fn postgres_prefix_scans() {
    conformance::check_prefix_scans(&postgres_test_storage().await.unwrap()).await;
}

#[tokio::test]
async fn postgres_hashed_key_families() {
    conformance::check_hashed_key_families(&postgres_test_storage().await.unwrap()).await;
}

#[tokio::test]
async fn postgres_put_if_absent() {
    conformance::check_put_if_absent(&postgres_test_storage().await.unwrap()).await;
}

#[tokio::test]
async fn postgres_compare_and_swap() {
    let storage = postgres_test_storage().await.unwrap();
    conformance::check_compare_and_swap(&storage).await;
    conformance::check_compare_and_swap_race(Arc::new(storage)).await;
}

#[tokio::test]
async fn postgres_batch_insert() {
    let storage = postgres_test_storage().await.unwrap();
    conformance::check_batch_insert(&storage).await;
    conformance::check_batch_insert_race(Arc::new(storage)).await;
}

#[tokio::test]
async fn postgres_unknown_cf_rejected() {
    conformance::check_unknown_cf_rejected(&postgres_test_storage().await.unwrap()).await;
}

#[tokio::test]
async fn postgres_rows_hold_no_plaintext() {
    let (storage, backend) = storage_and_backend().await;
    conformance::check_backend_holds_no_plaintext(&storage, backend.as_ref()).await;
}

#[tokio::test]
async fn postgres_legacy_rows_are_rekeyed() {
    let (storage, backend) = storage_and_backend().await;
    key_migration::check_legacy_rows_are_rekeyed(&storage, backend.as_ref()).await;
}

#[tokio::test]
async fn postgres_newer_hashed_row_wins() {
    let (storage, backend) = storage_and_backend().await;
    key_migration::check_newer_hashed_row_wins(&storage, backend.as_ref()).await;
}

#[tokio::test]
async fn postgres_key_migration_is_idempotent() {
    let (storage, backend) = storage_and_backend().await;
    key_migration::check_migration_is_idempotent(&storage, backend.as_ref()).await;
}

#[tokio::test]
async fn postgres_undecryptable_row_fails_key_migration() {
    let (storage, backend) = storage_and_backend().await;
    key_migration::check_undecryptable_row_fails_without_marker(&storage, backend.as_ref()).await;
}

#[tokio::test]
async fn opening_postgres_storage_rekeys_legacy_rows() {
    let url = fresh_database_url().await.unwrap();
    let config = test_config(&url);
    let backend = Arc::new(PostgresBackend::connect(&config).await.unwrap());
    let writer = EncryptedStorage::new(backend.clone(), test_cipher());
    key_migration::put_legacy(&writer, backend.as_ref(), "zoe@example.com", "zoe-cred").await;

    let opened = EncryptedStorage::postgres(&config, test_cipher())
        .await
        .unwrap();
    let cred: Option<String> = opened
        .get(CF_AUTH_CREDENTIALS, &"zoe@example.com".to_string())
        .await
        .unwrap();
    assert_eq!(cred.as_deref(), Some("zoe-cred"));
}

#[tokio::test]
async fn prefix_scan_handles_0xff_bytes_and_neighbours() {
    let (_, backend) = storage_and_backend().await;
    let cf = "identities";
    for key in [
        &[0x01, 0xFF][..],
        &[0x01, 0xFF, 0x00],
        &[0x02],
        &[0x01, 0xFE],
    ] {
        backend.put(cf, key, b"v").await.unwrap();
    }
    let keys: Vec<Vec<u8>> = backend
        .scan_prefix(cf, &[0x01, 0xFF])
        .await
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(keys, vec![vec![0x01, 0xFF], vec![0x01, 0xFF, 0x00]]);
}

#[tokio::test]
async fn failed_batch_applies_nothing() {
    let (_, backend) = storage_and_backend().await;
    sqlx::query("ALTER TABLE zid_kv ADD CONSTRAINT short_values CHECK (length(value) < 10)")
        .execute(&backend.pool)
        .await
        .unwrap();
    let ops = vec![
        BatchOp::Put {
            cf: "identities".into(),
            key: b"ok".to_vec(),
            value: b"small".to_vec(),
        },
        BatchOp::Put {
            cf: "identities".into(),
            key: b"too-big".to_vec(),
            value: vec![0; 64],
        },
    ];
    assert!(backend.write_batch(ops).await.is_err());
    assert!(!backend.exists("identities", b"ok").await.unwrap());
}

#[tokio::test]
async fn concurrent_put_if_absent_has_one_winner() {
    let (_, backend) = storage_and_backend().await;
    let attempts = (0u8..8).map(|i| {
        let backend = backend.clone();
        tokio::spawn(async move {
            backend
                .put_if_absent("opaque_server_setup", b"setup", &[i])
                .await
                .unwrap()
        })
    });
    let mut winners = 0;
    for attempt in attempts {
        if attempt.await.unwrap() {
            winners += 1;
        }
    }
    assert_eq!(winners, 1);
}

#[tokio::test]
async fn concurrent_migrations_all_succeed() {
    let url = fresh_database_url().await.unwrap();
    let config = test_config(&url);
    let runs = (0..6).map(|_| {
        let config = config.clone();
        tokio::spawn(async move { migrate(&config).await })
    });
    for run in runs {
        run.await.unwrap().unwrap();
    }
    let mut no_migrate = config.clone();
    no_migrate.migrate_on_connect = false;
    let backend = PostgresBackend::connect(&no_migrate).await.unwrap();
    backend.put("identities", b"k", b"v").await.unwrap();
    let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations")
        .fetch_one(&backend.pool)
        .await
        .unwrap();
    assert_eq!(applied, MIGRATOR.iter().count() as i64);
}
