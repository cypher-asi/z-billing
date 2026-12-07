//! Request authentication for payment compatibility routes.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::extract::FromRequestParts;
use axum::http::{header, request::Parts, HeaderMap, StatusCode};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use tokio::sync::Mutex;

use super::CompatError;
use crate::auth::{Jwks, SELF_SIGNED_KID};
use crate::config::ServiceConfig;
use crate::crypto::constant_time_eq;
use crate::state::AppState;

#[derive(Debug)]
pub(crate) struct User(pub String);

#[derive(Debug)]
pub(crate) struct Internal;

#[derive(Debug)]
pub(crate) enum UserOrInternal {
    User(String),
    Internal,
}

const INTERNAL_HEADER: &str = "x-internal-token";

fn internal_error() -> CompatError {
    CompatError::new(
        StatusCode::UNAUTHORIZED,
        "INVALID_INTERNAL_TOKEN",
        "Invalid or missing internal service token",
    )
}

fn invalid(message: &'static str) -> CompatError {
    CompatError::new(StatusCode::UNAUTHORIZED, "INVALID_TOKEN", message)
}

fn verification_failed() -> CompatError {
    invalid("Invalid or expired token")
}

fn request_token(headers: &HeaderMap) -> Result<&str, CompatError> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    if let Some(value) = values.next() {
        let value = value.to_str().map_err(|_| invalid("Invalid token"))?;
        if values.next().is_some() {
            return Err(invalid("Invalid token"));
        }
        if !value.is_empty() {
            let token = match value.get(..6) {
                Some(prefix)
                    if prefix.eq_ignore_ascii_case("Bearer")
                        && value[6..].starts_with(char::is_whitespace) =>
                {
                    value[6..].trim_start()
                }
                _ => value,
            };
            if token.is_empty() {
                return Err(invalid("Invalid token"));
            }
            return Ok(token);
        }
    }
    let cookie = |name: &str| {
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|line| line.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .find_map(|(k, v)| (k == name && !v.is_empty()).then_some(v))
    };
    match credential(headers, "x-app-platform") {
        Some(platform) => cookie(&format!("{platform}_access_token")),
        None => cookie("access_token"),
    }
    .ok_or_else(|| {
        CompatError::new(
            StatusCode::UNAUTHORIZED,
            "NO_TOKEN",
            "No authorization token provided",
        )
    })
}

#[derive(Default)]
struct Keys {
    keys: HashMap<String, DecodingKey>,
    updated: Option<Instant>,
    requests: Vec<Instant>,
}

pub(crate) struct PaymentsAuth {
    issuer: String,
    audience: String,
    client: reqwest::Client,
    cache: Mutex<Keys>,
}

impl PaymentsAuth {
    pub(crate) fn new(config: &ServiceConfig) -> Self {
        Self::configured(config, |name| std::env::var(name).ok())
    }

    fn configured(config: &ServiceConfig, env: impl Fn(&str) -> Option<String>) -> Self {
        let base = env("AUTH_AUTH0_DOMAIN")
            .map(|domain| format!("https://{domain}"))
            .unwrap_or_else(|| config.auth_base_url.clone());
        Self {
            issuer: format!("{}/", base.trim_end_matches('/')),
            audience: env("AUTH_AUTH0_AUDIENCE").unwrap_or_else(|| config.auth_audience.clone()),
            client: reqwest::Client::new(),
            cache: Mutex::default(),
        }
    }

