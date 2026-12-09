//! PKCE (RFC 7636) with the S256 method.
//!
//! The server creates the verifier, keeps only its S256 challenge with the
//! OAuth state and hands the verifier to the browser that started the flow.
//! The callback must present the verifier: that binds the state to the
//! browser (login CSRF) and makes a leaked authorization code useless on
//! its own.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::RngCore;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Method name sent as `code_challenge_method`.
pub const PKCE_METHOD_S256: &str = "S256";

const VERIFIER_MIN_LEN: usize = 43;
const VERIFIER_MAX_LEN: usize = 128;

/// A PKCE verifier and its S256 challenge.
#[derive(Debug, Clone)]
pub struct PkcePair {
    /// Secret the browser keeps and sends back on the callback.
    pub verifier: String,
    /// `BASE64URL(SHA256(verifier))`, sent to the provider and stored.
    pub challenge: String,
}

/// Generate a verifier from 32 random bytes (43 base64url characters).
pub fn generate_pkce() -> PkcePair {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let challenge = s256_challenge(&verifier);
    PkcePair {
        verifier,
        challenge,
    }
}

/// The S256 challenge for `verifier`.
pub fn s256_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Whether `verifier` is well formed and hashes to `challenge`.
pub fn verify_pkce(verifier: &str, challenge: &str) -> bool {
    if !is_valid_verifier(verifier) {
        return false;
    }
    let expected = s256_challenge(verifier);
    expected.as_bytes().ct_eq(challenge.as_bytes()).into()
}

/// RFC 7636 section 4.1: 43 to 128 unreserved characters.
fn is_valid_verifier(verifier: &str) -> bool {
    (VERIFIER_MIN_LEN..=VERIFIER_MAX_LEN).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc7636_appendix_b_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            s256_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn generated_pair_verifies() {
        let pair = generate_pkce();
        assert_eq!(pair.verifier.len(), 43);
        assert!(verify_pkce(&pair.verifier, &pair.challenge));
        assert_ne!(generate_pkce().verifier, pair.verifier);
    }

    #[test]
    fn rejects_wrong_or_malformed_verifiers() {
        let pair = generate_pkce();
        let other = generate_pkce();
        let cases = [
            ("", "empty"),
            ("short", "too short"),
            (other.verifier.as_str(), "another flow's verifier"),
            (pair.challenge.as_str(), "the challenge itself"),
        ];
        for (verifier, label) in cases {
            assert!(!verify_pkce(verifier, &pair.challenge), "{label}");
        }
        let bad_chars = format!("{}!", &pair.verifier[..42]);
        assert!(!verify_pkce(&bad_chars, &s256_challenge(&bad_chars)));
    }
}
