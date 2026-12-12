//! zero sign in access-token verification.
//!
//! zero sign in is served by zauth (which wraps zid). zauth signs `EdDSA`
//! (Ed25519) access tokens with a `kid`, publishes its public keys at
//! `/.well-known/jwks.json`, issues `aud` as an array, sets `nbf == iat` and a
//! 900-second lifetime by default, and reports revoked sessions through
//! `POST /v1/auth/introspect`.
//!
//! [`ZeroSignIn::verify`] checks a token locally (algorithm, key, signature,
//! issuer, audience, time window and claim shape) and then asks zauth whether
//! the session is still active. The result says who signed in; it grants no
//! permission. Operator permission is a separate, server-side decision (see
//! [`crate::operator_access`]).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use jsonwebtoken::errors::ErrorKind;
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::config::ServiceConfig;
use crate::introspection_cache::IntrospectionCache;

/// Longest access-token lifetime accepted, in seconds (zauth's default TTL).
pub const MAX_TOKEN_LIFETIME_SECS: u64 = 900;

/// Allowed clock skew between zauth and zpay, applied to `nbf` only.
const NOT_BEFORE_SKEW_SECS: u64 = 30;

/// zauth's default audience. Tokens for it are never accepted for billing.
pub const ZERO_VAULT_AUDIENCE: &str = "zero-vault";

const KEY_CACHE_TTL: Duration = Duration::from_secs(3600);
const KEY_FETCH_WINDOW: Duration = Duration::from_secs(60);
const KEY_FETCHES_PER_WINDOW: usize = 5;
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(10);

/// A verified, active zero sign in session. Carries identity only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedIn {
    /// The zero sign in identity (the token `sub`).
    pub identity_id: Uuid,
    /// The zauth session the token belongs to.
    pub session_id: Uuid,
    /// The token's `exp` (Unix seconds). The token is refused from then on.
    pub expires_at: u64,
}

/// Why a token did not produce a [`SignedIn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    /// The token is missing, malformed, forged, expired, revoked or meant for
    /// another issuer or audience. The caller is not signed in.
    NotSignedIn,
    /// zauth's keys or introspection could not be reached, so no decision was made.
    Unavailable,
}

/// Claims as issued by zauth's `build_token_claims`. Every field is required.
#[derive(Debug, Deserialize)]
#[allow(dead_code)] // Required for shape; not used for decisions.
struct TokenClaims {
    iss: String,
    sub: String,
    aud: Vec<String>,
    iat: u64,
    nbf: u64,
    exp: u64,
    jti: String,
    machine_id: String,
    namespace_id: String,
    session_id: String,
    capabilities: Vec<String>,
    scope: Vec<String>,
    revocation_epoch: u64,
}

#[derive(Debug, Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Debug, Deserialize)]
struct Jwk {
    kty: String,
    #[serde(default)]
    kid: Option<String>,
    #[serde(default)]
    alg: Option<String>,
    #[serde(default, rename = "use")]
    key_use: Option<String>,
    #[serde(default)]
    crv: Option<String>,
    #[serde(default)]
    x: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Introspection {
    active: bool,
    #[serde(default)]
    identity_id: Option<Uuid>,
}

#[derive(Default)]
struct KeyCache {
    keys: HashMap<String, DecodingKey>,
    fetched_at: Option<Instant>,
    recent_fetches: Vec<Instant>,
}

/// Verifier for zero sign in access tokens issued by one zauth deployment.
pub struct ZeroSignIn {
    base_url: String,
    issuer: String,
    audience: String,
    client: reqwest::Client,
    keys: Mutex<KeyCache>,
    introspections: IntrospectionCache,
}

impl ZeroSignIn {
    /// Build a verifier from `AUTH_BASE_URL`, `AUTH_ISSUER` and `AUTH_AUDIENCE`.
    #[must_use]
    pub fn new(config: &ServiceConfig) -> Self {
        let base_url = config.auth_base_url.trim_end_matches('/').to_owned();
        let issuer = config
            .auth_issuer
            .clone()
            .unwrap_or_else(|| base_url.clone());
        if config.auth_audience == ZERO_VAULT_AUDIENCE {
            tracing::error!("AUTH_AUDIENCE is zero-vault; zero sign in tokens will be refused");
        }
        Self {
            base_url,
            issuer,
            audience: config.auth_audience.clone(),
            client: reqwest::Client::new(),
            keys: Mutex::default(),
            introspections: IntrospectionCache::default(),
        }
    }

