//! Auth Methods type definitions.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

// Re-export Challenge and EntityType from zid-crypto to avoid duplication.
// The canonical definitions live in zid-crypto for use by both client and server.
pub use zid_crypto::{Challenge, EntityType};

/// Challenge response from client
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChallengeResponse {
    /// Challenge ID
    pub challenge_id: Uuid,

    /// Machine ID (for machine auth)
    pub machine_id: Uuid,

    /// Machine signature (zid ML-DSA-87, machine-challenge purpose) of the canonical challenge
    pub signature: Vec<u8>,
}

/// Authentication result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthResult {
    /// Identity ID
    pub identity_id: Uuid,

    /// Machine ID (always present, even for email auth via virtual machine)
    pub machine_id: Uuid,

    /// Namespace ID
    pub namespace_id: Uuid,

    /// Authentication method used
    pub auth_method: AuthMethod,

    /// Warning message (e.g., "Enroll real device")
    pub warning: Option<String>,
}

// Re-export AuthMethod from policy crate to avoid duplication
pub use zid_policy::AuthMethod;

/// Email credential (OPAQUE password file).
///
/// Stores the serialised `ServerRegistration` produced by the OPAQUE
/// protocol — the server never sees the plaintext password.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailCredential {
    /// Identity ID
    pub identity_id: Uuid,

    /// Email address (lowercased)
    pub email: String,

    /// Serialised OPAQUE `ServerRegistration` (password file)
    pub opaque_record: Vec<u8>,

    /// Created timestamp
    pub created_at: u64,

    /// Last updated timestamp
    pub updated_at: u64,

    /// Email verified flag
    pub email_verified: bool,

    /// Verification token (if not verified)
    pub verification_token: Option<String>,
}

/// Challenge request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChallengeRequest {
    /// Machine ID to create challenge for
    pub machine_id: Uuid,

    /// Purpose of the challenge
    pub purpose: Option<String>,
}

/// OPAQUE email login – step 1 request (client → server)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailLoginInitRequest {
    /// Email address
    pub email: String,
    /// Serialised OPAQUE `CredentialRequest`
    pub credential_request: Vec<u8>,
}

/// OPAQUE email login – step 1 response (server → client)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailLoginInitResponse {
    /// Serialised OPAQUE `CredentialResponse`
    pub credential_response: Vec<u8>,
    /// Ephemeral state ID for the finish step
    pub login_state_id: Uuid,
}

/// OPAQUE email login – step 2 request (client → server)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailLoginFinishRequest {
    /// State ID returned from init
    pub login_state_id: Uuid,
    /// Serialised OPAQUE `CredentialFinalization`
    pub credential_finalization: Vec<u8>,
    /// Machine ID (optional, for existing devices)
    pub machine_id: Option<Uuid>,
}

/// OPAQUE email registration – step 1 request (client → server)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailRegisterInitRequest {
    /// Email address
    pub email: String,
    /// Serialised OPAQUE `RegistrationRequest`
    pub registration_request: Vec<u8>,
}

/// OPAQUE email registration – step 1 response (server → client)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailRegisterInitResponse {
    /// Serialised OPAQUE `RegistrationResponse`
    pub registration_response: Vec<u8>,
}

/// OPAQUE email registration – step 2 request (client → server)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailRegisterFinishRequest {
    /// Email address
    pub email: String,
    /// Serialised OPAQUE `RegistrationUpload`
    pub registration_upload: Vec<u8>,
    /// Optional namespace name (identity creation only)
    pub namespace_name: Option<String>,
}

/// Change password – step 1 request: an OPAQUE login with the current
/// password and a registration of the new one, in one round trip.
#[derive(Debug, Clone)]
pub struct ChangePasswordInitRequest {
    /// Email address whose password changes
    pub email: String,
    /// Serialised OPAQUE `CredentialRequest` (current password)
    pub credential_request: Vec<u8>,
    /// Serialised OPAQUE `RegistrationRequest` (new password)
    pub registration_request: Vec<u8>,
}

/// Change password – step 1 response.
#[derive(Debug, Clone)]
pub struct ChangePasswordInitResponse {
    /// Serialised OPAQUE `CredentialResponse`
    pub credential_response: Vec<u8>,
    /// Serialised OPAQUE `RegistrationResponse`
    pub registration_response: Vec<u8>,
    /// Ephemeral login state ID for the finish step
    pub login_state_id: Uuid,
}

/// Change password – step 2 request.
#[derive(Debug, Clone)]
pub struct ChangePasswordFinishRequest {
    /// State ID returned from init
    pub login_state_id: Uuid,
    /// Serialised OPAQUE `CredentialFinalization` (proves the current password)
    pub credential_finalization: Vec<u8>,
    /// Serialised OPAQUE `RegistrationUpload` (new password)
    pub registration_upload: Vec<u8>,
}

/// An address whose ownership was just proven by an emailed token.
#[derive(Debug, Clone)]
pub struct VerifiedEmail {
    /// Identity the address belongs to
    pub identity_id: Uuid,
    /// The verified address
    pub email: String,
}

/// Verification state of an identity's sign-up email address.
#[derive(Debug, Clone)]
pub struct EmailStatus {
    /// The address
    pub email: String,
    /// Whether its owner proved control of it
    pub email_verified: bool,
}

/// OAuth provider
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum OAuthProvider {
    /// Google OAuth
    Google,
    /// X (formerly Twitter) OAuth
    X,
    /// Epic Games OAuth
    EpicGames,
}

impl OAuthProvider {
    /// Get provider name as string
    pub fn as_str(&self) -> &'static str {
        match self {
            OAuthProvider::Google => "google",
            OAuthProvider::X => "x",
            OAuthProvider::EpicGames => "epic_games",
        }
    }
}

