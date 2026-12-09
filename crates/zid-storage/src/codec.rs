//! Mapping between logical records and the bytes a backend stores.
//!
//! - Plain column families keep the bincode key as the stored key.
//! - Hashed column families ([`crate::column_families::HASHED_KEY_COLUMN_FAMILIES`])
//!   store `HMAC-SHA256(lookup_key, len(cf) || cf || key)` and keep the
//!   original key inside the sealed value: `len(key) u32 BE || key || value`.
//! - Every value is sealed with associated data `len(cf) || cf || stored_key`,
//!   so a sealed value only opens under the row it was written to.

use crate::cipher::StorageCipher;
use crate::column_families::{is_hashed_key_column_family, is_known_column_family};
use crate::errors::{Result, StorageError};

/// A record read back from a backend.
pub(crate) struct OpenedRecord {
    /// The caller's key (bincode bytes), recovered for hashed column families.
    pub key: Vec<u8>,
    /// The caller's value (bincode bytes).
    pub value: Vec<u8>,
}

/// Seals, opens and keys records with one [`StorageCipher`].
#[derive(Debug)]
pub(crate) struct RecordCodec {
    cipher: StorageCipher,
}

impl RecordCodec {
    pub fn new(cipher: StorageCipher) -> Self {
        Self { cipher }
    }

    /// Reject column families outside the schema.
    pub fn check_cf(cf: &str) -> Result<()> {
        if is_known_column_family(cf) {
            Ok(())
        } else {
            Err(StorageError::InvalidColumnFamily(cf.to_owned()))
        }
    }

    /// The key a backend stores for `key` in `cf`.
    pub fn stored_key(&self, cf: &str, key: &[u8]) -> Result<Vec<u8>> {
        Self::check_cf(cf)?;
        if !is_hashed_key_column_family(cf) {
            return Ok(key.to_vec());
        }
        let mut input = cf_prefix(cf)?;
        input.extend_from_slice(key);
        Ok(self.cipher.lookup_hash(&input)?.to_vec())
    }

    /// Seal `value` for the row (`cf`, `stored_key`) that holds `key`.
    pub fn seal(&self, cf: &str, key: &[u8], stored_key: &[u8], value: &[u8]) -> Result<Vec<u8>> {
        let aad = row_aad(cf, stored_key)?;
        if !is_hashed_key_column_family(cf) {
            return self.cipher.seal(value, &aad);
        }
        let key_len = u32::try_from(key.len())
            .map_err(|_| StorageError::Serialization(format!("key too long in {cf}")))?;
        let mut plaintext = Vec::with_capacity(4 + key.len() + value.len());
        plaintext.extend_from_slice(&key_len.to_be_bytes());
        plaintext.extend_from_slice(key);
        plaintext.extend_from_slice(value);
        self.cipher.seal(&plaintext, &aad)
    }

    /// Open the sealed value stored at (`cf`, `stored_key`).
    pub fn open(&self, cf: &str, stored_key: &[u8], sealed: &[u8]) -> Result<OpenedRecord> {
        let aad = row_aad(cf, stored_key)?;
        let plaintext = self
            .cipher
            .open(sealed, &aad)
            .map_err(|e| StorageError::Crypto(format!("{cf}: {e}")))?;
        if !is_hashed_key_column_family(cf) {
            return Ok(OpenedRecord {
                key: stored_key.to_vec(),
                value: plaintext,
            });
        }
        split_hashed_plaintext(cf, &plaintext)
    }

    /// Open a row of hashed family `cf` that may predate key hashing.
    ///
    /// Returns the record and whether the row is legacy, i.e. stored under
    /// its plain key with a bare value. Both formats share the same associated
    /// data, so a row counts as current only when its embedded key hashes to
    /// `stored_key`; a legacy row cannot pass that check.
    pub fn open_maybe_legacy(
        &self,
        cf: &str,
        stored_key: &[u8],
        sealed: &[u8],
    ) -> Result<(OpenedRecord, bool)> {
        let aad = row_aad(cf, stored_key)?;
        let plaintext = self
            .cipher
            .open(sealed, &aad)
            .map_err(|e| StorageError::Crypto(format!("{cf}: {e}")))?;
        if let Ok(record) = split_hashed_plaintext(cf, &plaintext) {
            if self.stored_key(cf, &record.key)? == stored_key {
                return Ok((record, false));
            }
        }
        let legacy = OpenedRecord {
            key: stored_key.to_vec(),
            value: plaintext,
        };
        Ok((legacy, true))
    }

    /// Seal `value` the way rows were written before `cf` was hashed.
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn seal_legacy(&self, cf: &str, plain_key: &[u8], value: &[u8]) -> Result<Vec<u8>> {
        self.cipher.seal(value, &row_aad(cf, plain_key)?)
    }
}