    async fn key(&self, kid: &str) -> Result<DecodingKey, CompatError> {
        // Serialize refreshes so concurrent misses cannot exceed the fetch budget.
        let mut cache = self.cache.lock().await;
        if cache
            .updated
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3600))
        {
            if let Some(key) = cache.keys.get(kid) {
                return Ok(key.clone());
            }
        }
        cache
            .requests
            .retain(|t| t.elapsed() < Duration::from_secs(60));
        if cache.requests.len() >= 5 {
            return Err(verification_failed());
        }
        cache.requests.push(Instant::now());
        let jwks: Jwks = self
            .client
            .get(format!("{}.well-known/jwks.json", self.issuer))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| verification_failed())?
            .json()
            .await
            .map_err(|_| verification_failed())?;
        cache.keys = jwks
            .keys
            .into_iter()
            .filter(|j| {
                j.kty == "RSA"
                    && j.alg.as_deref().unwrap_or("RS256") == "RS256"
                    && j.key_use.as_deref().unwrap_or("sig") == "sig"
            })
            .filter_map(|j| Some((j.kid?, DecodingKey::from_rsa_components(&j.n?, &j.e?).ok()?)))
            .collect();
        cache.updated = Some(Instant::now());
        cache.keys.get(kid).cloned().ok_or_else(verification_failed)
    }

    async fn verify(&self, token: &str, secret: Option<&str>) -> Result<User, CompatError> {
        let header = decode_header(token).map_err(|_| invalid("Invalid token"))?;
        let kid = header
            .kid
            .filter(|k| !k.is_empty())
            .ok_or_else(|| invalid("Invalid token"))?;
        let (key, mut validation) = if kid == SELF_SIGNED_KID {
            if header.alg != Algorithm::HS256 {
                return Err(verification_failed());
            }
            let secret = secret
                .filter(|s| !s.is_empty())
                .ok_or_else(verification_failed)?;
            let mut validation = Validation::new(Algorithm::HS256);
            validation.required_spec_claims.clear();
            validation.validate_aud = false;
            (DecodingKey::from_secret(secret.as_bytes()), validation)
        } else {
            if header.alg != Algorithm::RS256 {
                return Err(verification_failed());
            }
            let mut validation = Validation::new(Algorithm::RS256);
            validation.set_required_spec_claims(&["aud", "iss"]);
            validation.set_audience(&[&self.audience]);
            validation.set_issuer(&[&self.issuer]);
            (self.key(&kid).await?, validation)
        };
        validation.leeway = 0;
        validation.validate_nbf = true;
        let claims = decode::<serde_json::Value>(token, &key, &validation)
            .map_err(|_| verification_failed())?
            .claims;
        claims["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(|id| User(id.to_owned()))
            .ok_or_else(|| invalid("Token missing user ID"))
    }
}

// A credential must come from a single, unambiguous header value.
fn credential<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    (values.next().is_none() && !value.is_empty()).then_some(value)
}

fn internal(headers: &HeaderMap, secret: Option<&str>) -> Result<Internal, CompatError> {
    let supplied = credential(headers, INTERNAL_HEADER).ok_or_else(internal_error)?;
    if secret.is_some_and(|expected| constant_time_eq(supplied, expected)) {
        Ok(Internal)
    } else {
        Err(internal_error())
    }
}

#[async_trait]
impl FromRequestParts<Arc<AppState>> for User {
    type Rejection = CompatError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, CompatError> {
        state
            .payments_auth
            .verify(
                request_token(&parts.headers)?,
                state.config.auth_cookie_secret.as_deref(),
            )
            .await
    }
}

#[async_trait]
impl FromRequestParts<Arc<AppState>> for Internal {
    type Rejection = CompatError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, CompatError> {
        internal(
            &parts.headers,
            state.config.payments_internal_token.as_deref(),
        )
    }
}

