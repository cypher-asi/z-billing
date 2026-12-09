//! Email sign-ups waiting for their emailed link.
//!
//! Invariants:
//! - Starting a sign-up hands the client a [`PendingSignUpSecret`] (32 bytes
//!   from the OS CSPRNG, hex) and mails the address a
//!   [`crate::email_token::EmailTokenPurpose::CompleteSignUp`] link. Only
//!   `BLAKE3(secret)` is stored, inside the token's [`PendingSignUp`].
//! - The link completes the sign-up only together with that secret, so a
//!   sign-up someone started for another person's address cannot be
//!   finished by that person clicking the link: whoever chose the password
//!   must also hold the link, which only the inbox owner receives.
//! - Every start gets a secret, whatever the address, so the answer says
//!   nothing about whether the address is taken.

use serde::{Deserialize, Serialize};

use crate::email_token::{generate_token, token_hash, IssuedEmailToken};
use crate::errors::{AuthMethodsError, Result};

/// What a `CompleteSignUp` token keeps until it is redeemed. Stored
/// JSON-encoded in `EmailToken::pending_opaque_record`, so token records
/// keep their stored shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PendingSignUp {
    /// OPAQUE password file of the new email credential
    pub(crate) opaque_record: Vec<u8>,
    /// Name of the identity's personal namespace, if one was asked for
    pub(crate) namespace_name: Option<String>,
    /// `BLAKE3` of the [`PendingSignUpSecret`] the starting client holds.
    /// Records written before secrets existed have none and never complete.
    #[serde(default)]
    pub(crate) secret_hash: Option<[u8; 32]>,
}

impl PendingSignUp {
    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self)
            .map_err(|e| AuthMethodsError::Other(format!("encode pending sign-up: {e}")))
    }

    /// A record that does not decode is treated as an unusable token.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        serde_json::from_slice(bytes).map_err(|_| AuthMethodsError::InvalidEmailToken)
    }

    /// This sign-up if `presented` is its secret; otherwise
    /// [`AuthMethodsError::SignUpStartedElsewhere`]. Compared in constant time.
    pub(crate) fn unlocked_by(self, presented: Option<&str>) -> Result<Self> {
        use subtle::ConstantTimeEq;
        let matches = match (self.secret_hash, presented) {
            (Some(expected), Some(secret)) => bool::from(expected.ct_eq(&token_hash(secret))),
            _ => false,
        };
        if matches {
            Ok(self)
        } else {
            Err(AuthMethodsError::SignUpStartedElsewhere)
        }
    }
}

/// Secret the client that started a sign-up keeps, to present with the
/// emailed link. Hex of 32 CSPRNG bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingSignUpSecret(String);

impl PendingSignUpSecret {
    /// A new random secret.
    pub(crate) fn generate() -> Self {
        Self(generate_token())
    }

    /// `BLAKE3` of the secret, as stored.
    pub(crate) fn hash(&self) -> [u8; 32] {
        token_hash(&self.0)
    }

    /// The secret, for the response to the client that started the sign-up.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

// Keeps the secret out of logs and panics.
impl std::fmt::Debug for PendingSignUpSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PendingSignUpSecret([REDACTED])")
    }
}

/// Result of starting an email sign-up.
#[derive(Debug, Clone)]
pub struct StartedEmailSignUp {
    /// Email to send: a sign-up link, an account-exists notice, or `None`
    /// while the address's cooldown or daily cap holds mail back
    pub email: Option<IssuedEmailToken>,
    /// Secret to hand to the client; given for every address and outcome
    pub pending_secret: PendingSignUpSecret,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(secret_hash: Option<[u8; 32]>) -> PendingSignUp {
        PendingSignUp {
            opaque_record: vec![1, 2, 3],
            namespace_name: Some("Personal".into()),
            secret_hash,
        }
    }

    #[test]
    fn pending_sign_up_round_trips_and_garbage_is_an_invalid_token() {
        let original = pending(Some([7; 32]));
        let decoded = PendingSignUp::decode(&original.encode().unwrap()).unwrap();
        assert_eq!(decoded, original);
        assert!(matches!(
            PendingSignUp::decode(&[1, 2, 3]),
            Err(AuthMethodsError::InvalidEmailToken)
        ));
    }

    #[test]
    fn records_from_before_secrets_decode_without_one() {
        let legacy = br#"{"opaque_record":[1,2,3],"namespace_name":null}"#;
        let decoded = PendingSignUp::decode(legacy).unwrap();
        assert_eq!(decoded.secret_hash, None);
        assert!(matches!(
            decoded.unlocked_by(Some("anything")),
            Err(AuthMethodsError::SignUpStartedElsewhere)
        ));
    }

    #[test]
    fn only_the_starting_clients_secret_unlocks_the_sign_up() {
        let secret = PendingSignUpSecret::generate();
        let other = PendingSignUpSecret::generate();
        let sign_up = pending(Some(secret.hash()));
        for (presented, unlocks) in [
            (Some(secret.expose()), true),
            (Some(other.expose()), false),
            (Some(""), false),
            (None, false),
        ] {
            let result = sign_up.clone().unlocked_by(presented);
            assert_eq!(result.is_ok(), unlocks, "{presented:?}");
        }
    }

    #[test]
    fn secrets_are_random_and_hidden_from_debug() {
        let (a, b) = (
            PendingSignUpSecret::generate(),
            PendingSignUpSecret::generate(),
        );
        assert_eq!(a.expose().len(), 64);
        assert_ne!(a, b);
        assert!(!format!("{a:?}").contains(a.expose()));
    }
}
