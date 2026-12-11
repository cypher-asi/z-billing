//! PKCE (RFC 7636) for the authorization codes zauth issues, S256 only.
//!
//! The client (zpay's server) keeps the verifier and sends only its S256
//! challenge on the authorize request; the token request must present the
//! verifier. A leaked or intercepted code is useless without it.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use sha2::{Digest, Sha256};

const VERIFIER_MIN_LEN: usize = 43;
const VERIFIER_MAX_LEN: usize = 128;
/// Length of `BASE64URL(SHA256(..))` without padding.
const CHALLENGE_LEN: usize = 43;

/// The S256 challenge for `verifier`: `BASE64URL(SHA256(verifier))`.
pub fn s256_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Whether `challenge` can be an S256 challenge: 43 base64url characters.
pub fn is_valid_code_challenge(challenge: &str) -> bool {
    challenge.len() == CHALLENGE_LEN
        && challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Whether `verifier` is well formed (RFC 7636 section 4.1) and hashes to
/// `challenge`. The comparison takes the same time wherever they differ.
pub fn verify_pkce(verifier: &str, challenge: &str) -> bool {
    if !is_valid_verifier(verifier) {
        return false;
    }
    let expected = s256_challenge(verifier);
    constant_time_eq(expected.as_bytes(), challenge.as_bytes())
}

/// 43 to 128 characters of `[A-Za-z0-9-._~]`.
fn is_valid_verifier(verifier: &str) -> bool {
    (VERIFIER_MIN_LEN..=VERIFIER_MAX_LEN).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

    #[test]
    fn rfc7636_appendix_b_vector() {
        assert_eq!(s256_challenge(VERIFIER), CHALLENGE);
        assert!(verify_pkce(VERIFIER, CHALLENGE));
        assert!(is_valid_code_challenge(CHALLENGE));
    }

    #[test]
    fn wrong_or_malformed_verifiers_fail() {
        let other = "eBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let too_short = &VERIFIER[..42];
        let too_long = "a".repeat(129);
        let bad_char = format!("{}+", &VERIFIER[..42]);
        for verifier in [other, too_short, too_long.as_str(), bad_char.as_str(), ""] {
            assert!(!verify_pkce(verifier, CHALLENGE), "{verifier}");
        }
        // The plain method is not supported: the challenge must be the hash.
        assert!(!verify_pkce(VERIFIER, VERIFIER));
    }

    #[test]
    fn challenge_shape_is_checked() {
        for challenge in [
            "",
            &CHALLENGE[..42],
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM=",
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw+cM",
        ] {
            assert!(!is_valid_code_challenge(challenge), "{challenge}");
        }
    }
}
