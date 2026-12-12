use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Session structure tracking an authenticated session
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub session_id: Uuid,
    pub identity_id: Uuid,
    pub machine_id: Uuid,
    pub namespace_id: Uuid,
    pub token_family_id: Uuid,
    pub created_at: u64,
    pub expires_at: u64,
    pub last_activity_at: u64,
    pub revoked: bool,
    pub revoked_at: Option<u64>,
    pub revoked_reason: Option<String>,
}

/// Refresh token record stored in database
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshTokenRecord {
    pub token_hash: [u8; 32],
    pub session_id: Uuid,
    pub machine_id: Uuid,
    pub token_family_id: Uuid,
    pub generation: u32,
    pub created_at: u64,
    pub expires_at: u64,
    pub used: bool,
    pub used_at: Option<u64>,
    pub revoked: bool,
    pub revoked_at: Option<u64>,
    pub revoked_reason: Option<String>,
}

/// JWT signing key for token issuance
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JwtSigningKey {
    pub key_id: [u8; 16],
    pub epoch: u64,
    /// Encrypted Ed25519 seed (ciphertext includes 16-byte auth tag)
    pub private_key_encrypted: Vec<u8>,
    /// Nonce used for private key encryption (24 bytes for XChaCha20-Poly1305)
    pub private_key_nonce: [u8; 24],
    pub public_key: [u8; 32], // Ed25519 public key
    pub created_at: u64,
    pub expires_at: Option<u64>,
    pub status: KeyStatus,
}

/// Key status for rotation management
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum KeyStatus {
    Active = 0x01,
    Rotating = 0x02,
    Retired = 0x03,
}

/// JWT token claims
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenClaims {
    // Standard claims
    pub iss: String,      // Issuer
    pub sub: String,      // Subject (identity_id)
    pub aud: Vec<String>, // Audience
    pub iat: u64,         // Issued at
    pub exp: u64,         // Expiration
    pub nbf: u64,         // Not before
    pub jti: String,      // JWT ID

    // Custom claims
    pub machine_id: String,
    pub namespace_id: String,
    pub session_id: String,
    pub capabilities: Vec<String>,
    pub scope: Vec<String>,
    pub revocation_epoch: u64,
}

/// Session tokens returned to client
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub session_id: Uuid,
    pub expires_in: u64,    // Seconds until access token expires
    pub token_type: String, // "Bearer"
}

/// An OAuth authorization code waiting to be exchanged, stored under the
/// hex SHA-256 of the code (the code itself is never stored).
///
/// It is bound to everything the authorize request named, so the token
/// request must repeat the same client and redirect URI and prove PKCE.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizationCodeRecord {
    /// Registered client the code was issued to.
    pub client_id: String,
    /// The exact redirect URI the code was sent to.
    pub redirect_uri: String,
    /// `BASE64URL(SHA256(code_verifier))` from the authorize request (S256).
    pub code_challenge: String,
    /// Audience of the token the code is exchanged for.
    pub audience: String,
    /// The zauth session that approved the request; the token rides on it.
    pub session_id: Uuid,
    /// The identity of that session.
    pub identity_id: Uuid,
    pub created_at: u64,
    pub expires_at: u64,
}

/// What an authorize request binds a new code to.
#[derive(Debug, Clone)]
pub struct NewAuthorizationCode {
    pub client_id: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub audience: String,
    pub session_id: Uuid,
}

/// The parameters of a token request (`grant_type=authorization_code`).
#[derive(Debug, Clone, Copy)]
pub struct CodeExchange<'a> {
    pub code: &'a str,
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub code_verifier: &'a str,
}

/// A service identity allowed to sign in for one audience: an entry of the
/// deployment's `SERVICE_CLIENTS` (e.g. aura-gateway for `z-billing`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceClientGrant {
    /// The service's zauth identity.
    pub identity_id: Uuid,
    /// The only audience its tokens carry.
    pub audience: String,
    /// A disabled service gets no tokens and its sessions are inactive,
    /// but it stays a service identity: no person session either.
    pub disabled: bool,
}

/// Marks a session as a registered service's: stored under the session id
/// in `service_sessions`. Its tokens carry `audience` alone, at sign-in and
/// on every refresh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceSessionRecord {
    /// The service identity the session belongs to.
    pub identity_id: Uuid,
    /// The audience of every token of the session.
    pub audience: String,
    pub created_at: u64,
    /// Same as the session's; the row is swept after it.
    pub expires_at: u64,
}

/// An access token issued to a registered client: no refresh token.
#[derive(Debug, Clone)]
pub struct ClientAccessToken {
    pub access_token: String,
    /// Seconds until the token expires.
    pub expires_in: u64,
}

/// JWKS response for public key distribution
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JwksResponse {
    pub keys: Vec<JsonWebKey>,
}

/// JSON Web Key for JWKS endpoint
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonWebKey {
    pub kty: String, // Key type: "OKP"
    #[serde(rename = "use", skip_serializing_if = "Option::is_none")]
    pub use_: Option<String>, // "sig"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alg: Option<String>, // "EdDSA"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kid: Option<String>, // Key ID
    pub crv: String, // Curve: "Ed25519"
    pub x: String,   // Base64url encoded public key
}

/// Token introspection response
///
/// Extends standard OAuth2 introspection with zid specific claims
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenIntrospection {
    // Standard OAuth2 introspection fields
    pub active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exp: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iat: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nbf: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aud: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iss: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jti: Option<String>,

    // zid specific fields
    pub identity_id: Uuid,
    pub machine_id: Uuid,
    pub namespace_id: Uuid,
    pub session_id: Uuid,
    pub capabilities: Vec<String>,
    pub scopes: Vec<String>,
    pub revocation_epoch: u64,
    pub issued_at: u64,
    pub expires_at: u64,
}

/// Revocation event for integration subsystem
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevocationEvent {
    pub event_type: RevocationEventType,
    pub identity_id: Uuid,
    pub session_id: Option<Uuid>,
    pub machine_id: Option<Uuid>,
    pub token_family_id: Option<Uuid>,
    pub timestamp: u64,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RevocationEventType {
    SessionRevoked,
    AllSessionsRevoked,
    TokenFamilyRevoked,
    MachineRevoked,
    IdentityFrozen,
}

// Re-export utilities from zid-crypto
pub use zid_crypto::{
    base64_url_decode, base64_url_encode, current_timestamp, generate_random_bytes,
};

/// Helper function to compute SHA256 hash.
///
/// Note: This uses SHA256 rather than BLAKE3 because JWT tokens require SHA256
/// for compatibility with standard JWT libraries and validators.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}
