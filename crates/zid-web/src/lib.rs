//! # zid-web
//!
//! zid-crypto for the browser: the zauth web app (`web/`) uses this crate,
//! compiled to WebAssembly, for every operation that needs key material, so
//! the browser runs the exact Rust code the server verifies against.
//!
//! Security invariants:
//! - Private material (Neural Key, device root, stored shards, identity and
//!   machine signing keys, passwords) is created and used inside WASM memory
//!   only. The page receives public keys, signatures, OPAQUE messages, the
//!   passphrase-encrypted device vault, and, exactly once per creation or
//!   recovery, the three user shards the user must write down.
//! - Nothing here performs network IO; the page sends the returned request
//!   bodies to zid-server itself.
//! - Timestamps come from the caller (`Date.now()`), since
//!   `std::time::SystemTime` is unavailable in browsers.

#![forbid(unsafe_code)]

mod bindings;
pub mod device;
pub mod enrollment;
pub mod error;
pub mod identity;
pub mod opaque;
pub mod upgrade;
pub mod vault;

pub use error::{Result, WebError};
