//! Service access: which services may call zpay's service endpoints.
//!
//! A service gets in with a zauth (zero sign in) access token for zpay's
//! audience, checked like an operator console token
//! ([`crate::zero_sign_in::ZeroSignIn::verify_service`]; zauth's positive
//! introspection answer is remembered for up to 60 seconds), whose identity
//! is an allowed service caller in [`crate::settings`]. There is no shared
//! secret: an `X-API-Key` header grants nothing. See docs/configuration.md.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::FromRequestParts;
use axum::http::{header, request::Parts, HeaderMap};
use uuid::Uuid;

use crate::error::ApiError;
use crate::operator_access::unix_now;
use crate::state::AppState;
use crate::zero_sign_in::VerifyError;

/// A service allowed to call zpay, as written in [`crate::settings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceCaller {
    /// The service's name, used in logs and as the usage source.
    pub name: &'static str,
    /// The service's zauth identity UUID (the token `sub`). `None` is a
    /// placeholder: the service is not let in.
    pub identity_id: Option<&'static str>,
}

/// The zauth identities allowed to call the service endpoints, by name.
///
/// Empty means no service is let in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceCallers {
    names: HashMap<Uuid, String>,
}

/// A service caller whose identity is not a UUID.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("service caller {name} has identity {identity:?}, which is not a UUID")]
pub struct InvalidServiceCaller {
    /// The caller's name.
    pub name: &'static str,
    /// The value that did not parse.
    pub identity: &'static str,
}

impl ServiceCallers {
    /// Parse the callers. Callers without an identity (placeholders) are
    /// skipped; an identity that is not a UUID is an error.
    pub fn parse(callers: &[ServiceCaller]) -> Result<Self, InvalidServiceCaller> {
        let mut names = HashMap::new();
        for caller in callers {
            let Some(identity) = caller.identity_id else {
                continue;
            };
            let id = Uuid::parse_str(identity).map_err(|_| InvalidServiceCaller {
                name: caller.name,
                identity,
            })?;
            names.insert(id, caller.name.to_owned());
        }
        Ok(Self { names })
    }

    /// The callers from the settings. An invalid entry is logged and lets
    /// nobody in, so a typo never widens access.
    #[must_use]
    pub fn from_settings(callers: &[ServiceCaller]) -> Self {
        Self::parse(callers).unwrap_or_else(|error| {
            tracing::error!(%error, "service callers are invalid; no service is let in");
            Self::default()
        })
    }

    /// The name of the service whose identity is `identity_id`, if allowed.
    #[must_use]
    pub fn name_of(&self, identity_id: Uuid) -> Option<&str> {
        self.names.get(&identity_id).map(String::as_str)
    }

    /// Whether no service is let in.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// A request from an allowed service, verified through zauth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceAuth {
    /// The service's name from the settings (never from a request header).
    pub service_name: String,
    /// The service's zauth identity.
    pub identity_id: Uuid,
}

#[async_trait]
impl FromRequestParts<Arc<AppState>> for ServiceAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, ApiError> {
        let token = bearer_token(&parts.headers).ok_or(ApiError::Unauthorized)?;
        let callers = &state.config.service_callers;
        let signed_in = state
            .zero_sign_in
            .verify_service(token, unix_now(), |identity_id| {
                callers.name_of(identity_id).is_some()
            })
            .await
            .map_err(|error| match error {
                VerifyError::NotSignedIn => ApiError::Unauthorized,
                VerifyError::Unavailable => {
                    ApiError::Unavailable("zero sign in could not be checked".into())
                }
            })?;
        let Some(name) = callers.name_of(signed_in.identity_id) else {
            tracing::warn!(identity_id = %signed_in.identity_id, "zauth token from an identity that is not an allowed service caller");
            return Err(ApiError::Forbidden);
        };
        Ok(Self {
            service_name: name.to_owned(),
            identity_id: signed_in.identity_id,
        })
    }
}

/// The token from exactly one `Authorization: Bearer` header. Services never
/// authenticate with a cookie.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let (scheme, token) = value.to_str().ok()?.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GATEWAY: &str = "66666666-6666-4666-8666-666666666666";

    fn caller(identity_id: Option<&'static str>) -> ServiceCaller {
        ServiceCaller {
            name: "aura-gateway",
            identity_id,
        }
    }

    #[test]
    fn listed_identity_is_named_and_others_are_not() {
        let callers = ServiceCallers::parse(&[caller(Some(GATEWAY))]).unwrap();
        assert_eq!(
            callers.name_of(GATEWAY.parse().unwrap()),
            Some("aura-gateway")
        );
        assert_eq!(callers.name_of(Uuid::nil()), None);
    }

    #[test]
    fn placeholder_and_invalid_callers_let_nobody_in() {
        assert!(ServiceCallers::from_settings(&[]).is_empty());
        assert!(ServiceCallers::from_settings(&[caller(None)]).is_empty());
        let typo = [caller(Some(GATEWAY)), caller(Some("aura-gateway"))];
        assert_eq!(
            ServiceCallers::parse(&typo),
            Err(InvalidServiceCaller {
                name: "aura-gateway",
                identity: "aura-gateway"
            })
        );
        assert!(ServiceCallers::from_settings(&typo).is_empty());
    }

    type Headers<'a> = &'a [(header::HeaderName, &'a str)];

    #[test]
    fn token_comes_from_exactly_one_bearer_header() {
        let cases: &[(Headers<'_>, Option<&str>)] = &[
            (&[], None),
            (&[(header::AUTHORIZATION, "Bearer abc")], Some("abc")),
            (&[(header::AUTHORIZATION, "bearer abc")], Some("abc")),
            (&[(header::AUTHORIZATION, "Basic abc")], None),
            (&[(header::AUTHORIZATION, "Bearer ")], None),
            (
                &[
                    (header::AUTHORIZATION, "Bearer a"),
                    (header::AUTHORIZATION, "Bearer b"),
                ],
                None,
            ),
            (&[(header::COOKIE, "access_token=abc")], None),
        ];
        for (pairs, expected) in cases {
            let mut headers = HeaderMap::new();
            for (name, value) in *pairs {
                headers.append(name.clone(), value.parse().unwrap());
            }
            assert_eq!(bearer_token(&headers), *expected, "{pairs:?}");
        }
    }

    #[test]
    fn an_api_key_header_is_not_a_token() {
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", "secret".parse().unwrap());
        headers.insert("x-service-name", "aura-gateway".parse().unwrap());
        assert_eq!(bearer_token(&headers), None);
    }
}
