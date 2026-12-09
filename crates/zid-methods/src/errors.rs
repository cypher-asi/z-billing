//! Auth Methods error types.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// Information about an available machine for login
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvailableMachine {
    /// Machine ID
    pub machine_id: Uuid,
    /// Device name
    pub device_name: String,
    /// Device platform
    pub device_platform: String,
    /// Last used timestamp
    pub last_used_at: Option<u64>,
}

/// Auth Methods errors
#[derive(Debug, Error)]
pub enum AuthMethodsError {
    /// Challenge not found or expired
    #[error("Challenge not found or expired: {0}")]
    ChallengeNotFound(Uuid),

    /// Challenge already used (replay attack detected)
    #[error("Challenge already used: {0}")]
    ChallengeAlreadyUsed(Uuid),

    /// Challenge expired
    #[error("Challenge expired")]
    ChallengeExpired,

    /// Invalid signature
    #[error("Invalid signature")]
    InvalidSignature,

    /// Machine revoked
    #[error("Machine revoked: {0}")]
    MachineRevoked(Uuid),

    /// Machine not found
    #[error("Machine not found: {0}")]
    MachineNotFound(Uuid),

    /// Machine not owned by identity
    #[error("Machine {machine_id} not owned by identity {identity_id}")]
    MachineNotOwned {
        /// Machine ID that was checked
        machine_id: Uuid,
        /// Identity ID that should own the machine
        identity_id: Uuid,
    },

    /// Identity frozen
    #[error("Identity frozen: {identity_id}, reason: {reason:?}")]
    IdentityFrozen {
        /// Identity ID that is frozen
        identity_id: Uuid,
        /// Reason for the freeze
        reason: Option<String>,
    },

    /// Invalid credentials (email/password)
    #[error("Invalid credentials")]
    InvalidCredentials,

    /// Identity is disabled or deleted, so it may not sign in
    #[error("Identity not active: {identity_id}, status: {status:?}")]
    IdentityNotActive {
        /// Identity ID that is not active
        identity_id: Uuid,
        /// Its status
        status: zid_identity_core::IdentityStatus,
    },

    /// Machine ID required
    #[error("Machine ID required: {hint}")]
    MachineIdRequired {
        /// Hint for resolving the issue
        hint: String,
        /// List of available machines
        available_machines: Vec<AvailableMachine>,
    },

    /// Policy denied
    #[error("Policy denied: {0}")]
    PolicyDenied(String),

    /// Rate limit exceeded
    #[error("Rate limit exceeded")]
    RateLimitExceeded,

    /// Too many email login attempts without success for this address; the
    /// same answer whether or not an account has it
    #[error("Too many login attempts; retry in {retry_after_secs}s")]
    TooManyLoginAttempts {
        /// Seconds until a new attempt is admitted
        retry_after_secs: u64,
    },

