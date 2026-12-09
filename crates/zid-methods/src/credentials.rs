//! Sign-in methods of an identity as the credentials API names them, and
//! the records that hold an identity's sign-in settings.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::types::OAuthProvider;

/// Kind of sign-in method.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CredentialType {
    /// Email + password
    Email,
    /// OAuth provider
    OAuth,
    /// EVM or Solana wallet
    Wallet,
}

impl CredentialType {
    /// Name used in the credentials API: `email`, `oauth` or `wallet`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::OAuth => "oauth",
            Self::Wallet => "wallet",
        }
    }

    /// Parse an API name (see [`CredentialType::as_str`]).
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "email" => Some(Self::Email),
            "oauth" => Some(Self::OAuth),
            "wallet" => Some(Self::Wallet),
            _ => None,
        }
    }
}

/// One sign-in method: its kind and identifier (the address for email and
/// wallet, the provider name from [`OAuthProvider::api_name`] for OAuth).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialRef {
    /// Kind of method
    pub credential_type: CredentialType,
    /// Address or provider name
    pub identifier: String,
}

impl CredentialRef {
    /// An email method.
    pub fn email(address: &str) -> Self {
        Self::new(CredentialType::Email, address)
    }

    /// An OAuth method.
    pub fn oauth(provider: OAuthProvider) -> Self {
        Self::new(CredentialType::OAuth, provider.api_name())
    }

    /// A wallet method.
    pub fn wallet(address: &str) -> Self {
        Self::new(CredentialType::Wallet, address)
    }

    fn new(credential_type: CredentialType, identifier: &str) -> Self {
        Self {
            credential_type,
            identifier: identifier.to_string(),
        }
    }
}

/// A sign-in method of an identity, for listing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CredentialInfo {
    /// Kind of method
    pub credential_type: CredentialType,
    /// Address or provider name (see [`CredentialRef`])
    pub identifier: String,
    /// When the method was added (unix seconds)
    pub created_at: u64,
    /// Last sign-in with it, when recorded (unix seconds)
    pub last_used_at: Option<u64>,
    /// Whether ownership is proven (email confirmed; wallets and OAuth
    /// accounts are proven when linked)
    pub verified: bool,
    /// Whether this is the identity's primary method
    pub primary: bool,
}

impl CredentialInfo {
    /// The method this entry describes.
    pub fn reference(&self) -> CredentialRef {
        CredentialRef {
            credential_type: self.credential_type,
            identifier: self.identifier.clone(),
        }
    }
}

/// Sign-in settings of an identity (`sign_in_settings`, keyed by identity).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInSettings {
    /// Primary method chosen by the user; when absent or no longer linked,
    /// the sign-up method (else the oldest method) is primary.
    pub primary: Option<CredentialRef>,
    /// While set and in the future, a method is being removed and other
    /// removals wait, so two removals cannot leave the identity without a
    /// way to sign in. Expires on its own if the remover crashed.
    pub removal_lease_until: Option<u64>,
}

/// Value of `oauth_links_by_identity["{identity_id}:{provider}"]`: enough to
/// find the link, whose key is `"{provider}:{provider_user_id}"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthIdentityIndex {
    /// ID of the link record
    pub link_id: Uuid,
    /// Provider's user ID (part of the link key)
    pub provider_user_id: String,
}

impl OAuthProvider {
    /// Name in API paths and credential listings: `google`, `x`, `epic`.
    /// [`OAuthProvider::parse`] reads it back.
    pub fn api_name(&self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::X => "x",
            Self::EpicGames => "epic",
        }
    }

    /// Parse a provider name as clients send it (`google`, `x`, `twitter`,
    /// `epic`, `epic_games`), ignoring case.
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_lowercase().as_str() {
            "google" => Some(Self::Google),
            "x" | "twitter" => Some(Self::X),
            "epic" | "epic_games" => Some(Self::EpicGames),
            _ => None,
        }
    }

    /// Every provider.
    pub const ALL: [OAuthProvider; 3] = [Self::Google, Self::X, Self::EpicGames];
}