    /// Verify `token` at unix time `now` and confirm its session is active.
    pub async fn verify(&self, token: &str, now: u64) -> Result<SignedIn, VerifyError> {
        let signed_in = self.verify_offline(token, now).await?;
        self.confirm_active(token, signed_in.identity_id).await?;
        Ok(signed_in)
    }

    /// [`Self::verify`] for the service endpoints: when the token's identity
    /// is a service caller (`is_service_caller`), zauth's positive
    /// introspection answer is remembered for up to 60 seconds and never
    /// past the token's `exp`, so a busy service does not hit zauth's rate
    /// limit. Every other check runs on every call. Negative answers and
    /// errors are never remembered, and other identities are introspected
    /// every time.
    pub async fn verify_service(
        &self,
        token: &str,
        now: u64,
        is_service_caller: impl Fn(Uuid) -> bool,
    ) -> Result<SignedIn, VerifyError> {
        let signed_in = self.verify_offline(token, now).await?;
        let identity_id = signed_in.identity_id;
        if !is_service_caller(identity_id) {
            self.confirm_active(token, identity_id).await?;
            return Ok(signed_in);
        }
        if self.introspections.is_active(token, identity_id, now) {
            return Ok(signed_in);
        }
        self.confirm_active(token, identity_id).await?;
        self.introspections
            .remember_active(token, identity_id, now, signed_in.expires_at);
        Ok(signed_in)
    }

    /// Every check that does not need zauth's introspection endpoint.
    async fn verify_offline(&self, token: &str, now: u64) -> Result<SignedIn, VerifyError> {
        if self.audience == ZERO_VAULT_AUDIENCE {
            return Err(VerifyError::NotSignedIn);
        }
        let header = decode_header(token).map_err(|_| VerifyError::NotSignedIn)?;
        if header.alg != Algorithm::EdDSA {
            return Err(VerifyError::NotSignedIn);
        }
        let kid = header
            .kid
            .filter(|kid| !kid.is_empty())
            .ok_or(VerifyError::NotSignedIn)?;
        let key = self.key(&kid).await?;
        let claims = decode_claims(token, &key)?;
        check_claims(&claims, &self.issuer, &self.audience, now)
    }

    /// The key for `kid`, refreshing the cached key set on a miss.
    async fn key(&self, kid: &str) -> Result<DecodingKey, VerifyError> {
        // One lock across the refresh so concurrent misses share one fetch budget.
        let mut cache = self.keys.lock().await;
        let fresh = cache
            .fetched_at
            .is_some_and(|at| at.elapsed() < KEY_CACHE_TTL);
        if fresh {
            if let Some(key) = cache.keys.get(kid) {
                return Ok(key.clone());
            }
        }
        cache
            .recent_fetches
            .retain(|at| at.elapsed() < KEY_FETCH_WINDOW);
        if cache.recent_fetches.len() >= KEY_FETCHES_PER_WINDOW {
            return if cache.fetched_at.is_some() {
                Err(VerifyError::NotSignedIn)
            } else {
                Err(VerifyError::Unavailable)
            };
        }
        cache.recent_fetches.push(Instant::now());
        cache.keys = self.fetch_keys().await?;
        cache.fetched_at = Some(Instant::now());
        cache.keys.get(kid).cloned().ok_or(VerifyError::NotSignedIn)
    }

