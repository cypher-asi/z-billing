//! Operator console session check: `GET /operator/api/session`.
//!
//! Answers whether the caller is an authorized operator:
//! - 200 with `operatorAuthorized: true` for a zero sign in session holding the operator grant,
//! - 401 `not_signed_in` without a valid, active zero sign in session,
//! - 403 `not_an_operator` when signed in without the grant,
//! - 503 `sign_in_unavailable` when zero sign in cannot be checked.
//!
//! `POST` with `Authorization: Bearer <token>` runs the same check and, only on
//! 200, stores that token as the console's `access_token` cookie (`HttpOnly`,
//! `Secure`, `SameSite=Strict`, `Path=/operator`, expiring with the token).
//! `DELETE` clears that cookie. The cookie grants nothing by itself: every
//! request re-verifies the token and the operator grant.

use std::sync::Arc;

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use uuid::Uuid;

use crate::operator_access::{no_store, request_token, unix_now, Operator, OperatorRejection};
use crate::state::AppState;

/// Path of the session check the operator console calls first.
pub const SESSION_PATH: &str = "/operator/api/session";

/// Body of an authorized session answer.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionBody {
    /// `live`: a real zero sign in session, as opposed to the local fixture's `fixture`.
    mode: &'static str,
    identity_verified: bool,
    operator_authorized: bool,
    identity_id: Uuid,
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new().route(
        SESSION_PATH,
        get(session).post(sign_in).delete(sign_out),
    )
}

/// Name, path and flags of the console's session cookie.
const COOKIE_TAIL: &str = "Path=/operator; HttpOnly; Secure; SameSite=Strict";

/// The console's `access_token` cookie for a verified `token` that expires in
/// `max_age` seconds. `None` when the token cannot be a header value. Shared
/// with the redirect sign in callback so both paths set the same cookie.
pub(crate) fn console_cookie(token: &str, max_age: u64) -> Option<HeaderValue> {
    HeaderValue::from_str(&format!(
        "access_token={token}; Max-Age={max_age}; {COOKIE_TAIL}"
    ))
    .ok()
}

async fn session(operator: Operator) -> Response {
    authorized(operator)
}

/// Exchange a bearer zero sign in token for the console cookie. Only a token
/// that passes the full operator check is stored; nothing is set otherwise.
async fn sign_in(headers: HeaderMap, operator: Result<Operator, OperatorRejection>) -> Response {
    if !headers.contains_key(header::AUTHORIZATION) {
        return OperatorRejection::NotSignedIn.into_response();
    }
    let operator = match operator {
        Ok(operator) => operator,
        Err(rejection) => return rejection.into_response(),
    };
    let Some(token) = request_token(&headers) else {
        return OperatorRejection::NotSignedIn.into_response();
    };
    let max_age = operator.expires_at.saturating_sub(unix_now());
    let Some(cookie) = console_cookie(token, max_age) else {
        return OperatorRejection::NotSignedIn.into_response();
    };
    let mut response = authorized(operator);
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    response
}

/// Clear the console cookie. Needs no session: it only removes one.
async fn sign_out() -> Response {
    let mut response = no_store(StatusCode::NO_CONTENT.into_response());
    if let Ok(cookie) = HeaderValue::from_str(&format!("access_token=; Max-Age=0; {COOKIE_TAIL}")) {
        response.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    response
}

fn authorized(operator: Operator) -> Response {
    no_store(
        Json(SessionBody {
            mode: "live",
            identity_verified: true,
            operator_authorized: true,
            identity_id: operator.identity_id,
        })
        .into_response(),
    )
}
