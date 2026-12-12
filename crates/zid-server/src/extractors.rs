use axum::{
    async_trait,
    extract::{FromRequest, FromRequestParts, Request},
    http::request::Parts,
};
use serde::de::DeserializeOwned;
use std::sync::Arc;
use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_sessions::SessionManager;

use crate::{error::ApiError, state::AppState};

/// JSON body extractor whose parse errors never repeat the body back.
///
/// Serde messages quote the offending value (`invalid type: string "..."`),
/// so a secret sent in a mistyped field would reach the response and the
/// logs. The client gets only "Invalid JSON" with line and column; the log
/// gets the error category and position.
pub struct JsonWithErrors<T>(pub T);

#[async_trait]
impl<S, T> FromRequest<S> for JsonWithErrors<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = axum::body::Bytes::from_request(req, state)
            .await
            .map_err(|e| ApiError::InvalidRequest(format!("Failed to read body: {}", e)))?;

        let value: T = serde_json::from_slice(&bytes).map_err(|e| json_parse_error(&e))?;

        Ok(JsonWithErrors(value))
    }
}

/// Logs and reports a body parse failure without its message, which may
/// quote the input: only the category and position leave this function.
fn json_parse_error(error: &serde_json::Error) -> ApiError {
    let (line, column) = (error.line(), error.column());
    tracing::warn!(category = ?error.classify(), line, column, "JSON parse error");
    ApiError::InvalidRequest(format!("Invalid JSON at line {line}, column {column}"))
}

/// JWT claims extracted from Authorization header
///
/// These claims are extracted from properly verified JWT tokens
/// and can be used for authorization decisions in API handlers.
#[derive(Debug, Clone)]
pub struct JwtClaims {
    pub sub: String,
    /// The machine the session was issued to. It identifies the acting
    /// device for policy checks; it is never an authority over other
    /// machines (authorization goes by the identity in `sub`).
    pub machine_id: Uuid,
    /// The session the token belongs to; its start is the user's last
    /// sign-in (refreshing a token does not move it).
    pub session_id: Uuid,
}

impl JwtClaims {
    /// Parse identity ID from token claims
    pub fn identity_id(&self) -> Result<Uuid, ApiError> {
        Uuid::parse_str(&self.sub)
            .map_err(|_| ApiError::InvalidRequest("Invalid identity_id in token".to_string()))
    }
}

/// Extractor for authenticated requests
///
/// This extractor properly verifies JWT signatures using the session service
/// and validates revocation epochs to ensure tokens are still valid.
pub struct AuthenticatedUser {
    pub claims: JwtClaims,
}

#[async_trait]
impl FromRequestParts<Arc<AppState>> for AuthenticatedUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let token = bearer_token(parts)?;
        // CRITICAL: Use session service to properly verify JWT signature.
        // Only the server's own audience: tokens issued to registered OAuth
        // clients (e.g. `z-billing`) are refused here.
        let introspection = state
            .session_service
            .introspect_token(token.to_string(), None)
            .await;
        authenticated(state, introspection, IdentityLimit::Always).await
    }
}

/// Like [`AuthenticatedUser`], but also accepts a token issued to a
/// registered OAuth client (audience such as `z-billing`). Only for
/// `/v1/auth/introspect`, so such a client can ask whether its own token's
/// session is still active; every other route takes [`AuthenticatedUser`]
/// and refuses client tokens.
pub struct IntrospectionCaller {
    pub claims: JwtClaims,
}

#[async_trait]
impl FromRequestParts<Arc<AppState>> for IntrospectionCaller {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let token = bearer_token(parts)?;
        let introspection = state
            .session_service
            .introspect_token_any_audience(token.to_string())
            .await;
        // zpay introspects a service's token on every billing call, far
        // past the per-identity limit; registered services are exempt here.
        let user = authenticated(state, introspection, IdentityLimit::ExceptServices).await?;
        Ok(IntrospectionCaller {
            claims: user.claims,
        })
    }
}

/// The token of `Authorization: Bearer <token>`.
fn bearer_token(parts: &Parts) -> Result<&str, ApiError> {
    parts
        .headers
        .get("Authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .ok_or(ApiError::Unauthorized)
}

/// Whether a request counts against its identity's request limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdentityLimit {
    /// Every identity's requests count.
    Always,
    /// Registered service clients (`SERVICE_CLIENTS`) are not counted.
    ExceptServices,
}

/// The caller of an introspected bearer token, if it is active.
async fn authenticated(
    state: &AppState,
    introspection: zid_sessions::Result<zid_sessions::TokenIntrospection>,
    limit: IdentityLimit,
) -> Result<AuthenticatedUser, ApiError> {
    let introspection = introspection.map_err(|e| {
        tracing::warn!("Token introspection failed: {}", e);
        ApiError::Unauthorized
    })?;

    // Check if token is active
    if !introspection.active {
        tracing::warn!("Token is not active");
        return Err(ApiError::Unauthorized);
    }

    // Convert introspection to claims format
    // Note: Revocation epoch validation already performed in introspect_token
    let claims = JwtClaims {
        sub: introspection.identity_id.to_string(),
        machine_id: introspection.machine_id,
        session_id: introspection.session_id,
    };

    let exempt = limit == IdentityLimit::ExceptServices
        && state
            .config
            .service_clients
            .for_identity(introspection.identity_id)
            .is_some();
    if !exempt {
        check_identity_limit(state, introspection.identity_id).await?;
    }
    Ok(AuthenticatedUser { claims })
}