    /// Identity Core error
    #[error("Identity Core error: {0}")]
    IdentityCore(#[from] zid_identity_core::IdentityCoreError),

    /// Storage error
    #[error("Storage error: {0}")]
    Storage(#[from] zid_storage::StorageError),

    /// Crypto error
    #[error("Crypto error: {0}")]
    Crypto(#[from] zid_crypto::CryptoError),

    /// Policy error
    #[error("Policy error: {0}")]
    Policy(#[from] zid_policy::PolicyError),

    /// Password hashing error
    #[error("Password hashing error: {0}")]
    PasswordHash(String),

    /// OPAQUE protocol error
    #[error("OPAQUE protocol error: {0}")]
    OpaqueProtocol(String),

    /// OPAQUE login state not found or expired
    #[error("OPAQUE login state not found or expired: {0}")]
    OpaqueLoginStateNotFound(uuid::Uuid),

    /// OAuth configuration invalid
    #[error("OAuth configuration invalid: {0}")]
    OAuthConfigInvalid(String),

    /// OAuth provider error
    #[error("OAuth provider error: {0}")]
    OAuthProviderError(String),

    /// OAuth state not found or expired
    #[error("OAuth state not found or expired")]
    OAuthStateNotFound,

    /// OAuth state invalid (not found, expired, or already used)
    #[error("OAuth state invalid")]
    OAuthStateInvalid,

    /// OAuth state already used
    #[error("OAuth state already used")]
    OAuthStateAlreadyUsed,

    /// OAuth not linked
    #[error("OAuth account not linked to any identity")]
    OAuthNotLinked,

    /// OAuth link revoked
    #[error("OAuth link has been revoked")]
    OAuthLinkRevoked,

    /// The provider account is already linked to a different identity
    #[error("OAuth account already linked to another identity")]
    OAuthAccountLinkedElsewhere,

    /// The identity already has an account linked for this provider; it
    /// must be removed before another account of that provider is linked
    #[error("Identity already has an account linked for this OAuth provider")]
    OAuthProviderAlreadyLinked,

    /// The provider has no client credentials configured on this server
    #[error("OAuth provider {0} is not configured")]
    OAuthProviderNotConfigured(String),

    // OIDC-specific errors
    /// Missing ID token in response
    #[error("Missing ID token in OAuth response")]
    MissingIdToken,

    /// Invalid JWT signature
    #[error("Invalid JWT signature: {0}")]
    InvalidJwtSignature(String),

    /// JWT decode error
    #[error("Failed to decode JWT: {0}")]
    JwtDecodeError(String),

    /// Nonce mismatch
    #[error("Nonce mismatch: expected {expected}, got {got}")]
    NonceMismatch {
        /// Expected nonce value
        expected: String,
        /// Actual nonce value received
        got: String,
    },

    /// Missing nonce in ID token
    #[error("Missing nonce in ID token")]
    MissingNonce,

    /// Invalid nonce (already used or expired)
    #[error("Invalid nonce: {0}")]
    InvalidNonce(String),

    /// Issuer mismatch
    #[error("Issuer mismatch: expected {expected}, got {got}")]
    IssuerMismatch {
        /// Expected issuer
        expected: String,
        /// Actual issuer received
        got: String,
    },

    /// Audience mismatch
    #[error("Audience mismatch: expected {expected}, got {got}")]
    AudienceMismatch {
        /// Expected audience
        expected: String,
        /// Actual audience received
        got: String,
    },

    /// Token expired
    #[error("Token expired at {expired_at}, current time {current_time}")]
    TokenExpired {
        /// Unix timestamp when token expired
        expired_at: u64,
        /// Current unix timestamp
        current_time: u64,
    },

    /// Token issued in future
    #[error("Token issued in future: iat={issued_at}, current_time={current_time}")]
    TokenIssuedInFuture {
        /// Unix timestamp when token was issued
        issued_at: u64,
        /// Current unix timestamp
        current_time: u64,
    },

    /// JWKS key not found
    #[error("JWKS key not found: kid={kid}")]
    KeyNotFound {
        /// Key ID that was not found
        kid: String,
    },

    /// Invalid algorithm
    #[error("Invalid algorithm: expected {expected}, got {got}")]
    InvalidAlgorithm {
        /// Expected algorithm
        expected: String,
        /// Actual algorithm received
        got: String,
    },

    /// OIDC discovery failed
    #[error("OIDC discovery failed: {0}")]
    OidcDiscoveryFailed(String),

    /// Invalid base64 encoding
    #[error("Invalid base64 encoding: {0}")]
    InvalidBase64(String),

    /// Invalid RSA key
    #[error("Invalid RSA key: {0}")]
    InvalidRsaKey(String),

    /// Wallet signature invalid
    #[error("Wallet signature invalid: {0}")]
    WalletSignatureInvalid(String),

    /// Wallet address mismatch
    #[error("Wallet address mismatch: expected {expected}, recovered {recovered}")]
    WalletAddressMismatch {
        /// Expected wallet address
        expected: String,
        /// Recovered wallet address from signature
        recovered: String,
    },

    /// Signed wallet message is malformed or does not match what the server
    /// issued (domain, URI, chain, address, purpose, timing)
    #[error("Invalid wallet sign-in message: {0}")]
    WalletMessageInvalid(String),

    /// Wallet nonce is unknown or was already used
    #[error("Wallet nonce is unknown or already used")]
    WalletNonceInvalid,

    /// Wallet nonce or signed message has expired
    #[error("Wallet nonce expired")]
    WalletNonceExpired,

    /// Wallet credential not found
    #[error("Wallet credential not found: {0}")]
    WalletCredentialNotFound(String),

    /// Wallet credential revoked
    #[error("Wallet credential revoked")]
    WalletCredentialRevoked,

    /// Credential not found
    #[error("Credential not found")]
    CredentialNotFound,

    /// The email address cannot be claimed: another identity holds it, or a
    /// concurrent sign-up claimed it first
    #[error("Email address is unavailable")]
    EmailUnavailable,

    /// Email verification or password-reset token is unknown, expired, used
    /// or for another purpose
    #[error("Invalid or expired email token")]
    InvalidEmailToken,

    /// A sign-up link was opened without the secret of the client that
    /// started the sign-up. Nothing was created; the link stays usable
    /// together with that secret.
    #[error("Sign-up link opened without the secret of the client that started it")]
    SignUpStartedElsewhere,

    /// The identity's sign-up email address is not verified yet
    #[error("Email address not verified")]
    EmailNotVerified,

    /// The identity has no such sign-in method
    #[error("Sign-in method not found: {credential_type} {identifier}")]
    SignInMethodNotFound {
        /// Kind of method asked for (`email`, `oauth`, `wallet`)
        credential_type: String,
        /// Address or provider asked for
        identifier: String,
    },

    /// Removing the method would leave the identity no way to sign in
    #[error("Cannot remove the last sign-in method; add another one first")]
    LastSignInMethod,

    /// Another removal for the identity is in progress
    #[error("Another sign-in method change is in progress; try again")]
    CredentialChangeInProgress,

    /// Other error
    #[error("Other error: {0}")]
    Other(String),
}

/// Result type for Auth Methods operations
pub type Result<T> = std::result::Result<T, AuthMethodsError>;
