//! Fresh Postgres storage plus a raw view of its `zid_kv` rows.

use serde::{de::DeserializeOwned, Serialize};
use zid_storage::testing::{fresh_database_url, test_cipher, test_config};
use zid_storage::traits::BatchExt;
use zid_storage::{
    is_hashed_key_column_family, EncryptedStorage, KvBackend, PostgresBackend, Storage,
};

/// Envelope format byte that starts every sealed value.
const SEALED_FORMAT: u8 = 1;
/// HMAC-SHA256 output length of hashed keys.
const HASHED_KEY_LEN: usize = 32;

/// How the server writes a column family.
#[derive(Clone, Copy, Debug)]
pub enum Write {
    /// `Storage::put`
    Put,
    /// `Storage::batch` + `BatchExt::put` + commit
    Batch,
    /// `Storage::put_if_absent`
    PutIfAbsent,
    /// `Storage::compare_and_swap_entry` from absent
    SwapFromAbsent,
}

/// `bincode` bytes of a record, used to compare types without `PartialEq`.
pub fn bytes<T: Serialize>(value: &T) -> Vec<u8> {
    bincode::serialize(value).expect("bincode serialize")
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Encrypted storage on a new, migrated database and a raw backend on the
/// same database (the tests crate has no `sqlx` dependency; the backend reads
/// the `zid_kv` rows as stored).
pub struct Db {
    pub storage: EncryptedStorage,
    raw: PostgresBackend,
}

impl Db {
    /// Same construction as `zid_storage::testing::postgres_test_storage`,
    /// keeping the URL for the raw view.
    pub async fn new() -> Self {
        let url = fresh_database_url().await.expect("fresh test database");
        let config = test_config(&url);
        let storage = EncryptedStorage::postgres(&config, test_cipher())
            .await
            .expect("postgres storage");
        let mut raw_config = config.clone();
        raw_config.migrate_on_connect = false;
        let raw = PostgresBackend::connect(&raw_config)
            .await
            .expect("raw postgres backend");
        Self { storage, raw }
    }

    /// Write `value` the way the server does, read it back with `get` and
    /// `scan_all`, and check the stored row is sealed and does not leak
    /// `marker` (a plaintext identifier from the value or key).
    pub async fn round_trip<K, V>(&self, cf: &str, key: &K, value: &V, write: Write, marker: &[u8])
    where
        K: Serialize + Send + Sync,
        V: Serialize + DeserializeOwned + Send + Sync,
    {
        self.write(cf, key, value, write).await;
        let got: V = self
            .storage
            .get(cf, key)
            .await
            .expect("get")
            .unwrap_or_else(|| panic!("{cf}: value missing after write"));
        assert_eq!(bytes(&got), bytes(value), "{cf}: get round trip");

        let all: Vec<(Vec<u8>, V)> = self.storage.scan_all(cf).await.expect("scan_all");
        assert!(
            all.iter()
                .any(|(k, v)| *k == bytes(key) && bytes(v) == bytes(value)),
            "{cf}: scan_all does not return the record"
        );
        self.assert_sealed(cf, key, value, marker).await;
    }

    async fn write<K, V>(&self, cf: &str, key: &K, value: &V, write: Write)
    where
        K: Serialize + Send + Sync,
        V: Serialize + DeserializeOwned + Send + Sync,
    {
        match write {
            Write::Put => self.storage.put(cf, key, value).await.expect("put"),
            Write::Batch => {
                let mut batch = self.storage.batch();
                batch.put(cf, key, value).expect("batch put");
                batch.commit().await.expect("batch commit");
            }
            Write::PutIfAbsent => {
                let first = self.storage.put_if_absent(cf, key, value).await;
                assert!(first.expect("put_if_absent"), "{cf}: first insert");
                let second = self.storage.put_if_absent(cf, key, value).await;
                assert!(!second.expect("put_if_absent"), "{cf}: second insert");
            }
            Write::SwapFromAbsent => {
                let swap = self
                    .storage
                    .compare_and_swap_entry(cf, key, None, Some(value));
                assert!(swap.await.expect("compare_and_swap_entry"), "{cf}: swap");
            }
        }
    }

    /// Raw rows of `cf`: every value is an envelope without the plaintext;
    /// hashed-key families store an HMAC instead of the key.
    async fn assert_sealed<K: Serialize, V: Serialize>(
        &self,
        cf: &str,
        key: &K,
        value: &V,
        marker: &[u8],
    ) {
        let rows = self.raw.scan_prefix(cf, &[]).await.expect("raw scan");
        assert!(!rows.is_empty(), "{cf}: no raw rows");
        let (key_bytes, plain) = (bytes(key), bytes(value));
        let hashed = is_hashed_key_column_family(cf);
        for (stored_key, sealed) in &rows {
            assert_eq!(sealed.first(), Some(&SEALED_FORMAT), "{cf}: envelope");
            assert!(!contains(sealed, marker), "{cf}: marker in raw value");
            if plain.len() >= 8 {
                assert!(!contains(sealed, &plain), "{cf}: plaintext in raw value");
            }
            if hashed {
                assert_eq!(stored_key.len(), HASHED_KEY_LEN, "{cf}: hashed key");
                assert!(!contains(stored_key, marker), "{cf}: marker in raw key");
            }
        }
        if !hashed {
            assert!(
                rows.iter().any(|(k, _)| *k == key_bytes),
                "{cf}: plain key not stored as its bincode bytes"
            );
        }
    }

    /// `get_by_prefix(prefix)` returns `key` and not `other_key`, both of
    /// which must already be stored.
    pub async fn assert_prefix<P, K, V>(&self, cf: &str, prefix: &P, key: &K, other_key: &K)
    where
        P: Serialize + Send + Sync,
        K: Serialize,
        V: DeserializeOwned,
    {
        let found: Vec<(Vec<u8>, V)> = self
            .storage
            .get_by_prefix(cf, prefix)
            .await
            .expect("get_by_prefix");
        let keys: Vec<Vec<u8>> = found.into_iter().map(|(k, _)| k).collect();
        assert!(keys.contains(&bytes(key)), "{cf}: prefix misses key");
        assert!(!keys.contains(&bytes(other_key)), "{cf}: prefix too wide");
    }
}
