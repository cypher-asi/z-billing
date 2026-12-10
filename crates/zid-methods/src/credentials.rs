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
    /// When ownership was proven (unix seconds); `None` when unverified or
    /// verified before verification times were recorded
    #[serde(default)]
    pub verified_at: Option<u64>,
    /// How ownership was proven; `None` only when unverified
    #[serde(default)]
    pub verified_by: Option<VerificationMethod>,
    /// Whether this is the identity's primary method
    pub primary: bool,
}

/// How ownership of a sign-in method was proven.
///
/// Stored with bincode, which records the variant index: add new variants
/// (such as a passkey) at the end only, never reorder or remove one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationMethod {
    /// A link emailed to the address was opened (or a password reset
    /// sent to it was completed)
    EmailLink,
    /// The wallet signed a server-issued nonce
    WalletSignature,
    /// The provider's OAuth callback named the account
    OAuth(OAuthProvider),
}

impl VerificationMethod {
    /// Name in the credentials API: `email_link`, `wallet_signature` or
    /// `oauth` (the provider is given apart, see [`Self::provider`]).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::EmailLink => "email_link",
            Self::WalletSignature => "wallet_signature",
            Self::OAuth(_) => "oauth",
        }
    }

    /// The OAuth provider that vouched for the account, if any.
    pub fn provider(&self) -> Option<OAuthProvider> {
        match self {
            Self::OAuth(provider) => Some(*provider),
            _ => None,
        }
    }

    /// The only proof `method` has ever been verified with: for methods
    /// verified before the proof was recorded.
    pub fn implied_by(method: &CredentialRef) -> Option<Self> {
        match method.credential_type {
            CredentialType::Email => Some(Self::EmailLink),
            CredentialType::Wallet => Some(Self::WalletSignature),
            CredentialType::OAuth => OAuthProvider::parse(&method.identifier).map(Self::OAuth),
        }
    }
}

/// Value of `sign_in_verifications`: how and when a method was verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodVerification {
    /// How ownership was proven
    pub method: VerificationMethod,
    /// When (unix seconds)
    pub verified_at: u64,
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

#[cfg(test)]
mod tests {
    use super::*;

    const EVERY_METHOD: [VerificationMethod; 5] = [
        VerificationMethod::EmailLink,
        VerificationMethod::WalletSignature,
        VerificationMethod::OAuth(OAuthProvider::Google),
        VerificationMethod::OAuth(OAuthProvider::X),
        VerificationMethod::OAuth(OAuthProvider::EpicGames),
    ];

    #[test]
    fn method_verification_round_trips_through_bincode() {
        for method in EVERY_METHOD {
            let record = MethodVerification {
                method,
                verified_at: 1_750_000_000,
            };
            let bytes = bincode::serialize(&record).unwrap();
            let back: MethodVerification = bincode::deserialize(&bytes).unwrap();
            assert_eq!(back, record);
        }
    }

    /// Stored rows depend on the variant order; reordering must fail here.
    #[test]
    fn method_verification_layout_is_pinned() {
        let record = MethodVerification {
            method: VerificationMethod::OAuth(OAuthProvider::X),
            verified_at: 7,
        };
        let expected = [2, 0, 0, 0, 1, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(bincode::serialize(&record).unwrap(), expected);
        let email: VerificationMethod = bincode::deserialize(&[0, 0, 0, 0]).unwrap();
        assert_eq!(email, VerificationMethod::EmailLink);
        let wallet: VerificationMethod = bincode::deserialize(&[1, 0, 0, 0]).unwrap();
        assert_eq!(wallet, VerificationMethod::WalletSignature);
    }

    #[test]
    fn each_kind_implies_its_only_proof() {
        let cases = [
            (CredentialRef::email("a@example.com"), "email_link", None),
            (CredentialRef::wallet("0xabc"), "wallet_signature", None),
            (
                CredentialRef::oauth(OAuthProvider::EpicGames),
                "oauth",
                Some(OAuthProvider::EpicGames),
            ),
        ];
        for (method, name, provider) in cases {
            let implied = VerificationMethod::implied_by(&method).unwrap();
            assert_eq!(implied.as_str(), name, "{method:?}");
            assert_eq!(implied.provider(), provider, "{method:?}");
        }
        let unknown = CredentialRef {
            credential_type: CredentialType::OAuth,
            identifier: "myspace".to_string(),
        };
        assert_eq!(VerificationMethod::implied_by(&unknown), None);
    }

    /// JSON written before the verification fields existed still reads.
    #[test]
    fn credential_info_without_verification_fields_deserializes() {
        let old = r#"{"credential_type":"wallet","identifier":"0xabc",
            "created_at":1,"last_used_at":null,"verified":true,"primary":false}"#;
        let info: CredentialInfo = serde_json::from_str(old).unwrap();
        assert!(info.verified);
        assert_eq!(info.verified_at, None);
        assert_eq!(info.verified_by, None);
    }
}