// OAuth types moved to oauth::types module
// Re-export them here for backward compatibility
pub use crate::oauth::types::{OAuthLink, OAuthState, OAuthUserInfo};

/// OAuth initiate response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthInitiateResponse {
    /// Authorization URL to redirect user to
    pub auth_url: String,

    /// State parameter for CSRF protection
    pub state: String,

    /// PKCE verifier; the browser keeps it with `state` and sends it back
    /// on the callback. Never put it in a URL.
    pub code_verifier: String,
}

/// OAuth complete request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthCompleteRequest {
    /// OAuth provider
    pub provider: OAuthProvider,

    /// Authorization code from provider
    pub code: String,

    /// State parameter (must match stored state)
    pub state: String,

    /// PKCE verifier returned by initiate to the browser that started the flow
    pub code_verifier: String,
}

// ============================================================================
// OIDC Types
// ============================================================================

// OIDC types moved to oauth::oidc::types module
// Re-export them here for backward compatibility
pub use crate::oauth::oidc::{IdTokenClaims, JwksKey, JwksKeySet, OidcConfiguration};

/// Wallet blockchain types
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WalletType {
    /// Ethereum mainnet (EVM, SECP256k1, EIP-191)
    Ethereum,
    /// Polygon (EVM, SECP256k1, EIP-191)
    Polygon,
    /// Arbitrum (EVM, SECP256k1, EIP-191)
    Arbitrum,
    /// Base (EVM, SECP256k1, EIP-191)
    Base,
    /// Solana (Ed25519)
    Solana,
}

impl WalletType {
    /// Get the signature scheme for this wallet type
    pub fn signature_scheme(&self) -> SignatureScheme {
        match self {
            Self::Ethereum | Self::Polygon | Self::Arbitrum | Self::Base => {
                SignatureScheme::Secp256k1Eip191
            }
            Self::Solana => SignatureScheme::Ed25519,
        }
    }

    /// Convert to auth method type
    pub fn to_auth_method_type(&self) -> AuthMethodType {
        match self {
            Self::Ethereum | Self::Polygon | Self::Arbitrum | Self::Base => {
                AuthMethodType::WalletEvm
            }
            Self::Solana => AuthMethodType::WalletSolana,
        }
    }

    /// Get wallet type as string
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ethereum => "ethereum",
            Self::Polygon => "polygon",
            Self::Arbitrum => "arbitrum",
            Self::Base => "base",
            Self::Solana => "solana",
        }
    }

    /// Check if this is an EVM-compatible wallet
    pub fn is_evm(&self) -> bool {
        matches!(
            self,
            Self::Ethereum | Self::Polygon | Self::Arbitrum | Self::Base
        )
    }
}

/// Signature scheme used by different wallet types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureScheme {
    /// Ethereum personal_sign (EIP-191) using SECP256k1
    Secp256k1Eip191,
    /// Ed25519 (Solana native)
    Ed25519,
}

/// Authentication method types for unified credential tracking
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthMethodType {
    /// Email + password
    Email = 0x01,
    /// Google OAuth
    OAuthGoogle = 0x02,
    /// X (Twitter) OAuth
    OAuthX = 0x03,
    /// Epic Games OAuth
    OAuthEpic = 0x04,
    /// EVM wallet (Ethereum, Polygon, Arbitrum, Base)
    WalletEvm = 0x10,
    /// Solana wallet
    WalletSolana = 0x11,
    /// Machine key (Neural Key flow)
    MachineKey = 0x20,
}

impl AuthMethodType {
    /// Get method type as string
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::OAuthGoogle => "oauth_google",
            Self::OAuthX => "oauth_x",
            Self::OAuthEpic => "oauth_epic",
            Self::WalletEvm => "wallet_evm",
            Self::WalletSolana => "wallet_solana",
            Self::MachineKey => "machine_key",
        }
    }

    /// Check if this is an OAuth method
    pub fn is_oauth(&self) -> bool {
        matches!(self, Self::OAuthGoogle | Self::OAuthX | Self::OAuthEpic)
    }

    /// Check if this is a wallet method
    pub fn is_wallet(&self) -> bool {
        matches!(self, Self::WalletEvm | Self::WalletSolana)
    }
}

/// Record of linked authentication method
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthLinkRecord {
    /// Identity ID
    pub identity_id: Uuid,
    /// Type of authentication method
    pub method_type: AuthMethodType,
    /// Method-specific identifier (email, provider:sub, wallet address)
    pub method_id: String,
    /// When this method was linked
    pub linked_at: u64,
    /// Whether this is the primary auth method (used for creation)
    pub is_primary: bool,
    /// Whether the method has been verified
    pub verified: bool,
    /// Last authentication timestamp
    pub last_used_at: Option<u64>,
}

/// Wallet credential with extended type awareness
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalletCredential {
    /// Identity ID
    pub identity_id: Uuid,

    /// Wallet type (ethereum, solana, etc.)
    #[serde(default = "default_wallet_type")]
    pub wallet_type: WalletType,

    /// Wallet address (lowercased, with 0x prefix for EVM, base58 for Solana)
    pub wallet_address: String,

    /// Public key bytes (stored for Solana where address = pubkey)
    #[serde(default)]
    pub public_key: Option<[u8; 32]>,

    /// Blockchain type (e.g., "ethereum", "polygon") - deprecated, use wallet_type
    pub chain: String,

    /// Created timestamp
    pub created_at: u64,

    /// Last used timestamp
    pub last_used_at: u64,

    /// Whether credential is revoked
    pub revoked: bool,

    /// When credential was revoked
    pub revoked_at: Option<u64>,
}

fn default_wallet_type() -> WalletType {
    WalletType::Ethereum
}
