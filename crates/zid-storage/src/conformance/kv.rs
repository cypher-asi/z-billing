//! Byte-level checks on a [`KvBackend`].

use crate::backend::{BatchOp, KvBackend};
use crate::column_families::{CF_IDENTITIES, CF_MACHINE_KEYS, CF_OPAQUE_SERVER_SETUP};
use crate::errors::StorageError;
use std::sync::Arc;

type Rows = Vec<(Vec<u8>, Vec<u8>)>;

fn keys(rows: Rows) -> Vec<Vec<u8>> {
    rows.into_iter().map(|(key, _)| key).collect()
}

/// Get, put, overwrite, exists and delete of one key.
pub async fn kv_put_get_exists_delete(backend: Arc<dyn KvBackend>) {
    let (cf, key) = (CF_IDENTITIES, b"key-1".as_slice());
    assert_eq!(backend.get(cf, key).await.unwrap(), None);
    assert!(!backend.exists(cf, key).await.unwrap());

    backend.put(cf, key, b"first").await.unwrap();
    assert_eq!(backend.get(cf, key).await.unwrap(), Some(b"first".to_vec()));
    assert!(backend.exists(cf, key).await.unwrap());

    backend.put(cf, key, b"second").await.unwrap();
    assert_eq!(
        backend.get(cf, key).await.unwrap(),
        Some(b"second".to_vec())
    );

    backend.delete(cf, key).await.unwrap();
    assert_eq!(backend.get(cf, key).await.unwrap(), None);
    assert!(!backend.exists(cf, key).await.unwrap());
    backend.delete(cf, key).await.unwrap();
}

/// The same key in two column families is two rows.
pub async fn kv_column_families_are_separate(backend: Arc<dyn KvBackend>) {
    backend.put(CF_IDENTITIES, b"k", b"a").await.unwrap();
    backend.put(CF_MACHINE_KEYS, b"k", b"b").await.unwrap();
    assert_eq!(
        backend.get(CF_IDENTITIES, b"k").await.unwrap(),
        Some(b"a".to_vec())
    );
    backend.delete(CF_MACHINE_KEYS, b"k").await.unwrap();
    assert!(backend.exists(CF_IDENTITIES, b"k").await.unwrap());
    assert_eq!(
        backend.scan_prefix(CF_MACHINE_KEYS, &[]).await.unwrap(),
        vec![]
    );
}

/// Prefix scans stop at the right bound, including `0xFF` prefixes, return
/// keys in bytewise order and never cross column families.
pub async fn kv_prefix_scan_bounds(backend: Arc<dyn KvBackend>) {
    let cf = CF_IDENTITIES;
    let stored: [&[u8]; 8] = [
        &[0x02],
        &[0x01, 0xFF, 0x00],
        &[0x01, 0xFE],
        &[0x01, 0xFF],
        &[0x01],
        &[0xFF, 0xFF],
        &[0xFF],
        &[0xFF, 0x00],
    ];
    for key in stored {
        backend.put(cf, key, b"v").await.unwrap();
    }
    backend
        .put(CF_MACHINE_KEYS, &[0x01, 0xFF], b"other")
        .await
        .unwrap();

    let under = |prefix: &'static [u8]| {
        let backend = Arc::clone(&backend);
        async move { keys(backend.scan_prefix(cf, prefix).await.unwrap()) }
    };
    assert_eq!(
        under(&[0x01, 0xFF]).await,
        vec![vec![0x01, 0xFF], vec![0x01, 0xFF, 0x00]]
    );
    assert_eq!(
        under(&[0xFF]).await,
        vec![vec![0xFF], vec![0xFF, 0x00], vec![0xFF, 0xFF]]
    );
    assert_eq!(under(&[0xFF, 0xFF]).await, vec![vec![0xFF, 0xFF]]);
    assert_eq!(under(&[0x03]).await, Vec::<Vec<u8>>::new());

    let mut sorted: Vec<Vec<u8>> = stored.iter().map(|k| k.to_vec()).collect();
    sorted.sort();
    assert_eq!(under(&[]).await, sorted);
}

