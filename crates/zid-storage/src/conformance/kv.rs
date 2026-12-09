//! Byte-level checks on a [`KvBackend`].

use crate::backend::{BatchOp, KvBackend};
use crate::column_families::{CF_IDENTITIES, CF_MACHINE_KEYS, CF_OPAQUE_SERVER_SETUP};
use crate::errors::StorageError;
use std::sync::Arc;

type Rows = Vec<(Vec<u8>, Vec<u8>)>;
type SwapCase = (&'static [u8], Option<&'static [u8]>, bool);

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
    let cas = |expected: Option<&'static [u8]>, new: Option<&'static [u8]>| {
        let backend = Arc::clone(&backend);
        async move {
            backend
                .compare_and_swap(cf, b"cas", expected, new)
                .await
                .unwrap()
        }
    };
    assert!(!cas(Some(b"1"), Some(b"2")).await, "swap on an absent key");
    assert!(
        !backend.exists(cf, key).await.unwrap(),
        "swap created a row"
    );
    assert!(cas(None, None).await, "absence check on an absent key");

    assert!(cas(None, Some(b"1")).await, "insert if absent");
    assert!(!cas(None, Some(b"x")).await, "insert over a present key");
    assert!(!cas(None, None).await, "absence check on a present key");
    assert!(!cas(Some(b"0"), Some(b"2")).await);
    assert!(!cas(Some(b"1\0"), Some(b"2")).await);
    assert!(cas(Some(b"1"), Some(b"2")).await);
    assert_eq!(backend.get(cf, key).await.unwrap(), Some(b"2".to_vec()));
    assert!(
        !cas(Some(b"1"), Some(b"3")).await,
        "swap from a replaced value"
    );

    assert!(
        !cas(Some(b"1"), None).await,
        "delete from a value not stored"
    );
    assert!(backend.exists(cf, key).await.unwrap());
    assert!(cas(Some(b"2"), None).await, "delete if unchanged");
    assert!(!backend.exists(cf, key).await.unwrap());
}

/// Of many concurrent swaps from one state exactly one wins, for a replace,
/// an insert if absent and a delete if unchanged alike.
pub async fn kv_compare_and_swap_one_winner(backend: Arc<dyn KvBackend>) {
    let start: &'static [u8] = b"start";
    // (key, expected state, whether the swap writes a new value)
    let cases: [SwapCase; 3] = [
        (b"replace", Some(start), true),
        (b"insert", None, true),
        (b"delete", Some(start), false),
    ];
    for (key, expected, write) in cases {
        if let Some(value) = expected {
            backend.put(CF_IDENTITIES, key, value).await.unwrap();
        }
        let tasks: Vec<_> = (0u8..16)
            .map(|i| {
                let backend = Arc::clone(&backend);
                tokio::spawn(async move {
                    let new = [i];
                    let new = write.then_some(&new[..]);
                    backend
                        .compare_and_swap(CF_IDENTITIES, key, expected, new)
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
        assert_eq!(wins, 1, "{}", String::from_utf8_lossy(key));
    }
}

/// Paged scans return every entry of the prefix exactly once, in order,
/// at most `limit` per page, and honour `start_after` outside the prefix.
pub async fn kv_scan_prefix_page(backend: Arc<dyn KvBackend>) {
    let cf = CF_IDENTITIES;
    let mut expected = Vec::new();
    for i in 0u8..7 {
        let key = vec![0x01, 0xFF, i];
        backend.put(cf, &key, &[i]).await.unwrap();
        expected.push(key);
    }
    for key in [&[0x01, 0xFE][..], &[0x02], &[0x01]] {
        backend.put(cf, key, b"outside").await.unwrap();
    }
    backend
        .put(CF_MACHINE_KEYS, &[0x01, 0xFF, 0], b"x")
        .await
        .unwrap();

    let prefix = [0x01, 0xFF];
    let (mut seen, mut after) = (Vec::new(), None::<Vec<u8>>);
    loop {
        let page = backend
            .scan_prefix_page(cf, &prefix, after.as_deref(), 3)
            .await
            .unwrap();
        assert!(page.len() <= 3);
        let done = page.len() < 3;
        after = page.last().map(|(key, _)| key.clone()).or(after);
        seen.extend(page.into_iter().map(|(key, _)| key));
        if done {
            break;
        }
    }
    assert_eq!(seen, expected);

    let page = |after: &'static [u8], limit| {
        let backend = Arc::clone(&backend);
        async move {
            keys(
                backend
                    .scan_prefix_page(cf, &prefix, Some(after), limit)
                    .await
                    .unwrap(),
            )
        }
    };
    assert_eq!(
        page(&[0x00], 2).await,
        expected[..2].to_vec(),
        "cursor before the prefix"
    );
    assert_eq!(
        page(&[0x02], 2).await,
        Vec::<Vec<u8>>::new(),
        "cursor after the prefix"
    );
    assert_eq!(page(&[0x01, 0xFF, 5], 9).await, vec![expected[6].clone()]);
    assert_eq!(
        page(&[0x01, 0xFF], 0).await,
        Vec::<Vec<u8>>::new(),
        "limit 0"
    );
    let all = backend.scan_prefix_page(cf, &[], None, 100).await.unwrap();
    assert_eq!(all.len(), 10, "empty prefix pages the whole family");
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