    async fn fetch_keys(&self) -> Result<HashMap<String, DecodingKey>, VerifyError> {
        let url = format!("{}/.well-known/jwks.json", self.base_url);
        let jwks: Jwks = self
            .client
            .get(&url)
            .timeout(UPSTREAM_TIMEOUT)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| {
                tracing::error!(%error, %url, "zero sign in keys could not be fetched");
                VerifyError::Unavailable
            })?
            .json()
            .await
            .map_err(|error| {
                tracing::error!(%error, %url, "zero sign in keys could not be parsed");
                VerifyError::Unavailable
            })?;
        Ok(jwks.keys.into_iter().filter_map(ed25519_key).collect())
    }

    /// Ask zauth whether the token's session is still active (not revoked).
    async fn confirm_active(&self, token: &str, identity_id: Uuid) -> Result<(), VerifyError> {
        let url = format!("{}/v1/auth/introspect", self.base_url);
        let response = self
            .client
            .post(&url)
            .bearer_auth(token)
            .json(&serde_json::json!({ "token": token }))
            .timeout(UPSTREAM_TIMEOUT)
            .send()
            .await
            .map_err(|error| {
                tracing::error!(%error, %url, "zero sign in introspection failed");
                VerifyError::Unavailable
            })?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(VerifyError::NotSignedIn);
        }
        if !status.is_success() {
            tracing::error!(%status, %url, "zero sign in introspection returned an error");
            return Err(VerifyError::Unavailable);
        }
        let introspection: Introspection = response.json().await.map_err(|error| {
            tracing::error!(%error, %url, "zero sign in introspection could not be parsed");
            VerifyError::Unavailable
        })?;
        if introspection.active && introspection.identity_id == Some(identity_id) {
            Ok(())
        } else {
            Err(VerifyError::NotSignedIn)
        }
    }

    #[cfg(test)]
    fn with_keys(config: &ServiceConfig, keys: HashMap<String, DecodingKey>) -> Self {
        let verifier = Self::new(config);
        let mut cache = verifier.keys.try_lock().expect("new verifier is unlocked");
        cache.keys = keys;
        cache.fetched_at = Some(Instant::now());
        drop(cache);
        verifier
    }
}

/// An Ed25519 signing key from a JWKS entry, keyed by `kid`.
fn ed25519_key(jwk: Jwk) -> Option<(String, DecodingKey)> {
    let usable = jwk.kty == "OKP"
        && jwk.crv.as_deref() == Some("Ed25519")
        && jwk.alg.as_deref().unwrap_or("EdDSA") == "EdDSA"
        && jwk.key_use.as_deref().unwrap_or("sig") == "sig";
    if !usable {
        return None;
    }
    let kid = jwk.kid.filter(|kid| !kid.is_empty())?;
    let key = DecodingKey::from_ed_components(&jwk.x?).ok()?;
    Some((kid, key))
}

/// Signature and claim shape only; issuer, audience and time are checked by
/// [`check_claims`] against an explicit clock.
fn decode_claims(token: &str, key: &DecodingKey) -> Result<TokenClaims, VerifyError> {
    let mut validation = Validation::new(Algorithm::EdDSA);
    validation.algorithms = vec![Algorithm::EdDSA];
    validation.validate_exp = false;
    validation.validate_nbf = false;
    validation.validate_aud = false;
    validation.leeway = 0;
    validation.set_required_spec_claims(&["exp", "nbf", "iss", "aud", "sub"]);
    decode::<TokenClaims>(token, key, &validation)
        .map(|data| data.claims)
        .map_err(|error| {
            if matches!(error.kind(), ErrorKind::InvalidSignature) {
                tracing::warn!("zero sign in token with an invalid signature");
            }
            VerifyError::NotSignedIn
        })
}

