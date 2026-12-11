//! PKCE (RFC 7636, S256) material for one sign in attempt.
//!
//! `state` and `verifier` are each 32 bytes from the operating system's CSPRNG,
//! base64url without padding (43 characters, so `.` can separate them).

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use sha2::{Digest, Sha256};

/// Length of 32 bytes in unpadded base64url.
const TOKEN_LEN: usize = 43;

/// The secrets of one attempt, held by the browser in the state cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attempt {
    pub(crate) state: String,
    pub(crate) verifier: String,
}

impl Attempt {
    /// Fresh random `state` and `verifier`.
    pub(crate) fn generate() -> Result<Self, getrandom::Error> {
        Ok(Self {
            state: random_token()?,
            verifier: random_token()?,
        })
    }

    /// Build from cookie parts, only when both look like our own tokens.
    pub(crate) fn from_parts(state: &str, verifier: &str) -> Option<Self> {
        (is_token(state) && is_token(verifier)).then(|| Self {
            state: state.to_owned(),
            verifier: verifier.to_owned(),
        })
    }

    /// `base64url(SHA-256(verifier))`.
    pub(crate) fn challenge(&self) -> String {
        challenge_for(&self.verifier)
    }
}

pub(crate) fn challenge_for(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn random_token() -> Result<String, getrandom::Error> {
    let mut bytes = [0_u8; 32];
    getrandom::getrandom(&mut bytes)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn is_token(value: &str) -> bool {
    value.len() == TOKEN_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Compare secrets without an early exit on the first differing byte: both
/// sides are hashed to equal length, then every digest byte is folded in.
pub(crate) fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = Sha256::digest(left.as_bytes());
    let right = Sha256::digest(right.as_bytes());
    left.iter()
        .zip(right.iter())
        .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_matches_the_rfc_7636_vector() {
        assert_eq!(
            challenge_for("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn attempts_are_43_char_url_safe_and_distinct() {
        let first = Attempt::generate().unwrap();
        let second = Attempt::generate().unwrap();
        for value in [&first.state, &first.verifier, &second.state] {
            assert!(is_token(value), "{value}");
        }
        assert_ne!(first, second);
        assert_ne!(first.state, first.verifier);
        assert_eq!(
            Attempt::from_parts(&first.state, &first.verifier),
            Some(first)
        );
    }

    #[test]
    fn malformed_parts_are_refused() {
        let good = "a".repeat(43);
        for (state, verifier) in [
            ("", good.as_str()),
            (good.as_str(), "short"),
            (good.as_str(), &"a".repeat(44)),
            (good.as_str(), &format!("{}.", "a".repeat(42))),
            (good.as_str(), &format!("{}=", "a".repeat(42))),
        ] {
            assert_eq!(Attempt::from_parts(state, verifier), None);
        }
    }

    #[test]
    fn constant_time_eq_compares_whole_values() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "abcd"));
        assert!(!constant_time_eq("", "a"));
        assert!(constant_time_eq("", ""));
    }
}
