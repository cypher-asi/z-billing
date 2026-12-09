//! Unit tests for the key ring's selection and validity rules.

use super::*;

const GRACE: u64 = 1_020;

fn key(epoch: u64, created_at: u64, status: KeyStatus) -> JwtSigningKey {
    JwtSigningKey {
        key_id: [epoch as u8; 16],
        epoch,
        private_key_encrypted: Vec::new(),
        private_key_nonce: [0; 24],
        public_key: [epoch as u8; 32],
        created_at,
        expires_at: None,
        status,
    }
}

fn row(epoch: u64, created_at: u64, status: KeyStatus) -> (Vec<u8>, JwtSigningKey) {
    (
        epoch_storage_key(epoch).into_bytes(),
        key(epoch, created_at, status),
    )
}

fn ring(rows: Vec<(Vec<u8>, JwtSigningKey)>) -> KeyRing {
    KeyRing::from_rows(rows, Instant::now())
}

#[test]
fn kids_round_trip_through_epochs() {
    assert_eq!(kid_for_epoch(7), "key_epoch_7");
    assert_eq!(epoch_from_kid("key_epoch_7"), Some(7));
    assert_eq!(epoch_from_kid("key_epoch_"), None);
    assert_eq!(epoch_from_kid("other_7"), None);
    assert_eq!(epoch_storage_key(3), "epoch:00000000000000000003");
}

#[test]
fn current_key_is_the_highest_epoch_not_retired() {
    let ring = ring(vec![
        row(0, 100, KeyStatus::Rotating),
        row(1, 200, KeyStatus::Active),
        row(2, 300, KeyStatus::Retired),
    ]);
    assert_eq!(ring.current_epoch(), Some(1));
    assert_eq!(ring.next_epoch(), 3);
    assert!(ring.is_newer_than_current(2));
    assert!(!ring.is_newer_than_current(1));
}

#[test]
fn an_empty_ring_has_no_current_key_and_needs_reload() {
    let ring = ring(Vec::new());
    assert_eq!(ring.current_epoch(), None);
    assert_eq!(ring.next_epoch(), 0);
    assert!(ring.needs_reload(Instant::now()));
}

#[test]
fn previous_key_is_valid_until_its_successor_is_grace_old() {
    let ring = ring(vec![
        row(0, 100, KeyStatus::Active),
        row(1, 1_000, KeyStatus::Active),
    ]);
    assert!(
        ring.is_valid(1, u64::MAX, GRACE),
        "current key never expires"
    );
    assert!(ring.is_valid(0, 1_000 + GRACE - 1, GRACE));
    assert!(!ring.is_valid(0, 1_000 + GRACE, GRACE));
    assert!(!ring.is_valid(5, 0, GRACE), "unknown epoch");
}

#[test]
fn retired_keys_are_never_valid() {
    let ring = ring(vec![
        row(0, 100, KeyStatus::Retired),
        row(1, 1_000, KeyStatus::Active),
    ]);
    assert!(!ring.is_valid(0, 1_000, GRACE));
    assert_eq!(
        ring.removable_storage_keys(1_000, GRACE),
        vec![epoch_storage_key(0).into_bytes()]
    );
}

#[test]
fn removable_keys_exclude_current_and_valid_ones() {
    let ring = ring(vec![
        row(0, 100, KeyStatus::Active),
        row(1, 1_000, KeyStatus::Active),
        row(2, 5_000, KeyStatus::Active),
    ]);
    let now = 5_000 + GRACE - 1;
    let valid: Vec<u64> = ring.valid_keys(now, GRACE).map(|e| e.key.epoch).collect();
    assert_eq!(valid, vec![1, 2]);
    assert_eq!(
        ring.removable_storage_keys(now, GRACE),
        vec![epoch_storage_key(0).into_bytes()]
    );
    assert_eq!(ring.removable_storage_keys(now + 1, GRACE).len(), 2);
}

#[test]
fn duplicate_rows_of_an_epoch_keep_the_earliest_and_remove_all() {
    let legacy = (b"legacy".to_vec(), key(0, 50, KeyStatus::Rotating));
    let ring = ring(vec![
        row(0, 100, KeyStatus::Active),
        legacy,
        row(1, 1_000, KeyStatus::Active),
    ]);
    let entry = ring.get(0).unwrap();
    assert_eq!(entry.storage_key, b"legacy".to_vec());
    assert_eq!(entry.key.created_at, 50);
    let mut removable = ring.removable_storage_keys(1_000 + GRACE, GRACE);
    removable.sort();
    assert_eq!(
        removable,
        vec![epoch_storage_key(0).into_bytes(), b"legacy".to_vec()]
    );
}

#[test]
fn forced_reloads_are_rate_limited_and_only_for_newer_epochs() {
    let start = Instant::now();
    let mut ring = ring(vec![row(0, 100, KeyStatus::Active)]);
    assert!(!ring.try_claim_forced_reload(0, start), "known epoch");
    assert!(ring.try_claim_forced_reload(1, start));
    assert!(!ring.try_claim_forced_reload(1, start + Duration::from_millis(500)));
    assert!(ring.try_claim_forced_reload(1, start + Duration::from_secs(1)));
}

#[test]
fn an_older_scan_does_not_replace_a_newer_one() {
    let start = Instant::now();
    let later = start + Duration::from_secs(5);
    let mut ring = KeyRing::from_rows(vec![row(1, 1_000, KeyStatus::Active)], later);
    ring.replace_with(KeyRing::from_rows(
        vec![row(0, 100, KeyStatus::Active)],
        start,
    ));
    assert_eq!(ring.current_epoch(), Some(1));
    assert!(!ring.needs_reload(later));
    assert!(ring.needs_reload(later + Duration::from_secs(KEY_RELOAD_INTERVAL_SECS)));
}