/// A batch applies every op, in order, across column families.
pub async fn kv_batch_applies_every_op(backend: Arc<dyn KvBackend>) {
    backend.put(CF_IDENTITIES, b"old", b"1").await.unwrap();
    let put = |cf: &str, key: &[u8], value: &[u8]| BatchOp::Put {
        cf: cf.to_owned(),
        key: key.to_vec(),
        value: value.to_vec(),
    };
    let delete = |cf: &str, key: &[u8]| BatchOp::Delete {
        cf: cf.to_owned(),
        key: key.to_vec(),
    };
    let ops = vec![
        put(CF_IDENTITIES, b"new", b"2"),
        delete(CF_IDENTITIES, b"old"),
        put(CF_MACHINE_KEYS, b"m", b"3"),
        put(CF_IDENTITIES, b"twice", b"first"),
        put(CF_IDENTITIES, b"twice", b"last"),
        put(CF_IDENTITIES, b"gone", b"x"),
        delete(CF_IDENTITIES, b"gone"),
        delete(CF_IDENTITIES, b"never-existed"),
    ];
    backend.write_batch(ops).await.unwrap();

    let get = |cf: &'static str, key: &'static [u8]| {
        let backend = Arc::clone(&backend);
        async move { backend.get(cf, key).await.unwrap() }
    };
    assert_eq!(get(CF_IDENTITIES, b"new").await, Some(b"2".to_vec()));
    assert_eq!(get(CF_IDENTITIES, b"old").await, None);
    assert_eq!(get(CF_MACHINE_KEYS, b"m").await, Some(b"3".to_vec()));
    assert_eq!(get(CF_IDENTITIES, b"twice").await, Some(b"last".to_vec()));
    assert_eq!(get(CF_IDENTITIES, b"gone").await, None);
    backend.write_batch(Vec::new()).await.unwrap();
}

/// Of many concurrent `put_if_absent` calls on one key exactly one wins, and
/// its value is the one stored.
pub async fn kv_put_if_absent_one_winner(backend: Arc<dyn KvBackend>) {
    let tasks: Vec<_> = (0u8..16)
        .map(|i| {
            let backend = Arc::clone(&backend);
            tokio::spawn(async move {
                let won = backend
                    .put_if_absent(CF_OPAQUE_SERVER_SETUP, b"setup", &[i])
                    .await
                    .unwrap();
                (i, won)
            })
        })
        .collect();
    let mut winners = Vec::new();
    for task in tasks {
        let (i, won) = task.await.unwrap();
        if won {
            winners.push(i);
        }
    }
    assert_eq!(winners.len(), 1, "winners: {winners:?}");
    let stored = backend.get(CF_OPAQUE_SERVER_SETUP, b"setup").await.unwrap();
    assert_eq!(stored, Some(vec![winners[0]]));
}

/// Compare-and-swap replaces only the exact expected bytes.
pub async fn kv_compare_and_swap(backend: Arc<dyn KvBackend>) {
    let (cf, key) = (CF_IDENTITIES, b"cas".as_slice());
    assert!(!backend.compare_and_swap(cf, key, b"1", b"2").await.unwrap());
    assert!(
        !backend.exists(cf, key).await.unwrap(),
        "swap created a row"
    );

    backend.put(cf, key, b"1").await.unwrap();
    assert!(!backend.compare_and_swap(cf, key, b"0", b"2").await.unwrap());
    assert!(!backend
        .compare_and_swap(cf, key, b"1\0", b"2")
        .await
        .unwrap());
    assert!(backend.compare_and_swap(cf, key, b"1", b"2").await.unwrap());
    assert_eq!(backend.get(cf, key).await.unwrap(), Some(b"2".to_vec()));
    assert!(!backend.compare_and_swap(cf, key, b"1", b"3").await.unwrap());
}

/// Of many concurrent swaps from one value exactly one wins.
pub async fn kv_compare_and_swap_one_winner(backend: Arc<dyn KvBackend>) {
    let (cf, key) = (CF_IDENTITIES, b"race".as_slice());
    backend.put(cf, key, b"start").await.unwrap();
    let tasks: Vec<_> = (0u8..16)
        .map(|i| {
            let backend = Arc::clone(&backend);
            tokio::spawn(async move {
                backend
                    .compare_and_swap(cf, b"race", b"start", &[i])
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

/// A batch whose `Insert` finds its key taken fails with `AlreadyExists`
/// and applies none of its ops; one on a free key applies like a put.
pub async fn kv_batch_insert_is_all_or_nothing(backend: Arc<dyn KvBackend>) {
    let insert = |key: &[u8], value: &[u8]| BatchOp::Insert {
        cf: CF_IDENTITIES.to_owned(),
        key: key.to_vec(),
        value: value.to_vec(),
    };
    let put = |key: &[u8]| BatchOp::Put {
        cf: CF_MACHINE_KEYS.to_owned(),
        key: key.to_vec(),
        value: b"side".to_vec(),
    };
    backend
        .write_batch(vec![insert(b"claim", b"first"), put(b"a")])
        .await
        .unwrap();
    assert_eq!(
        backend.get(CF_IDENTITIES, b"claim").await.unwrap(),
        Some(b"first".to_vec())
    );

    let err = backend
        .write_batch(vec![put(b"b"), insert(b"claim", b"second")])
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::AlreadyExists), "{err:?}");
    assert!(!backend.exists(CF_MACHINE_KEYS, b"b").await.unwrap());
    assert_eq!(
        backend.get(CF_IDENTITIES, b"claim").await.unwrap(),
        Some(b"first".to_vec())
    );
}