fn check_claims(
    claims: &TokenClaims,
    issuer: &str,
    audience: &str,
    now: u64,
) -> Result<SignedIn, VerifyError> {
    let deny = Err(VerifyError::NotSignedIn);
    if claims.iss != issuer {
        return deny;
    }
    if claims.aud.iter().any(|aud| aud == ZERO_VAULT_AUDIENCE)
        || !claims.aud.iter().any(|aud| aud == audience)
    {
        return deny;
    }
    if !is_within_window(claims, now) {
        return deny;
    }
    if claims.jti.is_empty() {
        return deny;
    }
    let parse = |value: &str| Uuid::parse_str(value).map_err(|_| VerifyError::NotSignedIn);
    let identity_id = parse(&claims.sub)?;
    let session_id = parse(&claims.session_id)?;
    parse(&claims.machine_id)?;
    parse(&claims.namespace_id)?;
    Ok(SignedIn {
        identity_id,
        session_id,
        expires_at: claims.exp,
    })
}

fn is_within_window(claims: &TokenClaims, now: u64) -> bool {
    claims.iat <= claims.nbf
        && claims.nbf < claims.exp
        && claims.exp - claims.iat <= MAX_TOKEN_LIFETIME_SECS
        && claims.nbf <= now.saturating_add(NOT_BEFORE_SKEW_SECS)
        && now < claims.exp
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{encode, EncodingKey, Header};
    use serde_json::{json, Value};

    // RFC 8032 section 7.1, TEST 1 and TEST 2 (public test vectors, not secrets).
    const TEST1_SECRET: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
    const TEST1_PUBLIC: &str = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    const TEST2_SECRET: &str = "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb";

    const ISSUER: &str = "https://zid.example.test";
    const AUDIENCE: &str = "z-billing";
    const KID: &str = "rfc8032-test-1";
    const NOW: u64 = 1_700_000_000;
    const IDENTITY: &str = "33333333-3333-4333-8333-333333333333";
    const SESSION: &str = "99999999-9999-4999-8999-999999999999";

    fn signing_key(secret_hex: &str) -> EncodingKey {
        let mut der = vec![
            0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
            0x04, 0x20,
        ];
        der.extend(hex::decode(secret_hex).unwrap());
        EncodingKey::from_ed_der(&der)
    }

    fn config() -> ServiceConfig {
        ServiceConfig {
            auth_base_url: ISSUER.into(),
            auth_audience: AUDIENCE.into(),
            ..ServiceConfig::default()
        }
    }

    fn verifier_for(config: &ServiceConfig) -> ZeroSignIn {
        let key = DecodingKey::from_ed_der(&hex::decode(TEST1_PUBLIC).unwrap());
        ZeroSignIn::with_keys(config, HashMap::from([(KID.to_owned(), key)]))
    }

    fn verifier() -> ZeroSignIn {
        verifier_for(&config())
    }

    fn claims() -> Value {
        let iat = NOW - 60;
        json!({
            "iss": ISSUER,
            "sub": IDENTITY,
            "aud": [AUDIENCE],
            "iat": iat,
            "nbf": iat,
            "exp": iat + MAX_TOKEN_LIFETIME_SECS,
            "jti": "77777777-7777-4777-8777-777777777777",
            "machine_id": "88888888-8888-4888-8888-888888888888",
            "namespace_id": "11111111-1111-4111-8111-111111111111",
            "session_id": SESSION,
            "capabilities": ["AUTHENTICATE"],
            "scope": [],
            "revocation_epoch": 0
        })
    }

    fn with(field: &str, value: Value) -> Value {
        let mut claims = claims();
        claims[field] = value;
        claims
    }

    fn sign_with(claims: &Value, secret: &str, kid: Option<&str>) -> String {
        let mut header = Header::new(Algorithm::EdDSA);
        header.kid = kid.map(str::to_owned);
        encode(&header, claims, &signing_key(secret)).unwrap()
    }

    fn sign(claims: &Value) -> String {
        sign_with(claims, TEST1_SECRET, Some(KID))
    }

    async fn check(token: &str) -> Result<SignedIn, VerifyError> {
        verifier().verify_offline(token, NOW).await
    }

    #[tokio::test]
    async fn valid_token_yields_identity_and_session() {
        assert_eq!(
            check(&sign(&claims())).await,
            Ok(SignedIn {
                identity_id: IDENTITY.parse().unwrap(),
                session_id: SESSION.parse().unwrap(),
                expires_at: NOW - 60 + MAX_TOKEN_LIFETIME_SECS,
            })
        );
    }

    #[tokio::test]
    async fn issuer_defaults_to_base_url_without_trailing_slash() {
        let config = ServiceConfig {
            auth_base_url: format!("{ISSUER}/"),
            ..config()
        };
        let token = sign(&claims());
        assert!(verifier_for(&config)
            .verify_offline(&token, NOW)
            .await
            .is_ok());

        let config = ServiceConfig {
            auth_issuer: Some("https://issuer.example.test".into()),
            ..config
        };
        let verifier = verifier_for(&config);
        assert_eq!(
            verifier.verify_offline(&token, NOW).await,
            Err(VerifyError::NotSignedIn)
        );
        let token = sign(&with("iss", json!("https://issuer.example.test")));
        assert!(verifier.verify_offline(&token, NOW).await.is_ok());
    }

    #[tokio::test]
    async fn wrong_signer_kid_and_algorithm_are_refused() {
        let other_signer = sign_with(&claims(), TEST2_SECRET, Some(KID));
        let no_kid = sign_with(&claims(), TEST1_SECRET, None);
        let mut hs = Header::new(Algorithm::HS256);
        hs.kid = Some(KID.into());
        let hs256 = encode(&hs, &claims(), &EncodingKey::from_secret(b"secret")).unwrap();
        let good = sign(&claims());
        let other = sign(&with("jti", json!("another")));
        let (body, _) = good.rsplit_once('.').unwrap();
        let (_, signature) = other.rsplit_once('.').unwrap();
        let swapped = format!("{body}.{signature}");

        for token in [
            other_signer,
            no_kid,
            hs256,
            swapped,
            String::new(),
            "test-token:x".into(),
        ] {
            assert_eq!(
                check(&token).await,
                Err(VerifyError::NotSignedIn),
                "{token}"
            );
        }
    }

    #[tokio::test]
    async fn wrong_issuer_and_audience_are_refused() {
        for (field, value) in [
            ("iss", json!("https://zid.zero.tech")),
            ("aud", json!(["other"])),
            ("aud", json!([])),
            ("aud", json!([ZERO_VAULT_AUDIENCE])),
            ("aud", json!([AUDIENCE, ZERO_VAULT_AUDIENCE])),
            ("aud", json!(AUDIENCE)),
        ] {
            assert_eq!(
                check(&sign(&with(field, value.clone()))).await,
                Err(VerifyError::NotSignedIn),
                "{field} = {value}"
            );
        }
    }

    #[tokio::test]
    async fn zero_vault_audience_config_refuses_everything() {
        let config = ServiceConfig {
            auth_audience: ZERO_VAULT_AUDIENCE.into(),
            ..config()
        };
        let token = sign(&with("aud", json!([ZERO_VAULT_AUDIENCE])));
        assert_eq!(
            verifier_for(&config).verify_offline(&token, NOW).await,
            Err(VerifyError::NotSignedIn)
        );
    }

    #[tokio::test]
    async fn token_times_are_enforced() {
        let skew = NOT_BEFORE_SKEW_SECS;
        let ttl = MAX_TOKEN_LIFETIME_SECS;
        let cases = [
            // (iat, nbf, exp, accepted)
            (NOW - ttl + 1, NOW - ttl + 1, NOW + 1, true),
            (NOW + skew, NOW + skew, NOW + 100, true), // zauth clock slightly ahead
            (NOW - ttl, NOW - ttl, NOW, false),        // exp == now
            (NOW - 1000, NOW - 1000, NOW - 100, false), // expired
            (NOW + skew + 1, NOW + skew + 1, NOW + 100, false), // not yet valid
            (NOW - 10, NOW - 20, NOW + 100, false),    // nbf before iat
            (NOW - 10, NOW - 10, NOW - 10 + ttl + 1, false), // longer than allowed
            (NOW - 10, NOW - 10, NOW - 10, false),     // empty window
        ];
        for (iat, nbf, exp, accepted) in cases {
            let mut claims = claims();
            claims["iat"] = json!(iat);
            claims["nbf"] = json!(nbf);
            claims["exp"] = json!(exp);
            assert_eq!(
                check(&sign(&claims)).await.is_ok(),
                accepted,
                "{iat} {nbf} {exp}"
            );
        }
    }

    #[tokio::test]
    async fn every_claim_is_required_and_ids_must_be_uuids() {
        for field in [
            "iss",
            "sub",
            "aud",
            "iat",
            "nbf",
            "exp",
            "jti",
            "machine_id",
            "namespace_id",
            "session_id",
            "capabilities",
            "scope",
            "revocation_epoch",
        ] {
            let mut claims = claims();
            claims.as_object_mut().unwrap().remove(field);
            assert_eq!(
                check(&sign(&claims)).await,
                Err(VerifyError::NotSignedIn),
                "missing {field}"
            );
        }
        for (field, bad) in [
            ("sub", json!("auth0|not-a-uuid")),
            ("machine_id", json!("x")),
            ("session_id", json!("x")),
            ("namespace_id", json!("x")),
            ("jti", json!("")),
            ("revocation_epoch", json!("0")),
        ] {
            assert_eq!(
                check(&sign(&with(field, bad))).await,
                Err(VerifyError::NotSignedIn),
                "bad {field}"
            );
        }
    }

    #[test]
    fn only_ed25519_signing_keys_are_loaded() {
        let x = "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo";
        let jwk = |value: Value| serde_json::from_value::<Jwk>(value).unwrap();
        let good = json!({"kty": "OKP", "crv": "Ed25519", "kid": "k", "alg": "EdDSA", "use": "sig", "x": x});
        assert!(ed25519_key(jwk(good.clone())).is_some());
        for (field, value) in [
            ("kty", json!("RSA")),
            ("crv", json!("X25519")),
            ("alg", json!("RS256")),
            ("use", json!("enc")),
            ("kid", json!("")),
        ] {
            let mut entry = good.clone();
            entry[field] = value;
            assert!(ed25519_key(jwk(entry)).is_none(), "{field}");
        }
    }

    /// `verify_service` against a stand-in zauth, with an explicit clock.
    mod service_introspection {
        use super::*;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        const OTHER: &str = "44444444-4444-4444-8444-444444444444";
        /// The latest `exp` the test tokens may have (`iat` + 900).
        const LAST_EXP: u64 = NOW - 60 + MAX_TOKEN_LIFETIME_SECS;

        fn introspection(status: u16, body: &Value) -> Mock {
            Mock::given(method("POST"))
                .and(path("/v1/auth/introspect"))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
        }

        fn active(identity: &str) -> Value {
            json!({"active": true, "identity_id": identity})
        }

        async fn zauth(status: u16, body: &Value) -> MockServer {
            let server = MockServer::start().await;
            introspection(status, body).mount(&server).await;
            server
        }

        fn verifier_at(server: &MockServer) -> ZeroSignIn {
            verifier_for(&ServiceConfig {
                auth_base_url: server.uri(),
                ..config()
            })
        }

        fn token_for(server: &MockServer, identity: &str, exp: u64) -> String {
            let mut claims = with("iss", json!(server.uri()));
            claims["sub"] = json!(identity);
            claims["exp"] = json!(exp);
            sign(&claims)
        }

        /// Keys are preloaded, so every request zauth saw is an introspection.
        async fn introspections(server: &MockServer) -> usize {
            server.received_requests().await.unwrap_or_default().len()
        }

        fn is_gateway(identity_id: Uuid) -> bool {
            identity_id.to_string() == IDENTITY
        }

        #[tokio::test]
        async fn same_token_is_introspected_once_within_the_ttl() {
            let zauth = zauth(200, &active(IDENTITY)).await;
            let verifier = verifier_at(&zauth);
            let token = token_for(&zauth, IDENTITY, LAST_EXP);
            for (at, expected_introspections) in [
                (NOW, 1),
                (NOW + 1, 1),
                (NOW + 59, 1),
                (NOW + 60, 2), // cached answer expired: asked again
                (NOW + 119, 2),
                (NOW + 120, 3),
            ] {
                let signed_in = verifier.verify_service(&token, at, is_gateway).await;
                assert_eq!(
                    signed_in.map(|s| s.identity_id.to_string()),
                    Ok(IDENTITY.into())
                );
                assert_eq!(
                    introspections(&zauth).await,
                    expected_introspections,
                    "{at}"
                );
            }

            // Another token of the same identity is asked about on its own.
            let other_token = token_for(&zauth, IDENTITY, LAST_EXP - 1);
            assert!(verifier
                .verify_service(&other_token, NOW + 120, is_gateway)
                .await
                .is_ok());
            assert_eq!(introspections(&zauth).await, 4);
        }

        #[tokio::test]
        async fn cached_answer_never_outlives_the_token() {
            let zauth = zauth(200, &active(IDENTITY)).await;
            let verifier = verifier_at(&zauth);
            let token = token_for(&zauth, IDENTITY, NOW + 20);
            assert!(verifier
                .verify_service(&token, NOW, is_gateway)
                .await
                .is_ok());
            assert!(verifier
                .verify_service(&token, NOW + 19, is_gateway)
                .await
                .is_ok());
            assert_eq!(
                verifier.verify_service(&token, NOW + 20, is_gateway).await,
                Err(VerifyError::NotSignedIn)
            );
            assert_eq!(introspections(&zauth).await, 1);
        }

        #[tokio::test]
        async fn negative_answers_and_errors_are_never_cached() {
            let cases = [
                (200, json!({"active": false}), VerifyError::NotSignedIn),
                (200, active(OTHER), VerifyError::NotSignedIn),
                (401, json!({}), VerifyError::NotSignedIn),
                (429, json!({}), VerifyError::Unavailable),
                (503, json!({}), VerifyError::Unavailable),
            ];
            for (status, body, error) in cases {
                let zauth = zauth(status, &body).await;
                let verifier = verifier_at(&zauth);
                let token = token_for(&zauth, IDENTITY, LAST_EXP);
                for at in [NOW, NOW + 1] {
                    assert_eq!(
                        verifier.verify_service(&token, at, is_gateway).await,
                        Err(error),
                        "{status} {body}"
                    );
                }
                assert_eq!(introspections(&zauth).await, 2, "{status} {body}");
            }
        }

        #[tokio::test]
        async fn revocation_reaches_zpay_within_the_ttl() {
            let zauth = MockServer::start().await;
            introspection(200, &active(IDENTITY))
                .up_to_n_times(1)
                .with_priority(1)
                .mount(&zauth)
                .await;
            introspection(200, &json!({"active": false}))
                .mount(&zauth)
                .await;
            let verifier = verifier_at(&zauth);
            let token = token_for(&zauth, IDENTITY, LAST_EXP);

            assert!(verifier
                .verify_service(&token, NOW, is_gateway)
                .await
                .is_ok());
            // Revoked in zauth now; the cached answer still holds.
            assert!(verifier
                .verify_service(&token, NOW + 59, is_gateway)
                .await
                .is_ok());
            for at in [NOW + 60, NOW + 61] {
                assert_eq!(
                    verifier.verify_service(&token, at, is_gateway).await,
                    Err(VerifyError::NotSignedIn),
                    "{at}"
                );
            }
            assert_eq!(introspections(&zauth).await, 3);
        }

        #[tokio::test]
        async fn other_identities_and_operator_checks_are_never_cached() {
            let zauth = zauth(200, &active(OTHER)).await;
            let verifier = verifier_at(&zauth);
            let token = token_for(&zauth, OTHER, LAST_EXP);
            for at in [NOW, NOW + 1] {
                assert!(verifier
                    .verify_service(&token, at, is_gateway)
                    .await
                    .is_ok());
                assert!(verifier.verify(&token, at).await.is_ok());
            }
            assert_eq!(introspections(&zauth).await, 4);
        }
    }
}