#[async_trait]
impl FromRequestParts<Arc<AppState>> for UserOrInternal {
    type Rejection = CompatError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, CompatError> {
        if Internal::from_request_parts(parts, state).await.is_ok() {
            Ok(Self::Internal)
        } else {
            let User(id) = User::from_request_parts(parts, state).await?;
            Ok(Self::User(id))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn extractors_keep_user_and_internal_identities_separate() {
        use axum::http::Request;
        use jsonwebtoken::{encode, EncodingKey, Header};
        use sqlx::postgres::PgPoolOptions;

        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://localhost/billing")
            .unwrap();
        let config = crate::config::ServiceConfig {
            auth_cookie_secret: Some("fixture-secret".into()),
            service_api_key: Some("unrelated-service-key".into()),
            payments_internal_token: Some("internal-secret".into()),
            ..Default::default()
        };
        let state = Arc::new(AppState::new(
            Arc::new(z_billing_store::PgStore::new(pool)),
            config,
        ));
        let header = Header {
            kid: Some("jFNXMnFjGrSoDafnLQBohoCNalWcFcTjnKEbkRzWFBHyYJFikdLMHP".into()),
            ..Default::default()
        };
        let claims = serde_json::json!({"id": "external-id", "sub": "other"});
        let signed = |key| encode(&header, &claims, &EncodingKey::from_secret(key)).unwrap();
        let request = |key| {
            Request::builder()
                .header(header::AUTHORIZATION, format!("Bearer {}", signed(key)))
                .body(())
                .unwrap()
                .into_parts()
                .0
        };
        let mut parts = request(b"fixture-secret");
        assert!(
            matches!(UserOrInternal::from_request_parts(&mut parts, &state).await, Ok(UserOrInternal::User(id)) if id == "external-id")
        );
        assert!(Internal::from_request_parts(&mut parts, &state)
            .await
            .is_err());
        parts
            .headers
            .insert(INTERNAL_HEADER, "wrong".parse().unwrap());
        assert!(
            matches!(UserOrInternal::from_request_parts(&mut parts, &state).await, Ok(UserOrInternal::User(id)) if id == "external-id")
        );
        parts
            .headers
            .insert(INTERNAL_HEADER, "internal-secret".parse().unwrap());
        assert!(matches!(
            UserOrInternal::from_request_parts(&mut parts, &state).await,
            Ok(UserOrInternal::Internal)
        ));
        parts.headers.remove(header::AUTHORIZATION);
        assert!(User::from_request_parts(&mut parts, &state).await.is_err());
        assert!(
            User::from_request_parts(&mut request(b"wrong-secret"), &state)
                .await
                .is_err()
        );
    }

    fn assert_auth_error(error: CompatError, code: &str, message: &str) {
        assert_eq!(error.0, StatusCode::UNAUTHORIZED);
        assert_eq!(error.1, code);
        assert_eq!(error.2, message);
    }

    #[test]
    fn credential_precedence() {
        let mut h = HeaderMap::new();
        assert_auth_error(
            request_token(&h).unwrap_err(),
            "NO_TOKEN",
            "No authorization token provided",
        );
        h.insert(
            header::COOKIE,
            "other=x; web_access_token=platform".parse().unwrap(),
        );
        assert!(request_token(&h).is_err());
        h.insert("x-app-platform", "web".parse().unwrap());
        assert_eq!(request_token(&h).unwrap(), "platform");
        h.remove("x-app-platform");
        h.insert(
            header::COOKIE,
            "other=x; access_token=cookie".parse().unwrap(),
        );
        for (header, expected) in [
            ("", "cookie"),
            ("raw", "raw"),
            ("bEaReR\t   token", "token"),
            ("Basic xyz", "Basic xyz"),
        ] {
            h.insert(header::AUTHORIZATION, header.parse().unwrap());
            assert_eq!(request_token(&h).unwrap(), expected);
        }
        h.append(header::AUTHORIZATION, "second".parse().unwrap());
        assert_auth_error(
            request_token(&h).unwrap_err(),
            "INVALID_TOKEN",
            "Invalid token",
        );
    }

    #[tokio::test]
    async fn verification_errors() {
        use jsonwebtoken::{encode, EncodingKey, Header};
        use serde_json::json;
        let auth = PaymentsAuth::configured(&ServiceConfig::default(), |_| None);
        let key = EncodingKey::from_secret(b"secret");
        for (kid, claims, message) in [
            (None, json!({"id":"a"}), "Invalid token"),
            (
                Some(SELF_SIGNED_KID),
                json!({"sub":"a"}),
                "Token missing user ID",
            ),
            (
                Some(SELF_SIGNED_KID),
                json!({"id":"a", "exp":1}),
                "Invalid or expired token",
            ),
            (Some("wrong"), json!({"id":"a"}), "Invalid or expired token"),
        ] {
            let header = Header {
                kid: kid.map(str::to_owned),
                ..Header::default()
            };
            let token = encode(&header, &claims, &key).unwrap();
            assert_auth_error(
                auth.verify(&token, Some("secret")).await.unwrap_err(),
                "INVALID_TOKEN",
                message,
            );
        }
        assert_auth_error(
            auth.verify("malformed", None).await.unwrap_err(),
            "INVALID_TOKEN",
            "Invalid token",
        );
        assert_auth_error(
            internal(&HeaderMap::new(), None).unwrap_err(),
            "INVALID_INTERNAL_TOKEN",
            "Invalid or missing internal service token",
        );
    }

    // Public test key from jsonwebtoken's jwt.io fixtures. The signed claims are
    // iss=https://auth.example/, aud=payments, id=fixture-user, exp=4102444800.
    const N: &str = "nzyis1ZjfNB0bBgKFMSvvkTtwlvBsaJq7S5wA-kzeVOVpVWwkWdVha4s38XM_pa_yr47av7-z3VTmvDRyAHcaT92whREFpLv9cj5lTeJSibyr_Mrm_YtjCZVWgaOYIhwrXwKLqPr_11inWsAkfIytvHWTxZYEcXLgAXFuUuaS3uF9gEiNQwzGTU1v0FqkqTBr4B8nW3HCN47XUu0t8Y0e-lf4s4OxQawWD79J9_5d3Ry0vbV3Am1FtGJiJvOwRsIfVChDpYStTcHTCMqtvWbV6L11BWkpzGXSW4Hv43qa-GSYOD2QU68Mb59oSk2OB-BtOLpJofmbGEGgvmwyCI9Mw";
    const RSA_TOKEN: &str = "eyJhbGciOiAiUlMyNTYiLCAia2lkIjogImZpeHR1cmUifQ.eyJpc3MiOiAiaHR0cHM6Ly9hdXRoLmV4YW1wbGUvIiwgImF1ZCI6ICJwYXltZW50cyIsICJpZCI6ICJmaXh0dXJlLXVzZXIiLCAiZXhwIjogNDEwMjQ0NDgwMH0.QlOGZrU96hZ5bv4ohZRSob8CwQYSHAQllA7BZy6e99S4XYjQczV09YT6k601aYKir1qEJ5Y2FGrqzXXVvRrl-KvqZ-5P29nyP8lyOvcf29ts-HT-fP45han1qS5-AmW6DpM-YHsfAqV8j2FF8AI3-5W67RvYIhNz1tqBgV5j-QSAOtlYMmFoxV0wq3APqPU-QYRKQygyMqw1OHSOfG1rLOKNyZ85PEcDjMx4PZlK-CHBSnXKF45rHvn0KBz0fs9KxJUBZHOhTXqLiue0rsy3ZEW-pn6Wj38rgcqYgEJ8Zy0LbeMULsZ0L_bYG9ryYmY5drxggSaPpyTq6_KCzWjOXw";

    #[tokio::test]
    async fn rs256_requires_configured_issuer_and_audience() {
        for (domain, aud, valid) in [
            ("auth.example", "payments", true),
            ("other.example", "payments", false),
            ("auth.example", "other", false),
        ] {
            let mut auth = PaymentsAuth::configured(&ServiceConfig::default(), |name| match name {
                "AUTH_AUTH0_DOMAIN" => Some(domain.into()),
                "AUTH_AUTH0_AUDIENCE" => Some(aud.into()),
                _ => None,
            });
            let cache = auth.cache.get_mut();
            cache.updated = Some(Instant::now());
            cache.keys.insert(
                "fixture".into(),
                DecodingKey::from_rsa_components(N, "AQAB").unwrap(),
            );
            let result = auth.verify(RSA_TOKEN, None).await;
            if valid {
                assert_eq!(result.unwrap().0, "fixture-user");
            } else {
                assert_auth_error(
                    result.unwrap_err(),
                    "INVALID_TOKEN",
                    "Invalid or expired token",
                );
            }
        }
    }

    #[tokio::test]
    async fn jwks_fetches_are_cached_and_rate_limited() {
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let config = ServiceConfig {
            auth_base_url: server.uri(),
            ..Default::default()
        };
        let auth = PaymentsAuth::configured(&config, |_| None);
        let jwks = serde_json::json!({"keys":[{"kty":"RSA", "kid":"fixture", "e":"AQAB", "n":N}]});
        Mock::given(path("/.well-known/jwks.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(jwks))
            .expect(5)
            .mount(&server)
            .await;
        assert!(auth.key("fixture").await.is_ok());
        for _ in 0..6 {
            assert!(auth.key("unknown").await.is_err());
        }
        assert!(auth.key("fixture").await.is_ok());
    }

    #[test]
    fn internal_requires_exactly_one_matching_token() {
        let mut headers = HeaderMap::new();
        assert!(internal(&headers, Some("token")).is_err());
        headers.insert(INTERNAL_HEADER, "token".parse().unwrap());
        assert!(internal(&headers, None).is_err());
        assert!(internal(&headers, Some("other")).is_err());
        assert!(internal(&headers, Some("token")).is_ok());
        headers.append(INTERNAL_HEADER, "token".parse().unwrap());
        assert!(internal(&headers, Some("token")).is_err());
        headers.insert(INTERNAL_HEADER, "".parse().unwrap());
        assert!(internal(&headers, Some("")).is_err());
    }
}
