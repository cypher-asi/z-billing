//! Request authentication for payment compatibility routes.

use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::FromRequestParts;
use axum::http::{header, request::Parts, HeaderMap, StatusCode};

use super::CompatError;
use crate::{auth::validate_jwt, crypto::constant_time_eq, state::AppState};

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

fn unauthorized() -> CompatError {
    CompatError::new(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized")
}

// A credential must come from a single, unambiguous header value.
fn credential<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    (values.next().is_none() && !value.is_empty()).then_some(value)
}

fn internal(headers: &HeaderMap, secret: Option<&str>) -> Result<Internal, CompatError> {
    let supplied = credential(headers, INTERNAL_HEADER).ok_or_else(unauthorized)?;
    if secret.is_some_and(|expected| constant_time_eq(supplied, expected)) {
        Ok(Internal)
    } else {
        Err(unauthorized())
    }
}

#[async_trait]
impl FromRequestParts<Arc<AppState>> for User {
    type Rejection = CompatError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, CompatError> {
        let token = credential(&parts.headers, header::AUTHORIZATION.as_str())
            .and_then(|value| value.strip_prefix("Bearer "))
            .filter(|value| !value.is_empty())
            .ok_or_else(unauthorized)?;
        let claims = validate_jwt(token, state)
            .await
            .map_err(|_| unauthorized())?;
        claims
            .id
            .as_deref()
            .filter(|id| !id.is_empty())
            .map(|id| User(id.to_owned()))
            .ok_or_else(unauthorized)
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
        if parts.headers.contains_key(INTERNAL_HEADER) {
            Internal::from_request_parts(parts, state).await?;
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
        assert!(UserOrInternal::from_request_parts(&mut parts, &state)
            .await
            .is_err());
        parts.headers.remove(header::AUTHORIZATION);
        parts
            .headers
            .insert(INTERNAL_HEADER, "internal-secret".parse().unwrap());
        assert!(matches!(
            UserOrInternal::from_request_parts(&mut parts, &state).await,
            Ok(UserOrInternal::Internal)
        ));
        assert!(User::from_request_parts(&mut parts, &state).await.is_err());
        assert!(
            User::from_request_parts(&mut request(b"wrong-secret"), &state)
                .await
                .is_err()
        );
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
