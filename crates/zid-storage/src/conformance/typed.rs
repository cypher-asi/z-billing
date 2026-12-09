//! Checks on the typed [`Storage`] trait.

use super::{sample, TestData};
use crate::column_families::{
    CF_AUTH_LINKS_BY_METHOD, CF_IDENTITIES, CF_MACHINE_KEYS_BY_IDENTITY, CF_OPAQUE_SERVER_SETUP,
    CF_RATE_LIMITS, CF_REFRESH_TOKENS,
};
use crate::errors::StorageError;
use crate::traits::{BatchExt, Storage};
use std::sync::Arc;
use uuid::Uuid;

/// Round trip of one record: absent, stored, read back, deleted.
pub async fn put_get_exists_delete<S: Storage>(storage: Arc<S>) {
    let data = sample("round-trip");
    let missing: Option<TestData> = storage.get(CF_IDENTITIES, &data.id).await.unwrap();
    assert_eq!(missing, None);
    assert!(!storage.exists(CF_IDENTITIES, &data.id).await.unwrap());

    storage.put(CF_IDENTITIES, &data.id, &data).await.unwrap();
    let read: Option<TestData> = storage.get(CF_IDENTITIES, &data.id).await.unwrap();
    assert_eq!(read, Some(data.clone()));
    assert!(storage.exists(CF_IDENTITIES, &data.id).await.unwrap());

    storage.delete(CF_IDENTITIES, &data.id).await.unwrap();
    assert!(!storage.exists(CF_IDENTITIES, &data.id).await.unwrap());
}

/// A committed batch applies everything; a rolled-back one nothing.
pub async fn batch_commit_and_rollback<S: Storage>(storage: Arc<S>) {
    let (one, two, dropped) = (sample("one"), sample("two"), sample("dropped"));
    let mut batch = storage.batch();
    batch.put(CF_IDENTITIES, &one.id, &one).unwrap();
    batch.put(CF_IDENTITIES, &two.id, &two).unwrap();
    batch.commit().await.unwrap();
    let read_one: Option<TestData> = storage.get(CF_IDENTITIES, &one.id).await.unwrap();
    let read_two: Option<TestData> = storage.get(CF_IDENTITIES, &two.id).await.unwrap();
    assert_eq!(read_one, Some(one.clone()));
    assert_eq!(read_two, Some(two));

    let mut batch = storage.begin_transaction().await.unwrap();
    batch.delete(CF_IDENTITIES, &one.id).unwrap();
    batch.put(CF_IDENTITIES, &dropped.id, &dropped).unwrap();
    batch.rollback();
    assert!(storage.exists(CF_IDENTITIES, &one.id).await.unwrap());
    assert!(!storage.exists(CF_IDENTITIES, &dropped.id).await.unwrap());
}

