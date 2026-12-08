//! Operator console session check: `GET /operator/api/session`.
//!
//! Answers whether the caller is an authorized operator:
//! - 200 with `operatorAuthorized: true` for a zero sign in session holding the operator grant,
//! - 401 `not_signed_in` without a valid, active zero sign in session,
//! - 403 `not_an_operator` when signed in without the grant,
//! - 503 `sign_in_unavailable` when zero sign in cannot be checked.

use std::sync::Arc;

use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use uuid::Uuid;

use crate::operator_access::{no_store, Operator};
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
    Router::new().route(SESSION_PATH, get(session))
}

async fn session(operator: Operator) -> Response {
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
