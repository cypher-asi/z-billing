//! Offline verification of zid-server access tokens against its JWKS.
//!
//! This is what a third-party service does to trust a zauth login without
//! calling the server: check the EdDSA signature with the published key and
//! read the claims.

use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::Value;

use crate::api::field;

/// Verify `token` with the matching key of `jwks`; returns its claims.
pub fn verify(token: &str, jwks: &Value) -> Result<Value> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        bail!("access token is not a JWT ({} parts)", parts.len());
    }
    let header = decode_json(parts[0]).context("JWT header")?;
    if header["alg"] != "EdDSA" {
        bail!("JWT alg is {}, expected EdDSA", header["alg"]);
    }
    let key = find_key(jwks, header["kid"].as_str())?;
    let signature_bytes = URL_SAFE_NO_PAD
        .decode(parts[2])
        .context("JWT signature is not base64url")?;
    let signature =
        Signature::from_slice(&signature_bytes).context("JWT signature is not Ed25519")?;
    let signed = format!("{}.{}", parts[0], parts[1]);
    key.verify(signed.as_bytes(), &signature)
        .context("JWT signature does not verify with the JWKS key")?;
    decode_json(parts[1]).context("JWT claims")
}

fn find_key(jwks: &Value, kid: Option<&str>) -> Result<VerifyingKey> {
    let keys = jwks["keys"].as_array().context("JWKS has no keys array")?;
    let jwk = keys
        .iter()
        .find(|k| kid.is_none() || k["kid"].as_str() == kid)
        .with_context(|| format!("no JWKS key with kid {kid:?}"))?;
    let x = URL_SAFE_NO_PAD
        .decode(field(jwk, "x")?)
        .context("JWK x is not base64url")?;
    let bytes: [u8; 32] = x
        .try_into()
        .map_err(|_| anyhow::anyhow!("JWK x is not 32 bytes"))?;
    VerifyingKey::from_bytes(&bytes).context("JWK x is not an Ed25519 key")
}

fn decode_json(part: &str) -> Result<Value> {
    let bytes = URL_SAFE_NO_PAD.decode(part).context("not base64url")?;
    serde_json::from_slice(&bytes).context("not JSON")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    fn token_and_jwks(claims: &Value) -> (String, Value) {
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","kid":"k1"}"#);
        let body = URL_SAFE_NO_PAD.encode(claims.to_string());
        let signed = format!("{header}.{body}");
        let signature = URL_SAFE_NO_PAD.encode(key.sign(signed.as_bytes()).to_bytes());
        let jwks = json!({ "keys": [{
            "kid": "k1",
            "x": URL_SAFE_NO_PAD.encode(key.verifying_key().to_bytes()),
        }]});
        (format!("{signed}.{signature}"), jwks)
    }

    #[test]
    fn valid_token_yields_its_claims() {
        let (token, jwks) = token_and_jwks(&json!({ "sub": "abc" }));
        assert_eq!(verify(&token, &jwks).unwrap()["sub"], "abc");
    }

    #[test]
    fn tampered_claims_are_rejected() {
        let (token, jwks) = token_and_jwks(&json!({ "sub": "abc" }));
        let parts: Vec<&str> = token.split('.').collect();
        let forged_body = URL_SAFE_NO_PAD.encode(br#"{"sub":"evil"}"#);
        let forged = format!("{}.{forged_body}.{}", parts[0], parts[2]);
        assert!(verify(&forged, &jwks).is_err());
    }

    #[test]
    fn unknown_kid_is_rejected() {
        let (token, mut jwks) = token_and_jwks(&json!({ "sub": "abc" }));
        jwks["keys"][0]["kid"] = json!("other");
        assert!(verify(&token, &jwks).is_err());
    }
}
