//! Postgres backend tests against a real server (see `crate::testing`).
//!
//! The shared suite runs through [`crate::kv_backend_conformance!`]; the
//! tests below cover what only Postgres does (transactions failing midway,
//! concurrent schema migrations, re-keying on open).

use super::*;
use crate::column_families::CF_AUTH_CREDENTIALS;
use crate::conformance::{sealed::put_legacy, Fixture};
use crate::testing::{fresh_database_url, test_cipher, test_config};
use crate::traits::Storage;
use crate::EncryptedStorage;
use std::sync::Arc;

async fn postgres_backend() -> Fixture<dyn KvBackend> {
    Fixture::new(fresh_backend().await)
}

async fn fresh_backend() -> Arc<PostgresBackend> {
    let url = fresh_database_url().await.unwrap();
    Arc::new(PostgresBackend::connect(&test_config(&url)).await.unwrap())
}

crate::kv_backend_conformance!(conformance, postgres_backend);

#[tokio::test]
async fn opening_postgres_storage_rekeys_legacy_rows() {
    let url = fresh_database_url().await.unwrap();
    let config = test_config(&url);
    let backend = Arc::new(PostgresBackend::connect(&config).await.unwrap());
    let writer = EncryptedStorage::new(backend.clone(), test_cipher());
    put_legacy(&writer, backend.as_ref(), "zoe@example.com", "zoe-cred").await;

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
async fn failed_batch_applies_nothing() {
    let backend = fresh_backend().await;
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
