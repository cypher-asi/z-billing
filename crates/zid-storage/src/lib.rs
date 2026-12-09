//! # zid-storage
//!
//! Storage for zid behind one interface, the [`Storage`] trait.
//!
//! ## Backends and how one is chosen
//!
//! - **Hosted server (Vercel + Neon):** [`EncryptedStorage`] over
//!   [`PostgresBackend`], selected when `DATABASE_URL` is set. Serverless
//!   instances share nothing locally, so state lives in Postgres and is
//!   encrypted by the application as described below.
//! - **Desktop embedded server and self-hosted servers:** [`RocksDbStorage`]
//!   in a local directory, so they keep working offline. It keeps the
//!   plain bincode format of earlier releases so existing local databases
//!   still open; the host's own disk protections apply.
//! - **Unit tests:** [`EncryptedStorage`] over [`MemoryBackend`].
//!
//! [`AnyStorage`] wraps the two server backends in one type so the server
//! picks one at startup without being generic over it.
//!
//! ## Encrypted storage design
//!
//! Neon encrypts data at rest and the connection uses TLS (`verify-full`
//! for every non-loopback host, unless the operator names a private local
//! host as plaintext, see [`PlaintextHost`]). On top of that, the
//! application encrypts records before they leave the process:
//!
//! - **Keys.** Everything derives from the 32-byte `SERVICE_MASTER_KEY` with
//!   HKDF-SHA256 (fixed salt `zid-storage:hkdf-salt:v1`):
//!   the value key for key id *n* uses info `zid:storage:value-aead:v{n}`,
//!   the lookup key uses info `zid:storage:lookup-hmac:v1`.
//! - **Values.** Every value in every column family is sealed with
//!   XChaCha20-Poly1305 under a random 192-bit nonce. Stored form:
//!   `format (1 byte, = 1) || key id (u32 BE) || nonce (24) || ciphertext || tag (16)`.
//!   The associated data binds the format, key id, column family and stored
//!   key, so a value cannot be moved to another row or relabelled.
//!   This covers key material, the OPAQUE server setup, sessions, refresh
//!   tokens, credentials and every other record without per-type rules.
//! - **Lookup keys.** Keys made of UUIDs, random ids or token hashes stay as
//!   their bincode bytes so prefix scans remain index range scans. Column
//!   families whose keys contain user identifiers
//!   ([`column_families::HASHED_KEY_COLUMN_FAMILIES`]: email addresses,
//!   OAuth subject ids, wallet addresses, client IPs) are stored under
//!   `HMAC-SHA256(lookup key, len(cf) || cf || key)`; the original key is
//!   sealed inside the value so scans can still return it. Families that
//!   joined the list after holding plain keys
//!   ([`column_families::LEGACY_PLAIN_KEY_COLUMN_FAMILIES`]) are re-keyed
//!   once at startup by [`EncryptedStorage::migrate_legacy_keys`].
//! - **Rotation.** [`StorageCipher`] holds a keyring: writes use the current
//!   key id, reads use the key id written in each envelope, and retired keys
//!   can be kept decrypt-only ([`StorageCipher::with_retired_key`]) while
//!   rows are rewritten. The lookup key has no keyring; replacing the master
//!   key means re-hashing the hashed-key column families as well.
//!
//! Failure modes: a wrong master key, a tampered value or a value copied to
//! another row fails with [`StorageError::Crypto`]; nothing is returned
//! unauthenticated.

#![warn(clippy::all)]

mod any;
pub mod backend;
pub mod cipher;
mod codec;
pub mod column_families;
#[cfg(any(test, feature = "testing"))]
pub mod conformance;
mod encrypted;
pub mod errors;
mod key_migration;
#[cfg(feature = "rocksdb")]
pub mod rocksdb_impl;
pub mod sweep;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod traits;

pub use any::AnyStorage;
pub use backend::memory::MemoryBackend;
pub use backend::postgres::{migrate, PlaintextHost, PostgresBackend, PostgresConfig};
pub use backend::{BatchOp, KvBackend};
pub use cipher::{KeyId, StorageCipher};
pub use column_families::*;
pub use encrypted::{EncryptedBatch, EncryptedStorage};
pub use errors::{Result, StorageError};
pub use key_migration::KeyMigrationReport;
#[cfg(feature = "rocksdb")]
pub use rocksdb_impl::RocksDbStorage;
pub use traits::{Batch, ScanPage, Storage};
