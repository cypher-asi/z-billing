//! Request/Response types for identity creation.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// OPAQUE email registration – step 1 API request
#[derive(Debug, Deserialize)]
pub struct CreateEmailIdentityInitRequest {
    /// Email address
    pub email: String,
    /// base64-encoded OPAQUE `RegistrationRequest`
    pub registration_request: String,
}

/// OPAQUE email registration – step 1 API response
#[derive(Debug, Serialize)]
pub struct CreateEmailIdentityInitResponse {
    /// base64-encoded OPAQUE `RegistrationResponse`
    pub registration_response: String,
}

/// OPAQUE email registration – step 2 API response: the same for every
/// address. Not `Debug`, so the secret stays out of logs.
#[derive(Serialize)]
pub struct EmailSignUpStartedResponse {
    /// Always `accepted`
    pub status: &'static str,
    /// Secret the client keeps and sends with the emailed sign-up link
    pub pending_sign_up_secret: String,
}

/// OPAQUE email registration – step 2 API request
#[derive(Debug, Deserialize)]
pub struct CreateEmailIdentityFinishRequest {
    /// Email address
    pub email: String,
    /// base64-encoded OPAQUE `RegistrationUpload`
    pub registration_upload: String,
    /// Optional namespace name
    pub namespace_name: Option<String>,
}

/// Response from identity creation (includes auth tokens for auto-login)
#[derive(Debug, Serialize)]
pub struct IdentityCreationResponse {
    /// Created identity ID
    pub identity_id: Uuid,
    /// Machine ID for authentication
    pub machine_id: Uuid,
    /// Namespace ID
    pub namespace_id: Uuid,
    /// Identity tier
    pub tier: String,
    /// Authentication method used (e.g., "email", "oauth:google", "wallet:ethereum")
    pub auth_method: String,
    /// Primary identifier for display (e.g., email address, wallet address, OAuth name)
    pub primary_identifier: String,
    /// JWT access token for API authentication
    pub access_token: String,
    /// Refresh token for obtaining new access tokens
    pub refresh_token: String,
    /// Session ID
    pub session_id: Uuid,
    /// Token expiration time (RFC3339 format)
    pub expires_at: String,
    /// Warning message about upgrading
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// Email sign-ups: `false` until the emailed link is opened. Until then
    /// the identity may not add credentials, enroll machines or upgrade.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email_verified: Option<bool>,
}

/// Request to complete wallet identity creation: a signed sign-up message
#[derive(Debug, Deserialize)]
pub struct CompleteWalletIdentityRequest {
    /// EIP-4361 message from `POST /v1/identity/wallet/challenge`, as signed
    pub message: String,
    /// Signature (hex, `0x` prefix optional)
    pub signature: String,
    /// Optional namespace name
    pub namespace_name: Option<String>,
}

/// OAuth initiate response
#[derive(Debug, Serialize)]
pub struct OAuthIdentityInitiateResponse {
    /// Authorization URL
    pub auth_url: String,
    /// State parameter
    pub state: String,
    /// PKCE verifier: the browser keeps it with `state` and sends it back
    pub code_verifier: String,
}

/// OAuth callback request
#[derive(Debug, Deserialize)]
pub struct OAuthIdentityCallbackRequest {
    /// Authorization code
    pub code: String,
    /// State parameter
    pub state: String,
    /// PKCE verifier returned by the initiate call that issued `state`
    pub code_verifier: String,
}

/// Request to get tier status
#[derive(Debug, Serialize)]
pub struct TierStatusResponse {
    /// Current tier
    pub tier: String,
    /// Number of linked auth methods
    pub auth_methods_count: usize,
    /// Whether identity can be upgraded
    pub can_upgrade: bool,
    /// Requirements for upgrade
    pub upgrade_requirements: Vec<String>,
    /// The upgrade needs a sign-in at most this many seconds old
    pub reauth_max_age_seconds: u64,
}

/// `POST /v1/identity/upgrade`: move a managed identity to self-custody.
///
/// Every signature is made by the NEW identity signing key; the server adds
/// the managed key's handover signature itself.
#[derive(Debug, Deserialize)]
pub struct UpgradeIdentityRequest {
    /// New identity signing public key (hex, ML-DSA-87)
    pub new_isk_public: String,
    /// BLAKE3 commitment to the Neural Key (hex, 32 bytes)
    pub commitment: String,
    /// New key's `IdentityUpgrade` signature of
    /// `canonicalize_upgrade_message(identity_id, new_isk_public, commitment)` (hex)
    pub new_isk_signature: String,
    /// First self-custody machine, enrolled with the upgrade
    pub machine_key: crate::api::identity::MachineKeyRequest,
    /// New key's `MachineEnrollment` signature of
    /// `canonicalize_enrollment_message(machine_id, identity_id, public_key,
    /// capabilities, created_at)` (hex)
    pub machine_authorization_signature: String,
    /// Unix seconds signed into the machine's enrollment message
    pub created_at: u64,
}

/// Response from the upgrade ceremony
#[derive(Debug, Serialize)]
pub struct UpgradeIdentityResponse {
    /// Always true: failures answer with an error status
    pub success: bool,
    pub identity_id: Uuid,
    /// New tier: `self_sovereign`
    pub tier: String,
    /// The identity signing public key now in control (hex)
    pub identity_signing_public_key: String,
    /// The first self-custody machine; sign in with it via machine login
    pub machine_id: Uuid,
    /// The managed key's `IdentityUpgrade` signature of the upgrade message,
    /// verifiable against `previous_public_key` (hex)
    pub handover_signature: String,
    /// The managed identity signing public key that was retired (hex)
    pub previous_public_key: String,
    /// RFC 3339
    pub upgraded_at: String,
    /// Next steps for the user
    pub message: String,
}
