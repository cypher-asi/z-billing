//! A stand-in zero sign in (zauth) for integration tests.
//!
//! wiremock serves zauth's `/.well-known/jwks.json` (the public RFC 8032
//! section 7.1 TEST 1 key, not a secret) and `/v1/auth/introspect`. Include
//! with `#[path = "support/zauth.rs"] mod zauth;`.
#![allow(dead_code)]

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde_json::json;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

pub const TEST1_SECRET: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
pub const TEST1_X: &str = "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo";
pub const KID: &str = "rfc8032-test-1";
pub const AUDIENCE: &str = "z-billing";
/// Signed in and listed as an operator by the tests that grant it.
pub const OPERATOR: &str = "33333333-3333-4333-8333-333333333333";
/// Signed in, never granted.
pub const MEMBER: &str = "44444444-4444-4444-8444-444444444444";
/// aura-gateway's identity in the tests that let it call the service endpoints.
pub const GATEWAY: &str = "66666666-6666-4666-8666-666666666666";
/// Signed in once, session now inactive.
pub const REVOKED: &str = "55555555-5555-4555-8555-555555555555";
/// An address where nothing listens: zauth unreachable.
pub const UNREACHABLE: &str = "http://127.0.0.1:1";

/// One issue time for the whole run, so a token built twice is the same token.
pub fn issued_at() -> u64 {
    static ISSUED_AT: OnceLock<u64> = OnceLock::new();
    *ISSUED_AT.get_or_init(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 10
    })
}

/// A zauth-shaped access token for `identity`, issued by `issuer`.
pub fn token(issuer: &str, identity: &str) -> String {
    token_with(issuer, identity, &json!({}))
}

/// [`token`] with some claims replaced, such as an `exp` in the past or
/// another `aud`. zauth's introspection does not know these tokens.
pub fn token_with(issuer: &str, identity: &str, overrides: &serde_json::Value) -> String {
    let mut der = vec![
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    der.extend(hex::decode(TEST1_SECRET).unwrap());
    let iat = issued_at();
    let mut claims = json!({
        "iss": issuer,
        "sub": identity,
        "aud": [AUDIENCE],
        "iat": iat,
        "nbf": iat,
        "exp": iat + 900,
        "jti": "77777777-7777-4777-8777-777777777777",
        "machine_id": "88888888-8888-4888-8888-888888888888",
        "namespace_id": "11111111-1111-4111-8111-111111111111",
        "session_id": "99999999-9999-4999-8999-999999999999",
        "capabilities": ["AUTHENTICATE"],
        "scope": ["billing:operate"],
        "revocation_epoch": 0
    });
    if let (Some(claims), Some(overrides)) = (claims.as_object_mut(), overrides.as_object()) {
        claims.extend(overrides.clone());
    }
    let mut header = Header::new(Algorithm::EdDSA);
    header.kid = Some(KID.into());
    encode(&header, &claims, &EncodingKey::from_ed_der(&der)).unwrap()
}

/// A stand-in zauth that knows four identities; `REVOKED`'s session is inactive.
pub async fn zauth() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/.well-known/jwks.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"keys": [
            {"kty": "OKP", "crv": "Ed25519", "kid": KID, "alg": "EdDSA", "use": "sig", "x": TEST1_X}
        ]})))
        .mount(&server)
        .await;
    for (identity, active) in [
        (OPERATOR, true),
        (MEMBER, true),
        (GATEWAY, true),
        (REVOKED, false),
    ] {
        Mock::given(method("POST"))
            .and(path("/v1/auth/introspect"))
            .and(body_partial_json(
                json!({"token": token(&server.uri(), identity)}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "active": active,
                "identity_id": active.then_some(identity),
            })))
            .mount(&server)
            .await;
    }
    server
}
