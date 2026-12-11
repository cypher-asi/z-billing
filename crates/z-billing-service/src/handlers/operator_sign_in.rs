//! Operator console sign in by redirect to zero sign in (zauth):
//! authorization code with PKCE (S256).
//!
//! - `GET /operator/api/sign-in` tells the console whether the redirect flow
//!   is configured (`{"redirect": true|false}`).
//! - `GET /operator/api/sign-in/start` stores a fresh state and PKCE verifier
//!   in the `__Host-zpay-sign-in` cookie and redirects to zauth.
//! - `GET /operator/api/sign-in/callback` checks the state against that cookie,
//!   exchanges the code for an access token, verifies it like any other
//!   operator session, and stores it as the console's `access_token` cookie.
//!
//! None of these needs a session. Every answer is `no-store`. A refusal is
//! always `303 /operator?sign_in=<reason>`; reasons are `cancelled`,
//! `invalid_request`, `not_signed_in`, `not_an_operator` and `unavailable`.
//! The callback always clears the state cookie, and logs the reason (and the
//! identity id for `not_an_operator`) but never the code, state, verifier or
//! token.

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use uuid::Uuid;

use crate::handlers::operator_session::console_cookie;
use crate::operator_access::{no_store, unix_now};
use crate::sign_in_redirect::cookie;
use crate::sign_in_redirect::pkce::{constant_time_eq, Attempt};
use crate::sign_in_redirect::RedirectSignIn;
use crate::state::AppState;
use crate::zero_sign_in::VerifyError;

/// Longest authorization code accepted from the query string.
const MAX_CODE_LEN: usize = 2048;

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/operator/api/sign-in", get(options))
        .route("/operator/api/sign-in/start", get(start))
        .route("/operator/api/sign-in/callback", get(callback))
}

/// Query of the callback. `error_description` is deliberately not read.
#[derive(Debug, Default, Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// Why a sign in attempt ends in `/operator?sign_in=<reason>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failure {
    Cancelled,
    InvalidRequest,
    NotSignedIn,
    NotAnOperator(Uuid),
    Unavailable,
}

impl Failure {
    fn reason(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::InvalidRequest => "invalid_request",
            Self::NotSignedIn => "not_signed_in",
            Self::NotAnOperator(_) => "not_an_operator",
            Self::Unavailable => "unavailable",
        }
    }

    fn log(self) {
        match self {
            Self::NotAnOperator(identity_id) => {
                tracing::info!(reason = "not_an_operator", %identity_id, "operator sign in refused");
            }
            Self::Unavailable => tracing::warn!(reason = "unavailable", "operator sign in failed"),
            other => tracing::info!(reason = other.reason(), "operator sign in refused"),
        }
    }
}

/// A token that passed verification and the operator grant.
struct Granted {
    token: String,
    max_age: u64,
}

async fn options(State(state): State<Arc<AppState>>) -> Response {
    let redirect = state.sign_in_redirect.is_some();
    no_store(Json(serde_json::json!({ "redirect": redirect })).into_response())
}

async fn start(State(state): State<Arc<AppState>>) -> Response {
    let Some(flow) = state.sign_in_redirect.as_deref() else {
        return failure_redirect(Failure::Unavailable);
    };
    let attempt = match Attempt::generate() {
        Ok(attempt) => attempt,
        Err(error) => {
            tracing::error!(%error, "operator sign in could not draw random bytes");
            return failure_redirect(Failure::Unavailable);
        }
    };
    let location = flow
        .config()
        .authorize_location(&attempt.state, &attempt.challenge());
    let Some(cookie) = cookie::set_value(&attempt) else {
        return failure_redirect(Failure::Unavailable);
    };
    let mut response = redirect(&location);
    response.headers_mut().append(header::SET_COOKIE, cookie);
    response
}

async fn callback(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    query: Result<Query<CallbackQuery>, QueryRejection>,
) -> Response {
    // An unreadable query (duplicate keys, bad encoding) is an empty one: it
    // fails the state check below like any other forged callback.
    let query = query.map_or_else(|_| CallbackQuery::default(), |Query(query)| query);
    let outcome = complete(&state, &headers, &query).await;
    let mut response = match outcome {
        Ok(granted) => granted_redirect(&granted),
        Err(failure) => {
            failure.log();
            failure_redirect(failure)
        }
    };
    response
        .headers_mut()
        .append(header::SET_COOKIE, cookie::clear_value());
    response
}

/// Every step of the callback, in contract order.
async fn complete(
    state: &AppState,
    headers: &HeaderMap,
    query: &CallbackQuery,
) -> Result<Granted, Failure> {
    let flow = state
        .sign_in_redirect
        .as_deref()
        .ok_or(Failure::Unavailable)?;
    let attempt = checked_attempt(headers, query.state.as_deref())?;
    match query.error.as_deref() {
        Some("access_denied") => return Err(Failure::Cancelled),
        Some(_) => return Err(Failure::InvalidRequest),
        None => {}
    }
    let code = query
        .code
        .as_deref()
        .filter(|code| !code.is_empty() && code.len() <= MAX_CODE_LEN)
        .ok_or(Failure::InvalidRequest)?;
    let token = exchange(flow, code, &attempt).await?;
    verified(state, token).await
}

/// The attempt from the state cookie, when the query's `state` is the same.
fn checked_attempt(headers: &HeaderMap, query_state: Option<&str>) -> Result<Attempt, Failure> {
    let attempt = cookie::read(headers).ok_or(Failure::InvalidRequest)?;
    let query_state = query_state.ok_or(Failure::InvalidRequest)?;
    if constant_time_eq(&attempt.state, query_state) {
        Ok(attempt)
    } else {
        Err(Failure::InvalidRequest)
    }
}

async fn exchange(flow: &RedirectSignIn, code: &str, attempt: &Attempt) -> Result<String, Failure> {
    use crate::sign_in_redirect::exchange::ExchangeError;
    flow.exchange_code(code, &attempt.verifier)
        .await
        .map_err(|error| match error {
            ExchangeError::Rejected(_) => Failure::NotSignedIn,
            other => {
                tracing::warn!(error = %other, "zero sign in token exchange failed");
                Failure::Unavailable
            }
        })
}

/// Run the exchanged token through the same checks as every operator request.
async fn verified(state: &AppState, token: String) -> Result<Granted, Failure> {
    let now = unix_now();
    let signed_in = state
        .zero_sign_in
        .verify(&token, now)
        .await
        .map_err(|error| match error {
            VerifyError::NotSignedIn => Failure::NotSignedIn,
            VerifyError::Unavailable => Failure::Unavailable,
        })?;
    if !state.config.operator_grants.allows(signed_in.identity_id) {
        return Err(Failure::NotAnOperator(signed_in.identity_id));
    }
    Ok(Granted {
        token,
        max_age: signed_in.expires_at.saturating_sub(now),
    })
}

fn granted_redirect(granted: &Granted) -> Response {
    let Some(cookie) = console_cookie(&granted.token, granted.max_age) else {
        return failure_redirect(Failure::Unavailable);
    };
    let mut response = redirect("/operator");
    response.headers_mut().append(header::SET_COOKIE, cookie);
    response
}

fn failure_redirect(failure: Failure) -> Response {
    redirect(&format!("/operator?sign_in={}", failure.reason()))
}

/// `303 See Other` to `location`, uncacheable.
fn redirect(location: &str) -> Response {
    let location = HeaderValue::from_str(location)
        .unwrap_or_else(|_| HeaderValue::from_static("/operator?sign_in=unavailable"));
    no_store((StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response())
}
