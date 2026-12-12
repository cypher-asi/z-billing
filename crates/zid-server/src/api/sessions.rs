use axum::{extract::State, http::StatusCode, response::Json};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;
use zid_sessions::SessionManager;

use crate::{
    error::{ApiError, MapServiceErr},
    extractors::{AuthenticatedUser, IntrospectionCaller},
    state::AppState,
};

use super::helpers::format_timestamp_rfc3339;

// ============================================================================
// Request/Response Types
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct RefreshSessionRequest {
    pub refresh_token: String,
    pub session_id: Uuid,
    pub machine_id: Uuid,
}

#[derive(Debug, Serialize)]
pub struct RefreshSessionResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: String,
}

#[derive(Debug, Deserialize)]
pub struct RevokeSessionRequest {
    pub session_id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct IntrospectTokenRequest {
    pub token: String,
    /// Operation type for fine-grained authorization
    pub operation_type: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct IntrospectTokenResponse {
    pub active: bool,
    pub identity_id: Option<Uuid>,
    pub machine_id: Option<Uuid>,
    pub namespace_id: Option<Uuid>,
    pub capabilities: Option<Vec<String>>,
    pub scope: Option<Vec<String>>,
    pub revocation_epoch: Option<u64>,
    pub exp: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct JwksResponse {
    pub keys: Vec<JwkKey>,
}

#[derive(Debug, Serialize)]
pub struct JwkKey {
    pub kty: String,
    pub kid: String,
    pub alg: String,
    #[serde(rename = "use")]
    pub key_use: String,
    pub crv: String,
    pub x: String,
}

// ============================================================================
// Handlers
// ============================================================================

/// POST /v1/auth/refresh
pub async fn refresh_session(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RefreshSessionRequest>,
) -> Result<Json<RefreshSessionResponse>, ApiError> {
    // Refresh the session
    let result = state
        .session_service
        .refresh_session(req.refresh_token, req.session_id, req.machine_id)
        .await
        .map_svc_err()?;

    let expires_at_ts = chrono::Utc::now().timestamp() as u64 + result.expires_in;

    Ok(Json(RefreshSessionResponse {
        access_token: result.access_token,
        refresh_token: result.refresh_token,
        expires_at: format_timestamp_rfc3339(expires_at_ts)?,
    }))
}

/// POST /v1/session/revoke
pub async fn revoke_session(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Json(req): Json<RevokeSessionRequest>,
) -> Result<StatusCode, ApiError> {
    let identity_id = auth.claims.identity_id()?;

    let session = state
        .session_service
        .get_session(req.session_id)
        .await
        .map_svc_err()?;

    if session.identity_id != identity_id {
        return Err(ApiError::Forbidden(
            "Session does not belong to authenticated identity".to_string(),
        ));
    }

    // Revoke the session
    state
        .session_service
        .revoke_session(req.session_id)
        .await
        .map_svc_err()?;

    Ok(StatusCode::NO_CONTENT)
}

/// POST /v1/session/revoke-all
pub async fn revoke_all_sessions(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
) -> Result<StatusCode, ApiError> {
    let identity_id = auth.claims.identity_id()?;

    // Revoke all sessions for the identity
    state
        .session_service
        .revoke_all_sessions(identity_id)
        .await
        .map_svc_err()?;

    Ok(StatusCode::NO_CONTENT)
}

/// POST /v1/auth/introspect
///
/// Ownership is checked whether or not the token is still active: only its
/// owner sees its details. Another identity's active token is refused; its
/// expired or revoked token is answered like an unreadable one.
///
/// Both the caller's token and the token asked about may be a registered
/// OAuth client's (a `z-billing` token from `/v1/oauth/token`) or a
/// registered service's (aura-gateway's `z-billing` token from
/// `/v1/auth/login/machine` with `audience`): that is how zpay checks the
/// operator's or the service's zauth session is still active. Registered
/// services are not counted against the per-identity request limit here.
pub async fn introspect_token(
    State(state): State<Arc<AppState>>,
    auth: IntrospectionCaller,
    Json(req): Json<IntrospectTokenRequest>,
) -> Result<Json<IntrospectTokenResponse>, ApiError> {
    let requester_identity_id = auth.claims.identity_id()?;
    let Ok(result) = state
        .session_service
        .introspect_token_any_audience(req.token.clone())
        .await
    else {
        // Invalid or expired beyond reading: nothing to tell.
        return Ok(Json(IntrospectTokenResponse::unknown()));
    };
    if result.identity_id != requester_identity_id {
        if !result.active {
            // Someone else's dead token is answered like an unreadable one.
            return Ok(Json(IntrospectTokenResponse::unknown()));
        }
        return Err(ApiError::Forbidden(
            "Token does not belong to authenticated identity".to_string(),
        ));
    }
    // A token without the capability an operation needs is reported
    // inactive for that operation.
    let permitted = req
        .operation_type
        .as_deref()
        .and_then(required_capability)
        .is_none_or(|cap| result.capabilities.iter().any(|c| c == cap));
    Ok(Json(IntrospectTokenResponse {
        active: result.active && permitted,
        identity_id: Some(result.identity_id),
        machine_id: Some(result.machine_id),
        namespace_id: Some(result.namespace_id),
        capabilities: Some(result.capabilities),
        scope: Some(result.scopes),
        revocation_epoch: Some(result.revocation_epoch),
        exp: Some(result.expires_at),
    }))
}

/// The capability an operation type requires, if any.
fn required_capability(operation_type: &str) -> Option<&'static str> {
    match operation_type {
        "vault:read" | "vault:write" => Some("VAULT_OPERATIONS"),
        "sign" => Some("SIGN"),
        "encrypt" => Some("ENCRYPT"),
        "svk_unwrap" => Some("SVK_UNWRAP"),
        "mls_messaging" => Some("MLS_MESSAGING"),
        _ => None,
    }
}

impl IntrospectTokenResponse {
    /// The answer for a token that cannot be read at all.
    fn unknown() -> Self {
        Self {
            active: false,
            identity_id: None,
            machine_id: None,
            namespace_id: None,
            capabilities: None,
            scope: None,
            revocation_epoch: None,
            exp: None,
        }
    }
}

/// GET /.well-known/jwks.json
pub async fn jwks_endpoint(
    State(state): State<Arc<AppState>>,
) -> Result<Json<JwksResponse>, ApiError> {
    // Get JWKS from session service
    let jwks = state.session_service.get_jwks().await.map_svc_err()?;

    // Convert to response format
    let keys = jwks
        .keys
        .into_iter()
        .map(|key| JwkKey {
            kty: key.kty,
            kid: key.kid.unwrap_or_default(),
            alg: key.alg.unwrap_or_else(|| "EdDSA".to_string()),
            key_use: key.use_.unwrap_or_else(|| "sig".to_string()),
            crv: key.crv,
            x: key.x,
        })
        .collect();

    Ok(Json(JwksResponse { keys }))
}