/// Count the request against the identity's global request limit (one
/// count shared by every instance); 429 with `X-RateLimit-*` when used up.
async fn check_identity_limit(state: &AppState, identity_id: Uuid) -> Result<(), ApiError> {
    if state
        .policy_engine
        .check_identity_rate_limit(identity_id)
        .await
        .is_some()
    {
        return Ok(());
    }
    let config = state.policy_engine.config();
    let now = zid_crypto::current_timestamp();
    tracing::warn!(%identity_id, "Identity request limit exceeded");
    Err(ApiError::RequestLimitExceeded {
        limit: config.identity_max_requests,
        reset_at: now + config.identity_window_seconds,
        retry_after_secs: config.identity_window_seconds,
    })
}

/// Extractor for admin routes: a valid session token whose identity is on
/// the `ADMIN_IDENTITY_IDS` allowlist, is self-sovereign (so no managed
/// identity, whose keys the service holds, can be an admin) and signed in
/// within `ADMIN_MAX_AUTH_AGE_SECS`. Anything else is 403 (401 without a
/// valid token). With an empty allowlist every admin route is refused.
pub struct AdminUser {
    pub identity_id: Uuid,
}

#[async_trait]
impl FromRequestParts<Arc<AppState>> for AdminUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let user = AuthenticatedUser::from_request_parts(parts, state).await?;
        let identity_id = user.claims.identity_id()?;
        let admin = &state.config.deployment.admin;
        let refused = |why: &str| {
            tracing::warn!(%identity_id, why, "Admin request refused");
            ApiError::Forbidden("Admin access required".to_string())
        };
        if !admin.is_admin(identity_id) {
            return Err(refused("not on the admin allowlist"));
        }
        let identity = state
            .identity_service
            .get_identity(identity_id)
            .await
            .map_err(|_| refused("identity not found"))?;
        if !identity.tier.is_self_sovereign() {
            return Err(refused("identity is not self-sovereign"));
        }
        let session = state
            .session_service
            .get_session(user.claims.session_id)
            .await
            .map_err(|_| refused("session not found"))?;
        let age = zid_crypto::current_timestamp().saturating_sub(session.created_at);
        if age > admin.max_auth_age_secs {
            return Err(refused("sign-in older than ADMIN_MAX_AUTH_AGE_SECS"));
        }
        Ok(AdminUser { identity_id })
    }
}

/// Extractor for integration endpoints: `Authorization: Bearer zid_sk_...`,
/// an API key of a registered, unrevoked integration service.
pub struct IntegrationClient {
    pub service: zid_integrations::IntegrationService,
    /// The presented key, kept so a long-lived stream can recheck it.
    pub(crate) api_key: String,
}

#[async_trait]
impl FromRequestParts<Arc<AppState>> for IntegrationClient {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        if !state.config.deployment.integrations_enabled {
            return Err(ApiError::NotFound(
                "Integrations are disabled on this deployment (INTEGRATIONS_ENABLED=false)"
                    .to_string(),
            ));
        }
        let api_key = parts
            .headers
            .get("Authorization")
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.strip_prefix("Bearer "))
            .ok_or(ApiError::Unauthorized)?
            .to_string();
        let service = state
            .integrations_service
            .authenticate_api_key(&api_key)
            .await
            .map_err(|e| {
                tracing::warn!(error = %e, "Integration API key refused");
                ApiError::Unauthorized
            })?;
        Ok(IntegrationClient { service, api_key })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::{body::Body, http::StatusCode, response::IntoResponse};

    use super::*;

    const SECRET: &str = "sk_live_TOPSECRET_hunter2";

    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code)] // Only the parse outcome matters here.
    struct Payload {
        count: u64,
        kind: Kind,
    }

    #[derive(Debug, serde::Deserialize)]
    enum Kind {
        Plain,
    }

    /// Log lines written while the test's subscriber is the default.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Status, message and log text produced by parsing `body`.
    async fn reject(body: String) -> (StatusCode, String, String) {
        let logs = Captured::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        let request = Request::builder().body(Body::from(body)).unwrap();
        let Err(error) = JsonWithErrors::<Payload>::from_request(request, &()).await else {
            panic!("malformed body was accepted");
        };
        let response = error.into_response();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let message = json["error"]["message"].as_str().unwrap().to_string();
        let logged = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        (status, message, logged)
    }

    /// A secret in a mistyped field, an unknown enum variant or broken
    /// syntax is neither answered back nor logged; position still is.
    #[tokio::test]
    async fn parse_errors_do_not_echo_the_body() {
        let cases = [
            (
                format!(r#"{{"count": "{SECRET}", "kind": "Plain"}}"#),
                "Data",
            ),
            (format!(r#"{{"count": 1, "kind": "{SECRET}"}}"#), "Data"),
            (format!(r#"{{"count": 1, "kind": {SECRET}}}"#), "Syntax"),
            (format!(r#"{{"count": "{SECRET}"#), "Eof"),
        ];
        for (body, category) in cases {
            let (status, message, logged) = reject(body.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert!(
                message.starts_with("Invalid JSON at line 1, column "),
                "{message}"
            );
            assert!(!message.contains("TOPSECRET"), "{message}");
            assert!(!logged.contains("TOPSECRET"), "{logged}");
            assert!(logged.contains(&format!("category={category}")), "{logged}");
        }
    }
}
