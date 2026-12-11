//! zauth as an OAuth 2.0 authorization server for registered zero.tech
//! apps (RFC 6749 authorization code grant with RFC 7636 PKCE S256).
//!
//! The flow, for zpay's operator console:
//! 1. zpay redirects the browser to zauth's web page `/oauth/authorize`.
//! 2. The page asks `GET /v1/oauth/authorize/check`. An unknown client or a
//!    redirect URI that is not exactly registered is answered without any
//!    URI, and the page shows an error: nothing is ever redirected there.
//! 3. A signed-in user's page posts the same parameters to
//!    `POST /v1/oauth/authorize` with its zauth access token. zauth stores a
//!    code bound to the client, redirect URI, PKCE challenge and that
//!    session, and answers the exact redirect URI with `code` and `state`.
//!    Cancelling sends the user to the redirect URI with
//!    `error=access_denied` and `state`.
//! 4. zpay's server posts the code and its PKCE verifier to
//!    `POST /v1/oauth/token` and gets a token for the client's audience.
//!
//! No CORS: step 4 is server to server and steps 2 and 3 are same-origin
//! calls from zauth's own page. No cookie is set anywhere.

mod params;
mod token;

use std::sync::Arc;

use axum::{
    extract::{RawQuery, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use zid_sessions::{NewAuthorizationCode, SessionError};

use crate::{
    error::ApiError,
    extractors::{AuthenticatedUser, JsonWithErrors},
    state::AppState,
};

pub use params::AuthorizeParams;
use params::{check_authorize, parse_params, Checked};
pub use token::token;

/// `GET /v1/oauth/authorize/check`: whether the authorize page may go on.
///
/// 200 `{client_id, client_name, deny_url}`; 400 `{error,
/// error_description}` plus `error_url` only when the client and its exact
/// redirect URI are known.
pub async fn authorize_check(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> Response {
    let params = match parse_params(query.as_deref().unwrap_or_default()) {
        Ok(map) => AuthorizeParams::from_map(map),
        Err(problem) => return oauth_json(StatusCode::BAD_REQUEST, fatal_body(problem)),
    };
    match check_authorize(&state.config.oauth_clients, &params) {
        Checked::Fatal(fatal) => oauth_json(StatusCode::BAD_REQUEST, fatal_body(fatal.0)),
        Checked::Redirectable(client, problem) => oauth_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": problem.error,
                "error_description": problem.description,
                "error_url": client.error_url(problem.error, problem.description),
            }),
        ),
        Checked::Valid(valid) => oauth_json(
            StatusCode::OK,
            json!({
                "client_id": valid.client.client.client_id,
                "client_name": valid.client.client.name,
                "deny_url": valid
                    .client
                    .error_url("access_denied", "The user cancelled the sign-in"),
            }),
        ),
    }
}

/// `POST /v1/oauth/authorize`: the signed-in user approves; answers
/// `{redirect_to}`, the exact redirect URI with `code` and `state`.
pub async fn authorize_approve(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    JsonWithErrors(params): JsonWithErrors<AuthorizeParams>,
) -> Result<Response, ApiError> {
    let valid = match check_authorize(&state.config.oauth_clients, &params) {
        Checked::Fatal(fatal) => {
            return Ok(oauth_json(StatusCode::BAD_REQUEST, fatal_body(fatal.0)))
        }
        Checked::Redirectable(_, problem) => {
            return Ok(oauth_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": problem.error, "error_description": problem.description }),
            ))
        }
        Checked::Valid(valid) => valid,
    };
    let request = NewAuthorizationCode {
        client_id: valid.client.client.client_id.clone(),
        redirect_uri: valid.client.redirect_uri.clone(),
        code_challenge: valid.code_challenge.clone(),
        audience: valid.client.client.audience.clone(),
        session_id: auth.claims.session_id,
    };
    let code = state
        .session_service
        .create_authorization_code(request)
        .await
        .map_err(approval_error)?;
    tracing::info!(
        client_id = %valid.client.client.client_id,
        session_id = %auth.claims.session_id,
        "OAuth authorization code issued"
    );
    Ok(oauth_json(
        StatusCode::OK,
        json!({ "redirect_to": valid.client.code_url(&code) }),
    ))
}

/// A session that can no longer approve is 401 (sign in again); anything
/// else is internal.
fn approval_error(error: SessionError) -> ApiError {
    match error {
        SessionError::SessionRevoked { .. }
        | SessionError::SessionExpired { .. }
        | SessionError::SessionNotFound(_)
        | SessionError::IdentityNotActive
        | SessionError::IdentityFrozen
        | SessionError::MachineRevoked => ApiError::Unauthorized,
        other => ApiError::Internal(anyhow::anyhow!("issuing an authorization code: {other}")),
    }
}

fn fatal_body(description: &str) -> Value {
    json!({ "error": "invalid_request", "error_description": description })
}

/// A JSON answer that is never cached (RFC 6749 5.1).
pub(super) fn oauth_json(status: StatusCode, body: Value) -> Response {
    let mut response = (status, Json(body)).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response
}