/// `get_by_prefix` returns only keys under the prefix; `scan_all` everything.
pub async fn prefix_scans<S: Storage>(storage: Arc<S>) {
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

/// Families with hashed keys still look up, scan in caller-key order and
/// delete by the key a scan returned.
pub async fn hashed_key_families<S: Storage>(storage: Arc<S>) {
    let method = "email:alice@example.com".to_string();
    let identity = Uuid::new_v4();
    storage
        .put(CF_AUTH_LINKS_BY_METHOD, &method, &identity)
        .await
        .unwrap();
    let read: Option<Uuid> = storage.get(CF_AUTH_LINKS_BY_METHOD, &method).await.unwrap();
    assert_eq!(read, Some(identity));

    for (ip, count) in [("ip:10.0.0.2", 8u64), ("ip:10.0.0.1", 7u64)] {
        storage
            .put(CF_RATE_LIMITS, &ip.to_string(), &count)
            .await
            .unwrap();
    }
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

/// `put_if_absent` keeps the first value.
pub async fn put_if_absent<S: Storage>(storage: Arc<S>) {
    let (first, second) = (sample("first"), sample("second"));
    let key = "setup".to_string();
    let cf = CF_OPAQUE_SERVER_SETUP;
    assert!(storage.put_if_absent(cf, &key, &first).await.unwrap());
    assert!(!storage.put_if_absent(cf, &key, &second).await.unwrap());
    let stored: Option<TestData> = storage.get(cf, &key).await.unwrap();
    assert_eq!(stored, Some(first));
}

/// Racing `put_if_absent` calls: exactly one wins and its record is stored.
pub async fn put_if_absent_race<S: Storage + 'static>(storage: Arc<S>) {
    let key = "race".to_string();
    let tasks: Vec<_> = (0..8)
        .map(|i| {
            let (storage, key) = (Arc::clone(&storage), key.clone());
            tokio::spawn(async move {
                let record = sample(&format!("writer-{i}"));
                let won = storage
                    .put_if_absent(CF_OPAQUE_SERVER_SETUP, &key, &record)
                    .await
                    .unwrap();
                (record, won)
            })
        })
        .collect();
    let mut winners = Vec::new();
    for task in tasks {
        let (record, won) = task.await.unwrap();
        if won {
            winners.push(record);
        }
    }
    assert_eq!(winners.len(), 1);
    let stored: Option<TestData> = storage.get(CF_OPAQUE_SERVER_SETUP, &key).await.unwrap();
    assert_eq!(stored, winners.pop());
}

/// Column families outside the schema are refused.
pub async fn unknown_cf_rejected<S: Storage>(storage: Arc<S>) {
    let err = storage.put("not_a_cf", &1u8, &1u8).await.unwrap_err();
    assert!(
        matches!(err, StorageError::InvalidColumnFamily(_)),
        "{err:?}"
    );
}

/// Compare-and-swap succeeds only from the stored value, once.
pub async fn compare_and_swap<S: Storage>(storage: Arc<S>) {
    let (first, second, third) = (sample("first"), sample("second"), sample("third"));
    let key = Uuid::new_v4();
    let cf = CF_REFRESH_TOKENS;
    let absent = storage.compare_and_swap(cf, &key, &first, &second);
    assert!(!absent.await.unwrap(), "swap on an absent key");
    storage.put(cf, &key, &first).await.unwrap();
    let stale = storage.compare_and_swap(cf, &key, &third, &second);
    assert!(!stale.await.unwrap(), "swap from a value not stored");
    let swapped = storage.compare_and_swap(cf, &key, &first, &second);
    assert!(swapped.await.unwrap());
    let stored: Option<TestData> = storage.get(cf, &key).await.unwrap();
    assert_eq!(stored, Some(second));
    let replay = storage.compare_and_swap(cf, &key, &first, &third);
    assert!(!replay.await.unwrap(), "second swap from the same value");
}

/// Racing swaps from one value: exactly one wins.
pub async fn compare_and_swap_race<S: Storage + 'static>(storage: Arc<S>) {
    let key = Uuid::new_v4();
    let start = sample("start");
    storage.put(CF_REFRESH_TOKENS, &key, &start).await.unwrap();
    let tasks: Vec<_> = (0..8)
        .map(|i| {
            let (storage, start) = (Arc::clone(&storage), start.clone());
            tokio::spawn(async move {
                let new = sample(&format!("writer-{i}"));
                storage
                    .compare_and_swap(CF_REFRESH_TOKENS, &key, &start, &new)
                    .await
            })
        })
        .collect();
    let mut wins = 0;
    for task in tasks {
        if task.await.unwrap().unwrap() {
            wins += 1;
        }
    }
    assert_eq!(wins, 1);
}

/// A batch whose insert finds its key taken applies none of its ops.
pub async fn batch_insert<S: Storage>(storage: Arc<S>) {
    let claim = format!("email:{}@example.com", Uuid::new_v4());
    let (first, second) = (sample("first"), sample("second"));
    let mut batch = storage.batch();
    batch
        .insert(CF_AUTH_LINKS_BY_METHOD, &claim, &first.id)
        .unwrap();
    batch.put(CF_IDENTITIES, &first.id, &first).unwrap();
    batch.commit().await.unwrap();

    let mut batch = storage.batch();
    batch.put(CF_IDENTITIES, &second.id, &second).unwrap();
    batch
        .insert(CF_AUTH_LINKS_BY_METHOD, &claim, &second.id)
        .unwrap();
    let err = batch.commit().await.unwrap_err();
    assert!(matches!(err, StorageError::AlreadyExists), "{err}");
    assert!(!storage.exists(CF_IDENTITIES, &second.id).await.unwrap());
    let owner: Option<Uuid> = storage.get(CF_AUTH_LINKS_BY_METHOD, &claim).await.unwrap();
    assert_eq!(owner, Some(first.id));
}

/// Racing batches inserting one key: exactly one commits.
pub async fn batch_insert_race<S: Storage + 'static>(storage: Arc<S>) {
    let claim = format!("email:{}@example.com", Uuid::new_v4());
    let tasks: Vec<_> = (0..8)
        .map(|i| {
            let (storage, claim) = (Arc::clone(&storage), claim.clone());
            tokio::spawn(async move {
                let data = sample(&format!("writer-{i}"));
                let mut batch = storage.batch();
                batch.put(CF_IDENTITIES, &data.id, &data)?;
                batch.insert(CF_AUTH_LINKS_BY_METHOD, &claim, &data.id)?;
                batch.commit().await.map(|()| data.id)
            })
        })
        .collect();
    let mut winners = Vec::new();
    for task in tasks {
        match task.await.unwrap() {
            Ok(id) => winners.push(id),
            Err(e) => assert!(matches!(e, StorageError::AlreadyExists), "{e}"),
        }
    }
    assert_eq!(winners.len(), 1);
    let owner: Option<Uuid> = storage.get(CF_AUTH_LINKS_BY_METHOD, &claim).await.unwrap();
    assert_eq!(owner, Some(winners[0]));
}

