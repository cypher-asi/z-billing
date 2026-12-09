//! Errors of the browser bindings.
//!
//! Messages are shown to users, so they never contain key material,
//! passphrases or shard contents.

/// What went wrong in a browser crypto operation.
#[derive(Debug, thiserror::Error)]
pub enum WebError {
    /// Input from the page was malformed.
    #[error("{0}")]
    InvalidInput(String),
    /// The passphrase did not open the device vault.
    #[error("Wrong passphrase, or this device's saved key is damaged")]
    WrongPassphrase,
    /// Recovery phrases (Neural Shards) did not rebuild the expected key.
    #[error("{0}")]
    Shards(String),
    /// A zid-crypto operation failed.
    #[error("Cryptographic operation failed: {0}")]
    Crypto(String),
    /// The OPAQUE password protocol failed.
    #[error("{0}")]
    Opaque(String),
}

impl From<zid_crypto::CryptoError> for WebError {
    fn from(e: zid_crypto::CryptoError) -> Self {
        WebError::Crypto(e.to_string())
    }
}

impl From<serde_json::Error> for WebError {
    fn from(e: serde_json::Error) -> Self {
        WebError::InvalidInput(format!("Malformed data: {e}"))
    }
}

/// Result of the browser bindings.
pub type Result<T> = std::result::Result<T, WebError>;
