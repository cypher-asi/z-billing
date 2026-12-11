//! `POST /v1/oauth/token`: the authorization code grant (RFC 6749 4.1.3,
//! RFC 7636 4.5), called server to server by a registered public client.
//!
//! Answers 200 `{access_token, token_type: "Bearer", expires_in}`, or an
//! RFC 6749 5.2 error: 400 `invalid_request`, `unsupported_grant_type` or
//! `invalid_grant`, 401 `invalid_client`. The code, verifier and token are
//! never logged.

use std::sync::Arc;

use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::Response,
};
use serde_json::json;
use zid_sessions::{CodeExchange, SessionError};

use super::{oauth_json, params::parse_params};
use crate::state::AppState;

const FORM: &str = "application/x-www-form-urlencoded";

/// The token endpoint.
pub async fn token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    match exchange(&state, &headers, &body).await {
        Ok(response) => response,
        Err(error) => error.response(),
    }
}

async fn exchange(
    state: &AppState,
    headers: &HeaderMap,
    body: &str,
) -> Result<Response, TokenError> {
    let is_form = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case(FORM));
    if !is_form {
        return Err(TokenError::InvalidRequest(
            "the body must be application/x-www-form-urlencoded",
        ));
    }
    let params = parse_params(body).map_err(TokenError::InvalidRequest)?;
    let get = |name: &str| {
        params
            .get(name)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    };
    match get("grant_type") {
        Some("authorization_code") => {}
        None => return Err(TokenError::InvalidRequest("grant_type is required")),
        Some(_) => return Err(TokenError::UnsupportedGrantType),
    }
    let (Some(code), Some(redirect_uri), Some(client_id), Some(code_verifier)) = (
        get("code"),
        get("redirect_uri"),
        get("client_id"),
        get("code_verifier"),
    ) else {
        return Err(TokenError::InvalidRequest(
            "code, redirect_uri, client_id and code_verifier are required",
        ));
    };
    if state.config.oauth_clients.get(client_id).is_none() {
        tracing::warn!("OAuth token request from an unknown client");
        return Err(TokenError::InvalidClient);
    }
    let exchange = CodeExchange {
        code,
        client_id,
        redirect_uri,
        code_verifier,
    };
    let issued = state
        .session_service
        .redeem_authorization_code(exchange)
        .await
        .map_err(|error| match error {
            SessionError::InvalidGrant(reason) => {
                tracing::warn!(client_id, reason, "OAuth authorization code refused");
                TokenError::InvalidGrant
            }
            other => {
                tracing::error!(client_id, error = %other, "OAuth token request failed");
                TokenError::Server
            }
        })?;
    tracing::info!(client_id, "OAuth access token issued");
    Ok(oauth_json(
        StatusCode::OK,
        json!({
            "access_token": issued.access_token,
            "token_type": "Bearer",
            "expires_in": issued.expires_in,
        }),
    ))
}

/// An RFC 6749 5.2 error answer.
enum TokenError {
    InvalidRequest(&'static str),
    UnsupportedGrantType,
    InvalidClient,
    InvalidGrant,
    Server,
}

impl TokenError {
    fn response(&self) -> Response {
        let (status, error, description) = match self {
            Self::InvalidRequest(description) => {
                (StatusCode::BAD_REQUEST, "invalid_request", *description)
            }
            Self::UnsupportedGrantType => (
                StatusCode::BAD_REQUEST,
                "unsupported_grant_type",
                "only authorization_code is supported",
            ),
            Self::InvalidClient => (
                StatusCode::UNAUTHORIZED,
                "invalid_client",
                "unknown client_id",
            ),
            Self::InvalidGrant => (
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "the code is invalid, expired, already used, or does not match this request",
            ),
            Self::Server => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "the token could not be issued",
            ),
        };
        oauth_json(
            status,
            json!({ "error": error, "error_description": description }),
        )
    }
}