/// `compare_and_swap_entry` inserts if absent, replaces and deletes only
/// from the expected state.
pub async fn compare_and_swap_entry<S: Storage>(storage: Arc<S>) {
    let (first, second) = (sample("first"), sample("second"));
    let key = Uuid::new_v4();
    let cf = CF_REFRESH_TOKENS;
    let none: Option<&TestData> = None;
    let swap = |expected: Option<&TestData>, new: Option<&TestData>| {
        let (storage, expected, new) = (Arc::clone(&storage), expected.cloned(), new.cloned());
        async move {
            storage
                .compare_and_swap_entry(cf, &key, expected.as_ref(), new.as_ref())
                .await
                .unwrap()
        }
    };
    assert!(swap(none, none).await, "absence check on an absent key");
    assert!(!swap(Some(&first), Some(&second)).await);
    assert!(swap(none, Some(&first)).await, "insert if absent");
    assert!(
        !swap(none, Some(&second)).await,
        "insert over a present key"
    );
    assert!(
        !swap(Some(&second), none).await,
        "delete from a value not stored"
    );
    assert!(swap(Some(&first), Some(&second)).await);
    let stored: Option<TestData> = storage.get(cf, &key).await.unwrap();
    assert_eq!(stored, Some(second.clone()));
    assert!(swap(Some(&second), none).await, "delete if unchanged");
    assert!(!storage.exists(cf, &key).await.unwrap());
}

/// Racing inserts-if-absent through `compare_and_swap_entry`: one wins.
pub async fn compare_and_swap_entry_race<S: Storage + 'static>(storage: Arc<S>) {
    let key = Uuid::new_v4();
    let tasks: Vec<_> = (0..8)
        .map(|i| {
            let storage = Arc::clone(&storage);
            tokio::spawn(async move {
                let new = sample(&format!("writer-{i}"));
                storage
                    .compare_and_swap_entry(CF_REFRESH_TOKENS, &key, None, Some(&new))
                    .await
                    .unwrap()
            })
        })
        .collect();
    let mut wins = 0;
    for task in tasks {
        if task.await.unwrap() {
            wins += 1;
        }
    }
    assert_eq!(wins, 1);
}

/// Walk every page of `prefix` in `cf`; returns the caller keys seen.
async fn walk_pages<S, K, V>(storage: &S, cf: &str, prefix: &K, limit: usize) -> Vec<Vec<u8>>
where
    S: Storage,
    K: serde::Serialize + Send + Sync,
    V: serde::de::DeserializeOwned + Send,
{
    let (mut seen, mut after) = (Vec::new(), None::<Vec<u8>>);
    for _ in 0..100 {
        let page = storage
            .scan_page::<K, V>(cf, prefix, after.as_deref(), limit)
            .await
            .unwrap();
        assert!(page.entries.len() <= limit);
        seen.extend(page.entries.into_iter().map(|(key, _)| key));
        match page.next {
            Some(next) => after = Some(next),
            None => return seen,
        }
    }
    panic!("paging did not finish");
}

/// Paging a plain family returns each entry once, in key order, the same
/// set as `get_by_prefix`.
pub async fn scan_page_walks_every_entry<S: Storage>(storage: Arc<S>) {
    let (owner, other) = (Uuid::new_v4(), Uuid::new_v4());
    for identity in [owner, owner, owner, owner, owner, other] {
        let key = (identity, Uuid::new_v4());
        storage
            .put(CF_MACHINE_KEYS_BY_IDENTITY, &key, &())
            .await
            .unwrap();
    }
    let cf = CF_MACHINE_KEYS_BY_IDENTITY;
    let all: Vec<(Vec<u8>, ())> = storage.get_by_prefix(cf, &owner).await.unwrap();
    let mut expected: Vec<Vec<u8>> = all.into_iter().map(|(key, _)| key).collect();
    expected.sort();
    for limit in [1, 2, 5, 6, 100] {
        assert_eq!(
            walk_pages::<_, _, ()>(storage.as_ref(), cf, &owner, limit).await,
            expected
        );
    }
    assert_eq!(
        walk_pages::<_, _, ()>(storage.as_ref(), cf, &(), 4)
            .await
            .len(),
        6
    );
}

/// Paging a hashed-key family still returns each matching entry once.
pub async fn scan_page_hashed_family<S: Storage>(storage: Arc<S>) {
    for i in 0..5 {
        let key = format!("ip:10.0.0.{i}");
        storage
            .put(CF_RATE_LIMITS, &key, &(i as u64))
            .await
            .unwrap();
    }
    storage
        .put(CF_RATE_LIMITS, &"id:someone".to_string(), &9u64)
        .await
        .unwrap();
    let mut seen: Vec<String> = walk_pages::<_, _, u64>(storage.as_ref(), CF_RATE_LIMITS, &(), 2)
        .await
        .iter()
        .map(|key| bincode::deserialize(key).unwrap())
        .collect();
    seen.sort();
    assert_eq!(seen.len(), 6);
    assert_eq!(seen[0], "id:someone");
    let page = storage
        .scan_page::<_, u64>(CF_RATE_LIMITS, &(), None, 100)
        .await
        .unwrap();
    assert_eq!((page.entries.len(), page.next), (6, None));
}
