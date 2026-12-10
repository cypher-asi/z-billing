//! Auth Methods subsystem for zid
//!
//! This crate provides multiple authentication mechanisms:
//! - Machine Key challenge-response (cryptographic)
//! - Email + password (traditional)
//! - OAuth providers (Google, X, Epic Games)
//! - EVM wallet signatures (blockchain-based)
//!
//! All authentication methods integrate with the Policy Engine for
//! authorization decisions.

#![warn(missing_docs)]

pub mod challenge;
pub mod credentials;
pub mod email_token;
pub mod errors;
pub mod oauth;
pub mod pending_sign_up;
pub mod service;
pub mod siwe;
pub mod traits;
pub mod types;
pub mod validation;
pub mod wallet;
pub mod wallet_auth;

// Re-exports
pub use credentials::{
    CredentialInfo, CredentialRef, CredentialType, MethodVerification, OAuthIdentityIndex,
    SignInSettings, VerificationMethod,
};
pub use email_token::{EmailTokenPurpose, IssuedEmailToken};
pub use errors::{AuthMethodsError, Result};
pub use pending_sign_up::{PendingSignUpSecret, StartedEmailSignUp};
pub use service::{
    start_cleanup_task, AuthMethodsService, CleanupStats, OAuthConfigs, OAuthProviderConfig,
    PasswordUpdate, DEFAULT_CLEANUP_INTERVAL_SECS,
};
pub use traits::AuthMethods;
pub use types::*;
pub use wallet_auth::{
    VerifiedWallet, WalletAuthConfig, WalletNonceChallenge, WalletNoncePurpose, WalletNonceRequest,
    WalletProof,
};
