//! Email verification and password-reset tokens.
//!
//! Invariants:
//! - A token is 32 bytes from the OS CSPRNG, hex-encoded, and only ever
//!   leaves the server inside an email. Storage holds `BLAKE3(token)`.
//! - A token redeems only for its purpose, before `expires_at`, while it is
//!   the latest token for its purpose, identity and address, and once: the
//!   record is flipped to `consumed` with a compare-and-swap, so racing
//!   redemptions have exactly one winner.
//! - Attach-email tokens are also indexed per identity
//!   ([`PendingEmailAttachment`]); a password reset or change deletes every
//!   one of them, so a link requested before it no longer redeems.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Lifetime of an email verification token (24 hours).
pub const VERIFY_TOKEN_TTL_SECS: u64 = 24 * 60 * 60;

/// Lifetime of a password-reset token (30 minutes).
pub const RESET_TOKEN_TTL_SECS: u64 = 30 * 60;

/// Minimum time between two emails of one purpose to one address.
pub const EMAIL_TOKEN_COOLDOWN_SECS: u64 = 60;

/// What a token authorizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailTokenPurpose {
    /// Verify the address an identity signed up with.
    VerifySignUp,
    /// Verify an address added from settings; redeeming it attaches the
    /// address to the identity.
    AttachEmail,
    /// Set a new password for the address.
    ResetPassword,
}

impl EmailTokenPurpose {
    /// Stable name, used in storage keys and email templates.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::VerifySignUp => "verify_sign_up",
            Self::AttachEmail => "attach_email",
            Self::ResetPassword => "reset_password",
        }
    }

    /// How long a token of this purpose stays valid.
    pub fn ttl_secs(self) -> u64 {
        match self {
            Self::VerifySignUp | Self::AttachEmail => VERIFY_TOKEN_TTL_SECS,
            Self::ResetPassword => RESET_TOKEN_TTL_SECS,
        }
    }
}

/// Stored token record, keyed by `BLAKE3(token)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailToken {
    /// What the token authorizes
    pub purpose: EmailTokenPurpose,
    /// Address the token was sent to (lowercased)
    pub email: String,
    /// Identity the token acts on
    pub identity_id: Uuid,
    /// Issue time (unix seconds)
    pub created_at: u64,
    /// Expiry (unix seconds)
    pub expires_at: u64,
    /// Set once the token has been redeemed
    pub consumed: bool,
    /// OPAQUE password file of an address awaiting verification
    /// ([`EmailTokenPurpose::AttachEmail`] only)
    pub pending_opaque_record: Option<Vec<u8>>,
}

/// Latest token for one purpose, identity and address.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveEmailToken {
    /// `BLAKE3(token)` of the latest token
    pub token_hash: [u8; 32],
    /// When it was issued (unix seconds), for the resend cooldown
    pub issued_at: u64,
}

/// Unredeemed attach-email token of an identity, so a password reset or
/// change can find and delete it. Keyed `(identity_id, token_hash)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingEmailAttachment {
    /// `BLAKE3(token)` of the attach token
    pub token_hash: [u8; 32],
    /// When the token expires (unix seconds); the row is pruned after it
    pub expires_at: u64,
}

/// A freshly issued token, to be emailed to `email` and then dropped.
#[derive(Clone)]
pub struct IssuedEmailToken {
    /// What the token authorizes
    pub purpose: EmailTokenPurpose,
    /// Recipient address
    pub email: String,
    /// The secret token (hex); goes in the emailed link only
    pub token: String,
    /// Expiry (unix seconds)
    pub expires_at: u64,
}

// Keeps the secret out of logs and panics.
impl std::fmt::Debug for IssuedEmailToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedEmailToken")
            .field("purpose", &self.purpose)
            .field("token", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// New random token (hex of 32 CSPRNG bytes).
pub(crate) fn generate_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Storage key of a token.
pub(crate) fn token_hash(token: &str) -> [u8; 32] {
    zid_crypto::blake3_hash(token.trim().as_bytes())
}

/// Key of the latest-token record.
pub(crate) fn active_token_key(
    purpose: EmailTokenPurpose,
    identity_id: Uuid,
    email: &str,
) -> String {
    format!("{}:{}:{}", purpose.as_str(), identity_id, email)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_256_bit_hex() {
        let (a, b) = (generate_token(), generate_token());
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert_ne!(token_hash(&a), token_hash(&b));
    }

    #[test]
    fn issued_token_debug_hides_the_secret() {
        let issued = IssuedEmailToken {
            purpose: EmailTokenPurpose::ResetPassword,
            email: "a@example.com".into(),
            token: "secret-token-value".into(),
            expires_at: 1,
        };
        assert!(!format!("{issued:?}").contains("secret-token-value"));
    }

    #[test]
    fn reset_tokens_are_short_lived() {
        assert!(EmailTokenPurpose::ResetPassword.ttl_secs() <= 30 * 60);
        assert!(EmailTokenPurpose::VerifySignUp.ttl_secs() <= 24 * 60 * 60);
    }
}
