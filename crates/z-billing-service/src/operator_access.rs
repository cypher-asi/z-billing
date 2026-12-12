//! Operator permission: who may use the operator console.
//!
//! An operator is a caller with a verified, active zero sign in session whose
//! identity is listed in the `OPERATOR_IDENTITY_IDS` setting
//! (`crate::settings`). The grant lives only in the server's code: token
//! claims (`scope`, `capabilities`), account plan and anything the browser
//! sends never grant it.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use axum::extract::FromRequestParts;
use axum::http::{header, request::Parts, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use uuid::Uuid;

use crate::state::AppState;
use crate::zero_sign_in::VerifyError;

/// The zero sign in identities granted operator access in this environment.
///
/// Empty means nobody is an operator.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OperatorGrants {
    identities: HashSet<Uuid>,
}

/// An `OPERATOR_IDENTITY_IDS` entry that is not a UUID.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("operator identity {0:?} is not a UUID")]
pub struct InvalidOperatorId(pub String);

impl OperatorGrants {
    /// Parse a comma-separated list of identity UUIDs. Blank entries are skipped.
    pub fn parse(raw: &str) -> Result<Self, InvalidOperatorId> {
        let identities = raw
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(|entry| Uuid::parse_str(entry).map_err(|_| InvalidOperatorId(entry.to_owned())))
            .collect::<Result<_, _>>()?;
        Ok(Self { identities })
    }

    /// Grants from the `OPERATOR_IDENTITY_IDS` value. Unset grants nobody; an
    /// invalid entry is logged and grants nobody, so a typo never widens access.
    #[must_use]
    pub fn from_env_value(raw: Option<&str>) -> Self {
        let Some(raw) = raw else {
            return Self::default();
        };
        Self::parse(raw).unwrap_or_else(|error| {
            tracing::error!(%error, "OPERATOR_IDENTITY_IDS is invalid; no operator is authorized");
            Self::default()
        })
    }

    /// Grants from the `OPERATOR_IDENTITY_IDS` setting (`crate::settings`).
    /// An invalid entry is logged and grants nobody, so a typo never widens
    /// access.
    #[must_use]
    pub fn from_ids(ids: &[&str]) -> Self {
        Self::from_env_value(Some(&ids.join(",")))
    }

    /// Whether `identity_id` holds the operator grant.
    #[must_use]
    pub fn allows(&self, identity_id: Uuid) -> bool {
        self.identities.contains(&identity_id)
    }
}

/// A caller verified through zero sign in and granted operator access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Operator {
    /// The operator's zero sign in identity.
    pub identity_id: Uuid,
    /// When the presented token expires (Unix seconds).
    pub expires_at: u64,
}

/// Why a request is not from an operator. Renders the session-check answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperatorRejection {
    /// No valid, active zero sign in session (HTTP 401).
    NotSignedIn,
    /// Signed in, but the identity holds no operator grant (HTTP 403).
    NotAnOperator,
    /// zero sign in could not be checked right now (HTTP 503).
    Unavailable,
}

impl From<VerifyError> for OperatorRejection {
    fn from(error: VerifyError) -> Self {
        match error {
            VerifyError::NotSignedIn => Self::NotSignedIn,
            VerifyError::Unavailable => Self::Unavailable,
        }
    }
}

impl IntoResponse for OperatorRejection {
    fn into_response(self) -> Response {
        let (status, body) = match self {
            Self::NotSignedIn => (
                StatusCode::UNAUTHORIZED,
                serde_json::json!({
                    "error": "not_signed_in",
                    "identityVerified": false,
                    "operatorAuthorized": false,
                }),
            ),
            Self::NotAnOperator => (
                StatusCode::FORBIDDEN,
                serde_json::json!({
                    "error": "not_an_operator",
                    "identityVerified": true,
                    "operatorAuthorized": false,
                }),
            ),
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                serde_json::json!({
                    "error": "sign_in_unavailable",
                    "identityVerified": false,
                    "operatorAuthorized": false,
                }),
            ),
        };
        no_store((status, Json(body)).into_response())
    }
}

