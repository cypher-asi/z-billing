//! One storage test suite, run on every backend.
//!
//! Three groups of checks:
//!
//! - [`kv`]: byte-level behavior of a [`KvBackend`] (bounds, `0xFF`
//!   prefixes, batches, concurrent `put_if_absent` and compare-and-swap with
//!   one winner each).
//! - [`typed`]: behavior of the typed [`Storage`] trait. Every backend runs it
//!   under [`EncryptedStorage`]; a `Storage` that is not built on a
//!   `KvBackend` runs it directly with [`storage_conformance!`].
//! - [`sealed`]: what [`EncryptedStorage`] guarantees on top of a backend
//!   (no plaintext at rest, rows bound to their key, legacy key migration).
//!
//! A backend joins the suite with one macro call, which expands to one
//! `#[tokio::test]` per check, so a check added here runs on every backend:
//!
//! ```ignore
//! async fn backend() -> zid_storage::conformance::Fixture<dyn zid_storage::KvBackend> {
//!     zid_storage::conformance::Fixture::new(std::sync::Arc::new(MyBackend::new()))
//! }
//! zid_storage::kv_backend_conformance!(my_backend, backend);
//! ```
//!
//! The constructor is called once per test and must return an empty store.
//! The calling crate needs `tokio` (with the multi-thread runtime) as a
//! dependency, because the expanded tests use `#[tokio::test]`.

pub mod kv;
pub mod sealed;
pub mod typed;

use crate::backend::KvBackend;
use crate::cipher::StorageCipher;
use crate::encrypted::EncryptedStorage;
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::sync::Arc;

#[cfg(doc)]
use crate::traits::Storage;

/// A store under test plus whatever must outlive it (a temporary directory,
/// a container handle).
pub struct Fixture<T: ?Sized> {
    target: Arc<T>,
    _guard: Option<Box<dyn Any + Send + Sync>>,
}

impl<T: ?Sized> Fixture<T> {
    /// A store that needs nothing else kept alive.
    pub fn new(target: Arc<T>) -> Self {
        Self {
            target,
            _guard: None,
        }
    }

    /// A store that is only valid while `guard` lives.
    pub fn with_guard<G: Any + Send + Sync>(target: Arc<T>, guard: G) -> Self {
        Self {
            target,
            _guard: Some(Box::new(guard)),
        }
    }

    /// Shared handle to the store.
    pub fn shared(&self) -> Arc<T> {
        Arc::clone(&self.target)
    }
}

/// Master key of [`conformance_cipher`]; tests only.
pub const CONFORMANCE_MASTER_KEY: [u8; 32] = [0x42; 32];

/// The cipher the suite seals records with.
pub fn conformance_cipher() -> StorageCipher {
    // A 32-byte master key always derives; failure would be a bug in the
    // key schedule, which every test would then report.
    StorageCipher::from_master_key(&CONFORMANCE_MASTER_KEY).expect("conformance cipher")
}

/// [`EncryptedStorage`] over `backend` with [`conformance_cipher`].
pub fn encrypted_over(backend: Arc<dyn KvBackend>) -> Arc<EncryptedStorage> {
    Arc::new(EncryptedStorage::new(backend, conformance_cipher()))
}

/// Record type the typed checks store.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TestData {
    /// Random id, also used as the key in most checks.
    pub id: uuid::Uuid,
    /// Free text, used to look for plaintext at rest.
    pub name: String,
    /// Fixed number.
    pub value: u64,
}

/// A fresh [`TestData`] named `name`.
pub fn sample(name: &str) -> TestData {
    TestData {
        id: uuid::Uuid::new_v4(),
        name: name.to_owned(),
        value: 42,
    }
}

pub(crate) fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Expands to one `#[tokio::test]` per check of `$module`; internal to the
/// conformance macros.
#[doc(hidden)]
#[macro_export]
macro_rules! __zid_conformance_cases {
    ($ctor:path, |$fixture:ident| $arg:expr, $module:ident: $($check:ident),+ $(,)?) => {
        $(
            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn $check() {
                let $fixture = $ctor().await;
                $crate::conformance::$module::$check($arg).await;
            }
        )+
    };
}

/// Run the typed [`Storage`] checks on a store that is not built on a
/// `KvBackend`. `$ctor` is an async fn returning `Fixture<S>`, `S: Storage`.
#[macro_export]
macro_rules! storage_conformance {
    ($name:ident, $ctor:path) => {
        #[allow(unused_imports)]
        mod $name {
            use super::*;
            $crate::__zid_conformance_cases!($ctor, |fixture| fixture.shared(), typed:
                put_get_exists_delete,
                batch_commit_and_rollback,
                prefix_scans,
                hashed_key_families,
                put_if_absent,
                put_if_absent_race,
                unknown_cf_rejected,
                compare_and_swap,
                compare_and_swap_race,
                batch_insert,
                batch_insert_race,
                compare_and_swap_entry,
                compare_and_swap_entry_race,
                scan_page_walks_every_entry,
                scan_page_hashed_family,
            );
        }
    };
}

/// Run the whole suite on a [`KvBackend`]: the byte-level checks on the
/// backend, and the typed and sealed checks on [`EncryptedStorage`] over it.
/// `$ctor` is an async fn returning `Fixture<dyn KvBackend>`.
#[macro_export]
macro_rules! kv_backend_conformance {
    ($name:ident, $ctor:path) => {
        #[allow(unused_imports)]
        mod $name {
            use super::*;
            $crate::__zid_conformance_cases!($ctor, |fixture| fixture.shared(), kv:
                kv_put_get_exists_delete,
                kv_column_families_are_separate,
                kv_prefix_scan_bounds,
                kv_batch_applies_every_op,
                kv_put_if_absent_one_winner,
                kv_compare_and_swap,
                kv_compare_and_swap_one_winner,
                kv_batch_insert_is_all_or_nothing,
                kv_scan_prefix_page,
            );
            $crate::__zid_conformance_cases!(
                $ctor,
                |fixture| $crate::conformance::encrypted_over(fixture.shared()),
                typed:
                put_get_exists_delete,
                batch_commit_and_rollback,
                prefix_scans,
                hashed_key_families,
                put_if_absent,
                put_if_absent_race,
                unknown_cf_rejected,
                compare_and_swap,
                compare_and_swap_race,
                batch_insert,
                batch_insert_race,
                compare_and_swap_entry,
                compare_and_swap_entry_race,
                scan_page_walks_every_entry,
                scan_page_hashed_family,
            );
            $crate::__zid_conformance_cases!($ctor, |fixture| fixture.shared(), sealed:
                sealed_backend_holds_no_plaintext,
                sealed_other_master_key_cannot_read,
                sealed_tampered_value_rejected,
                sealed_value_bound_to_its_row,
                legacy_rows_are_rekeyed,
                newer_hashed_row_wins,
                key_migration_is_idempotent,
                undecryptable_row_fails_key_migration,
            );
        }
    };
}
