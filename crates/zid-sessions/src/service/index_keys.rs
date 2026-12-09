//! Key layouts of the session service's secondary indexes.
//!
//! Both indexes are written with a `Vec<u8>` key, which bincode stores as an
//! 8-byte little-endian length followed by the bytes. That is the format of
//! every row already in the live database, so it is kept as is; the search
//! prefixes below reproduce the length word so prefix scans match those rows.
//!
//! - `sessions_by_identity`: `32u64 LE || identity_id || session_id`, empty value.
//! - `refresh_tokens_by_family`: `20u64 LE || token_family_id || generation BE`,
//!   value = the refresh token's SHA-256 hash.
//!
//! Scans return keys in this stored (bincode) form, length word included.

use uuid::Uuid;

/// Bytes after the bincode length word of a `sessions_by_identity` key.
const SESSION_INDEX_KEY_LEN: u64 = 32;
/// Bytes after the bincode length word of a `refresh_tokens_by_family` key.
const FAMILY_INDEX_KEY_LEN: u64 = 20;
/// Size of bincode's length word for a `Vec<u8>`.
const LENGTH_WORD: usize = 8;

/// Key of the `sessions_by_identity` row for one session.
pub(super) fn session_index_key(identity_id: Uuid, session_id: Uuid) -> Vec<u8> {
    let mut key = Vec::with_capacity(32);
    key.extend_from_slice(identity_id.as_bytes());
    key.extend_from_slice(session_id.as_bytes());
    key
}

/// Prefix (serialized by bincode to the stored form) of every
/// `sessions_by_identity` row of `identity_id`.
pub(super) fn session_index_prefix(identity_id: Uuid) -> (u64, [u8; 16]) {
    (SESSION_INDEX_KEY_LEN, *identity_id.as_bytes())
}

/// Session id of a scanned `sessions_by_identity` key, if it has the layout.
pub(super) fn session_id_from_index_key(stored_key: &[u8]) -> Option<Uuid> {
    if stored_key.len() != LENGTH_WORD + 32 {
        return None;
    }
    let session_start = LENGTH_WORD + 16;
    Uuid::from_slice(stored_key.get(session_start..)?).ok()
}

/// Key of the `refresh_tokens_by_family` row for one generation.
pub(super) fn family_index_key(token_family_id: Uuid, generation: u32) -> Vec<u8> {
    let mut key = Vec::with_capacity(20);
    key.extend_from_slice(token_family_id.as_bytes());
    key.extend_from_slice(&generation.to_be_bytes());
    key
}

/// Prefix (serialized by bincode to the stored form) of every
/// `refresh_tokens_by_family` row of `token_family_id`.
pub(super) fn family_index_prefix(token_family_id: Uuid) -> (u64, [u8; 16]) {
    (FAMILY_INDEX_KEY_LEN, *token_family_id.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starts_with(key: &[u8], prefix: &(u64, [u8; 16])) -> bool {
        key.starts_with(&bincode::serialize(prefix).unwrap())
    }

    #[test]
    fn session_prefix_matches_its_identity_only() {
        let (identity, other, session) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let stored = bincode::serialize(&session_index_key(identity, session)).unwrap();
        assert!(starts_with(&stored, &session_index_prefix(identity)));
        assert!(!starts_with(&stored, &session_index_prefix(other)));
        assert_eq!(session_id_from_index_key(&stored), Some(session));
    }

    #[test]
    fn family_prefix_matches_its_family_only() {
        let (family, other) = (Uuid::new_v4(), Uuid::new_v4());
        let stored = bincode::serialize(&family_index_key(family, 7)).unwrap();
        assert!(starts_with(&stored, &family_index_prefix(family)));
        assert!(!starts_with(&stored, &family_index_prefix(other)));
    }

    #[test]
    fn malformed_session_index_keys_are_rejected() {
        assert_eq!(session_id_from_index_key(&[0; 39]), None);
        assert_eq!(session_id_from_index_key(&[0; 41]), None);
    }
}