/// Mark a response as private and uncacheable.
pub(crate) fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[async_trait]
impl FromRequestParts<Arc<AppState>> for Operator {
    type Rejection = OperatorRejection;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, OperatorRejection> {
        let token = request_token(&parts.headers).ok_or(OperatorRejection::NotSignedIn)?;
        let signed_in = state.zero_sign_in.verify(token, unix_now()).await?;
        if !state.config.operator_grants.allows(signed_in.identity_id) {
            tracing::info!(identity_id = %signed_in.identity_id, "signed in without an operator grant");
            return Err(OperatorRejection::NotAnOperator);
        }
        Ok(Self {
            identity_id: signed_in.identity_id,
            expires_at: signed_in.expires_at,
        })
    }
}

/// The access token from exactly one `Authorization: Bearer` header, or else
/// from exactly one non-empty `access_token` cookie. Anything ambiguous is none.
pub(crate) fn request_token(headers: &HeaderMap) -> Option<&str> {
    let mut authorization = headers.get_all(header::AUTHORIZATION).iter();
    if let Some(value) = authorization.next() {
        if authorization.next().is_some() {
            return None;
        }
        let value = value.to_str().ok()?;
        let (scheme, token) = value.split_once(' ')?;
        let token = token.trim();
        return (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token);
    }
    let mut cookies = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(name, _)| *name == "access_token")
        .map(|(_, value)| value);
    match (cookies.next(), cookies.next()) {
        (Some(token), None) if !token.is_empty() => Some(token),
        _ => None,
    }
}

pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "33333333-3333-4333-8333-333333333333";
    const B: &str = "44444444-4444-4444-8444-444444444444";

    #[test]
    fn grants_parse_a_comma_separated_uuid_list() {
        let grants = OperatorGrants::parse(&format!(" {A}, ,{B} ")).unwrap();
        assert!(grants.allows(A.parse().unwrap()));
        assert!(grants.allows(B.parse().unwrap()));
        assert!(!grants.allows(Uuid::nil()));
    }

    #[test]
    fn missing_or_invalid_grants_authorize_nobody() {
        let a: Uuid = A.parse().unwrap();
        for raw in [
            None,
            Some(""),
            Some(&format!("{A},not-a-uuid") as &str),
            Some("auth0|x"),
        ] {
            assert!(!OperatorGrants::from_env_value(raw).allows(a), "{raw:?}");
        }
        assert_eq!(
            OperatorGrants::parse("x"),
            Err(InvalidOperatorId("x".into()))
        );
    }

    type Pairs<'a> = &'a [(header::HeaderName, &'a str)];

    fn headers(pairs: Pairs<'_>) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(name.clone(), value.parse().unwrap());
        }
        map
    }

    #[test]
    fn token_comes_from_one_bearer_header_or_one_cookie() {
        use header::{AUTHORIZATION as AUTH, COOKIE};
        let cases: &[(Pairs<'_>, Option<&str>)] = &[
            (&[], None),
            (&[(AUTH, "Bearer abc")], Some("abc")),
            (&[(AUTH, "bearer abc")], Some("abc")),
            (&[(AUTH, "Basic abc")], None),
            (&[(AUTH, "Bearer ")], None),
            (&[(AUTH, "abc")], None),
            (&[(AUTH, "Bearer a"), (AUTH, "Bearer b")], None),
            (
                &[(AUTH, "Bearer abc"), (COOKIE, "access_token=c")],
                Some("abc"),
            ),
            (&[(AUTH, "Basic abc"), (COOKIE, "access_token=c")], None),
            (&[(COOKIE, "other=1; access_token=c")], Some("c")),
            (&[(COOKIE, "access_token=")], None),
            (&[(COOKIE, "web_access_token=c")], None),
            (&[(COOKIE, "access_token=a; access_token=b")], None),
            (
                &[(COOKIE, "access_token=a"), (COOKIE, "access_token=b")],
                None,
            ),
        ];
        for (pairs, expected) in cases {
            assert_eq!(request_token(&headers(pairs)), *expected, "{pairs:?}");
        }
    }
}
