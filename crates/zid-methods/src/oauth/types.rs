//! OAuth types for token responses and user information.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

// Re-export OAuthProvider from parent types module
pub use crate::types::OAuthProvider;

/// OAuth token response from provider
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthTokenResponse {
    /// Access token from OAuth provider
    pub access_token: String,
    /// Token type (typically "Bearer")
    pub token_type: String,
    /// Optional refresh token for obtaining new access tokens
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Token expiry time in seconds
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<u64>,
    /// Optional OIDC ID token (for OIDC providers like Google)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
    /// Account the token was issued for; Epic Games names it here and
    /// requires it to look the account up
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
}

/// OAuth user info from provider
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthUserInfo {
    /// Provider's user ID
    pub id: String,
    /// Email address
    pub email: Option<String>,
    /// Display name
    pub name: Option<String>,
    /// Profile picture URL
    pub picture: Option<String>,
}

/// What an OAuth flow was started for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OAuthPurpose {
    /// Sign in or sign up; no identity is attached to the state.
    SignIn,
    /// Link the provider account to the identity that started the flow.
    Link,
}

/// OAuth state stored between initiate and callback.
///
/// Invariants: a `SignIn` state has no `identity_id`; a `Link` state has
/// the identity that started it. The callback accepts a state once, before
/// `expires_at`, for the same provider and purpose, and only with the PKCE
/// verifier whose S256 hash is `code_challenge`.
///
/// The first six fields keep the layout of earlier releases so expiry
/// cleanup can read rows written before and after this change.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthState {
    /// State parameter (random, for CSRF protection)
    pub state: String,
    /// Nonce parameter (random, for OIDC replay protection)
    pub nonce: String,
    /// Identity that started a link flow; `None` for sign-in
    pub identity_id: Option<Uuid>,
    /// OAuth provider
    pub provider: OAuthProvider,
    /// Created timestamp
    pub created_at: u64,
    /// Expiry timestamp
    pub expires_at: u64,
    /// What the flow was started for
    pub purpose: OAuthPurpose,
    /// PKCE S256 challenge of the verifier held by the browser
    pub code_challenge: String,
}

/// Account details read from a provider after the code exchange.
#[derive(Debug, Clone)]
pub struct OAuthProfile {
    /// Provider's stable user ID (`sub` for OIDC)
    pub provider_user_id: String,
    /// Email address, if the provider shares it
    pub email: Option<String>,
    /// Whether the provider verified the email (OIDC only)
    pub email_verified: Option<bool>,
    /// Display name
    pub display_name: Option<String>,
}

/// OAuth/OIDC link (stored credential)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthLink {
    /// Link ID
    pub link_id: Uuid,
    /// Identity ID
    pub identity_id: Uuid,
    /// OAuth provider
    pub provider: OAuthProvider,
    /// Provider's user ID (sub claim in OIDC)
    pub provider_user_id: String,
    /// Provider's email (if available)
    pub provider_email: Option<String>,
    /// Whether email is verified (OIDC only)
    pub email_verified: Option<bool>,
    /// Display name from provider
    pub display_name: Option<String>,
    /// When link was created
    pub linked_at: u64,
    /// Last authentication with this link
    pub last_auth_at: u64,
    /// Whether link is revoked
    pub revoked: bool,
    /// When link was revoked
    pub revoked_at: Option<u64>,
}
