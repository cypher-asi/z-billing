use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use serde::Serialize;
use std::sync::Arc;
use zid_storage::Storage;

use crate::build_commit::{build_commit, BuildCommit};
use crate::email::DeliveryDiagnostics;
use crate::state::AppState;

/// Liveness answer. `commit` and `commit_short` were added after the other
/// fields; existing fields keep their names and meaning.
#[derive(Serialize)]
pub struct HealthResponse<'a> {
    status: &'static str,
    version: &'static str,
    timestamp: u64,
    /// Full git sha the server was built from, or "unknown".
    commit: &'a str,
    /// First 7 characters of `commit`, or "unknown".
    commit_short: &'a str,
}

impl<'a> HealthResponse<'a> {
    fn new(commit: &'a BuildCommit, timestamp: u64) -> Self {
        Self {
            status: "ok",
            version: env!("CARGO_PKG_VERSION"),
            timestamp,
            commit: &commit.full,
            commit_short: &commit.short,
        }
    }
}

/// Health check endpoint (liveness probe)
///
/// Returns 200 OK if the server process is running, with the git commit it
/// was built from (see crate::build_commit for where that comes from).
/// This endpoint does not check dependencies.
pub async fn health_check() -> Json<HealthResponse<'static>> {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    Json(HealthResponse::new(build_commit(), timestamp))
}

#[derive(Serialize)]
pub struct ReadinessResponse {
    status: &'static str,
    database: &'static str,
    /// Email provider: `resend`, `log`, `capture` or `not_configured` (no
    /// verification or reset emails are sent until `RESEND_API_KEY` is set).
    email: &'static str,
    /// From domain, its status in the Resend account and the latest send
    /// outcome (no keys, addresses or provider messages).
    email_delivery: DeliveryDiagnostics,
    timestamp: u64,
}

/// Readiness check endpoint (readiness probe)
///
/// Returns 200 OK if the server is ready to accept traffic.
/// Checks database connectivity and other critical dependencies.
pub async fn readiness_check(State(state): State<Arc<AppState>>) -> Response {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // Check database connectivity by attempting a simple operation
    let database = match state
        .storage
        .exists("identities", &"health_check_key")
        .await
    {
        Ok(_) => "connected",
        Err(e) => {
            tracing::error!("Database health check failed: {}", e);
            "disconnected"
        }
    };
    let (code, status) = if database == "connected" {
        (StatusCode::OK, "ready")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "not_ready")
    };
    let body = ReadinessResponse {
        status,
        database,
        email: state.mailer.status(),
        email_delivery: state.mailer.diagnostics().await,
        timestamp,
    };
    (code, Json(body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_commit::UNKNOWN_COMMIT;
    use serde_json::{json, Value};

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn body(commit: &BuildCommit) -> Value {
        serde_json::to_value(HealthResponse::new(commit, 1_705_838_400)).unwrap()
    }

    #[test]
    fn reports_the_build_commit_next_to_the_existing_fields() {
        let commit = BuildCommit::resolve(Some(SHA), None);
        assert_eq!(
            body(&commit),
            json!({
                "status": "ok",
                "version": env!("CARGO_PKG_VERSION"),
                "timestamp": 1_705_838_400,
                "commit": SHA,
                "commit_short": "0123456",
            })
        );
    }

    #[test]
    fn reports_unknown_when_no_commit_is_known() {
        let body = body(&BuildCommit::resolve(None, None));
        assert_eq!(body["status"], "ok");
        assert_eq!(body["commit"], UNKNOWN_COMMIT);
        assert_eq!(body["commit_short"], UNKNOWN_COMMIT);
    }

    #[tokio::test]
    async fn handler_answers_with_the_binary_commit() {
        let Json(response) = health_check().await;
        let body = serde_json::to_value(response).unwrap();
        assert_eq!(body["status"], "ok");
        assert_eq!(body["commit"], build_commit().full.as_str());
        assert_eq!(body["commit_short"], build_commit().short.as_str());
    }
}