fn split_hashed_plaintext(cf: &str, plaintext: &[u8]) -> Result<OpenedRecord> {
    let malformed = || StorageError::Deserialization(format!("{cf}: malformed hashed-key record"));
    let len_bytes: [u8; 4] = plaintext
        .get(..4)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(malformed)?;
    let key_end = usize::try_from(u32::from_be_bytes(len_bytes))
        .ok()
        .and_then(|len| len.checked_add(4))
        .filter(|end| *end <= plaintext.len())
        .ok_or_else(malformed)?;
    Ok(OpenedRecord {
        key: plaintext[4..key_end].to_vec(),
        value: plaintext[key_end..].to_vec(),
    })
}

fn cf_prefix(cf: &str) -> Result<Vec<u8>> {
    let len =
        u16::try_from(cf.len()).map_err(|_| StorageError::InvalidColumnFamily(cf.to_owned()))?;
    let mut prefix = Vec::with_capacity(2 + cf.len());
    prefix.extend_from_slice(&len.to_be_bytes());
    prefix.extend_from_slice(cf.as_bytes());
    Ok(prefix)
}

fn row_aad(cf: &str, stored_key: &[u8]) -> Result<Vec<u8>> {
    let mut aad = cf_prefix(cf)?;
    aad.extend_from_slice(stored_key);
    Ok(aad)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::column_families::{CF_AUTH_LINKS_BY_METHOD, CF_IDENTITIES, CF_SESSIONS};

    fn codec() -> RecordCodec {
        RecordCodec::new(StorageCipher::from_master_key(&[3u8; 32]).unwrap())
    }

    #[test]
    fn plain_cf_keeps_key_and_round_trips() {
        let codec = codec();
        let stored = codec.stored_key(CF_IDENTITIES, b"id-1").unwrap();
        assert_eq!(stored, b"id-1");
        let sealed = codec
            .seal(CF_IDENTITIES, b"id-1", &stored, b"value")
            .unwrap();
        let opened = codec.open(CF_IDENTITIES, &stored, &sealed).unwrap();
        assert_eq!(
            (opened.key, opened.value),
            (b"id-1".to_vec(), b"value".to_vec())
        );
    }

    #[test]
    fn hashed_cf_hides_key_and_recovers_it() {
        let codec = codec();
        let key = b"email:alice@example.com";
        let stored = codec.stored_key(CF_AUTH_LINKS_BY_METHOD, key).unwrap();
        assert_eq!(stored.len(), 32);
        assert!(!stored.windows(5).any(|w| w == b"alice"));
        let sealed = codec
            .seal(CF_AUTH_LINKS_BY_METHOD, key, &stored, b"v")
            .unwrap();
        let opened = codec
            .open(CF_AUTH_LINKS_BY_METHOD, &stored, &sealed)
            .unwrap();
        assert_eq!((opened.key, opened.value), (key.to_vec(), b"v".to_vec()));
    }

    #[test]
    fn value_does_not_open_under_another_row() {
        let codec = codec();
        let sealed = codec.seal(CF_IDENTITIES, b"a", b"a", b"v").unwrap();
        assert!(codec.open(CF_IDENTITIES, b"b", &sealed).is_err());
        assert!(codec.open(CF_SESSIONS, b"a", &sealed).is_err());
    }

    #[test]
    fn unknown_cf_is_rejected() {
        let err = codec().stored_key("no_such_cf", b"k").unwrap_err();
        assert!(matches!(err, StorageError::InvalidColumnFamily(_)));
    }

    #[test]
    fn malformed_hashed_plaintext_is_an_error() {
        assert!(split_hashed_plaintext("cf", &[0, 0]).is_err());
        assert!(split_hashed_plaintext("cf", &[0, 0, 0, 9, 1]).is_err());
    }

    #[test]
    fn legacy_plain_key_row_is_told_apart_from_hashed_row() {
        let codec = codec();
        let cf = CF_AUTH_LINKS_BY_METHOD;
        let key = b"email:alice@example.com";
        let legacy = codec.seal_legacy(cf, key, b"v").unwrap();
        let (record, is_legacy) = codec.open_maybe_legacy(cf, key, &legacy).unwrap();
        assert!(is_legacy);
        assert_eq!((record.key, record.value), (key.to_vec(), b"v".to_vec()));

        let stored = codec.stored_key(cf, key).unwrap();
        let current = codec.seal(cf, key, &stored, b"v").unwrap();
        let (record, is_legacy) = codec.open_maybe_legacy(cf, &stored, &current).unwrap();
        assert!(!is_legacy);
        assert_eq!((record.key, record.value), (key.to_vec(), b"v".to_vec()));
    }

    #[test]
    fn legacy_value_that_looks_length_prefixed_stays_legacy() {
        let codec = codec();
        let cf = CF_AUTH_LINKS_BY_METHOD;
        let key = b"email:bob@example.com";
        let value = [0, 0, 0, 1, b'x', b'y'];
        let legacy = codec.seal_legacy(cf, key, &value).unwrap();
        let (record, is_legacy) = codec.open_maybe_legacy(cf, key, &legacy).unwrap();
        assert!(is_legacy);
        assert_eq!(record.value, value.to_vec());
    }
}
