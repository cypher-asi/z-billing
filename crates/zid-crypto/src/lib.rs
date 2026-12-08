//! # zid-crypto
//!
//! Cryptographic primitives for the zero-auth identity system.
//!
//! Identity and machine keys come from the `zid` crate (post-quantum only:
//! ML-DSA-87 signing, ML-KEM-1024 encapsulation) and are re-exported here.
//! This crate adds zauth's signing purposes and canonical messages,
//! XChaCha20-Poly1305 encryption, Argon2id password hashing, BLAKE3 hashing,
//! external wallet (Ed25519) signature checks, managed identity derivation
//! and JWT key derivation.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![warn(clippy::all)]

pub mod constants;
pub mod contexts;
pub mod derivation;
pub mod encryption;
pub mod enrollment;
pub mod errors;
pub mod hashing;
pub mod keys;
pub mod messages;
pub mod opaque;
pub mod signatures;
pub mod utils;

pub use constants::*;
pub use contexts::*;
pub use derivation::*;
pub use encryption::*;
pub use enrollment::*;
pub use errors::CryptoError;
pub use hashing::*;
pub use keys::*;
pub use messages::*;
pub use opaque::*;
pub use signatures::*;
pub use utils::*;

pub use zid::{shamir_combine, shamir_split, ShamirShare};
