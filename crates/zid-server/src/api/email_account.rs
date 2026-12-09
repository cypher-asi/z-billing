//! Email verification, password reset and change-password endpoints.
//!
//! OPAQUE messages travel as base64 (standard): requests carry opaque-ke's
//! binary `serialize()` bytes, responses JSON-serialized messages, as in
//! sign-up and login. Endpoints that take an address from anyone answer
//! `202 {"status": "accepted"}` whether or not the address exists, after
//! the same minimum time (see [`crate::email::Mailer::send_enumeration_safe`]).

use axum::{extract::State, http::StatusCode, response::Json};
use base64::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::time::Instant;
use uuid::Uuid;
use zid_methods::{ChangePasswordFinishRequest, ChangePasswordInitRequest, PasswordUpdate};
use zid_sessions::SessionManager;

use crate::request_context::RequestContext;
use crate::validation::{ensure_max_len, MAX_EMAIL_TOKEN_LENGTH};
use crate::{
    error::{ApiError, MapServiceErr},
    extractors::{AuthenticatedUser, JsonWithErrors},
    state::AppState,
    validation::validate_email,
};

/// `{ "email": ... }`
/// `POST /v1/auth/email/verify`: the token from an emailed link and, for a
/// sign-up link, the `pending_sign_up_secret` the sign-up answered with.
#[derive(Debug, Deserialize)]
pub struct VerifyEmailRequest {
    pub token: String,
    #[serde(default)]
    pub pending_sign_up_secret: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct EmailRequest {
    pub email: String,
}

/// Fixed answer of the enumeration-safe endpoints, and of the finishers.
#[derive(Debug, Serialize)]
pub struct StatusResponse {
    pub status: &'static str,
}

#[derive(Debug, Serialize)]
pub struct VerifyEmailResponse {
    pub status: &'static str,
    pub email: String,
}

#[derive(Debug, Serialize)]
pub struct EmailStatusResponse {
    pub email: String,
    pub email_verified: bool,
}

#[derive(Debug, Deserialize)]
pub struct ResetInitRequest {
    pub token: String,
    /// base64 OPAQUE `RegistrationRequest` for the new password
    pub registration_request: String,
}

#[derive(Debug, Serialize)]
pub struct RegistrationResponseBody {
    /// base64 OPAQUE `RegistrationResponse`
    pub registration_response: String,
}

#[derive(Debug, Deserialize)]
pub struct ResetFinishRequest {
    pub token: String,
    /// base64 OPAQUE `RegistrationUpload` for the new password
    pub registration_upload: String,
}

#[derive(Debug, Deserialize)]
pub struct ChangeInitRequest {
    pub email: String,
    /// base64 OPAQUE `CredentialRequest` (current password)
    pub credential_request: String,
    /// base64 OPAQUE `RegistrationRequest` (new password)
    pub registration_request: String,
}

#[derive(Debug, Serialize)]
pub struct ChangeInitResponse {
    /// base64 OPAQUE `CredentialResponse`
    pub credential_response: String,
    /// base64 OPAQUE `RegistrationResponse`
    pub registration_response: String,
    pub login_state_id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct ChangeFinishRequest {
    pub login_state_id: Uuid,
    /// base64 OPAQUE `CredentialFinalization` (proves the current password)
    pub credential_finalization: String,
    /// base64 OPAQUE `RegistrationUpload` (new password)
    pub registration_upload: String,
}

fn decode(field: &str, value: &str) -> Result<Vec<u8>, ApiError> {
    BASE64_STANDARD
        .decode(value)
        .map_err(|_| ApiError::InvalidRequest(format!("Invalid base64 for {field}")))
}

fn ensure_token_len(token: &str) -> Result<(), ApiError> {
    ensure_max_len("token", token, MAX_EMAIL_TOKEN_LENGTH)
}

pub(crate) fn accepted() -> (StatusCode, Json<StatusResponse>) {
    let body = StatusResponse { status: "accepted" };
    (StatusCode::ACCEPTED, Json(body))
}

/// After a password reset or change every session of the identity ends,
/// so a session an attacker held does not survive the new password. The
/// service already dropped the identity's unredeemed attach-email links;
/// sweeping again after the sessions end also catches a link issued by a
/// request that was in flight during the reset.
async fn revoke_sessions(state: &AppState, identity_id: Uuid) -> Result<(), ApiError> {
    state
        .session_service
        .revoke_all_sessions(identity_id)
        .await
        .map_svc_err()?;
    state
        .auth_service
        .revoke_pending_email_attachments(identity_id)
        .await
        .map_svc_err()?;
    Ok(())
}

/// POST /v1/auth/email/verify — open a verification link. A sign-up link
/// completes only with its sign-up's `pending_sign_up_secret`; without it
/// the answer is 400 `SIGN_UP_RESTART_REQUIRED` and nothing is created.
pub async fn verify_email(
    State(state): State<Arc<AppState>>,
    JsonWithErrors(req): JsonWithErrors<VerifyEmailRequest>,
) -> Result<Json<VerifyEmailResponse>, ApiError> {
    ensure_token_len(&req.token)?;
    let secret = req.pending_sign_up_secret.as_deref();
    if let Some(secret) = secret {
        ensure_max_len("pending_sign_up_secret", secret, MAX_EMAIL_TOKEN_LENGTH)?;
    }
    let verified = state
        .auth_service
        .verify_email(&req.token, secret)
        .await
        .map_svc_err()?;
    Ok(Json(VerifyEmailResponse {
        status: "verified",
        email: verified.email,
    }))
}

/// POST /v1/auth/email/verify/resend — new link for an unverified address.
pub async fn resend_verification(
    State(state): State<Arc<AppState>>,
    JsonWithErrors(req): JsonWithErrors<EmailRequest>,
) -> Result<(StatusCode, Json<StatusResponse>), ApiError> {
    let started = Instant::now();
    let email = validate_email(&req.email)?;
    let issued = state
        .auth_service
        .resend_email_verification(&email)
        .await
        .map_svc_err()?;
    state.mailer.send_enumeration_safe(started, issued).await;
    Ok(accepted())
}

/// GET /v1/auth/email/status — the caller's sign-up address and whether it
/// is verified.
pub async fn email_status(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
) -> Result<Json<EmailStatusResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    let status = state
        .auth_service
        .email_status(identity_id)
        .await
        .map_svc_err()?
        .ok_or_else(|| ApiError::NotFound("No email address on this identity".into()))?;
    Ok(Json(EmailStatusResponse {
        email: status.email,
        email_verified: status.email_verified,
    }))
}

/// POST /v1/auth/password/reset/request — email a reset link.
pub async fn request_password_reset(
    State(state): State<Arc<AppState>>,
    JsonWithErrors(req): JsonWithErrors<EmailRequest>,
) -> Result<(StatusCode, Json<StatusResponse>), ApiError> {
    let started = Instant::now();
    let email = validate_email(&req.email)?;
    let issued = state
        .auth_service
        .request_password_reset(&email)
        .await
        .map_svc_err()?;
    state.mailer.send_enumeration_safe(started, issued).await;
    Ok(accepted())
}

/// POST /v1/auth/password/reset/init — OPAQUE registration step 1 for the
/// new password.
pub async fn password_reset_init(
    State(state): State<Arc<AppState>>,
    JsonWithErrors(req): JsonWithErrors<ResetInitRequest>,
) -> Result<Json<RegistrationResponseBody>, ApiError> {
    ensure_token_len(&req.token)?;
    let registration_request = decode("registration_request", &req.registration_request)?;
    let response = state
        .auth_service
        .password_reset_init(&req.token, &registration_request)
        .await
        .map_svc_err()?;
    Ok(Json(RegistrationResponseBody {
        registration_response: BASE64_STANDARD.encode(&response.registration_response),
    }))
}

/// POST /v1/auth/password/reset/finish — install the new password; signs
/// the identity out everywhere.
pub async fn password_reset_finish(
    State(state): State<Arc<AppState>>,
    ctx: RequestContext,
    JsonWithErrors(req): JsonWithErrors<ResetFinishRequest>,
) -> Result<Json<StatusResponse>, ApiError> {
    ensure_token_len(&req.token)?;
    let registration_upload = decode("registration_upload", &req.registration_upload)?;
    let update = state
        .auth_service
        .password_reset_prepare(&req.token, &registration_upload)
        .await
        .map_svc_err()?;
    replace_password(&state, update, &ctx.ip_address).await?;
    Ok(Json(StatusResponse {
        status: "password_reset",
    }))
}

/// Install a prepared password with the identity signed out everywhere.
///
/// Sessions are revoked before the write, so a failure anywhere leaves
/// either the old password or no live session; never the new password
/// beside old sessions. A failed revocation writes nothing and the request
/// can be retried. They are revoked again after the write for a login that
/// finished in between; that pass is best effort.
async fn replace_password(
    state: &AppState,
    update: PasswordUpdate,
    ip_address: &str,
) -> Result<(), ApiError> {
    let identity_id = update.identity_id();
    revoke_sessions(state, identity_id).await?;
    state
        .auth_service
        .apply_password_update(update, ip_address)
        .await
        .map_svc_err()?;
    if let Err(error) = state.session_service.revoke_all_sessions(identity_id).await {
        tracing::warn!(%identity_id, %error, "Second session revocation after a password change failed");
    }
    Ok(())
}

/// POST /v1/auth/password/change/init — OPAQUE login with the current
/// password and registration of the new one.
pub async fn change_password_init(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    ctx: RequestContext,
    JsonWithErrors(req): JsonWithErrors<ChangeInitRequest>,
) -> Result<Json<ChangeInitResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    let request = ChangePasswordInitRequest {
        email: validate_email(&req.email)?,
        credential_request: decode("credential_request", &req.credential_request)?,
        registration_request: decode("registration_request", &req.registration_request)?,
    };
    let response = state
        .auth_service
        .change_password_init(identity_id, request, &ctx.ip_address)
        .await
        .map_svc_err()?;
    Ok(Json(ChangeInitResponse {
        credential_response: BASE64_STANDARD.encode(&response.credential_response),
        registration_response: BASE64_STANDARD.encode(&response.registration_response),
        login_state_id: response.login_state_id,
    }))
}

/// POST /v1/auth/password/change/finish — prove the current password and
/// install the new one; signs the identity out everywhere.
pub async fn change_password_finish(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    ctx: RequestContext,
    JsonWithErrors(req): JsonWithErrors<ChangeFinishRequest>,
) -> Result<Json<StatusResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    let request = ChangePasswordFinishRequest {
        login_state_id: req.login_state_id,
        credential_finalization: decode("credential_finalization", &req.credential_finalization)?,
        registration_upload: decode("registration_upload", &req.registration_upload)?,
    };
    let update = state
        .auth_service
        .change_password_prepare(identity_id, request)
        .await
        .map_svc_err()?;
    replace_password(&state, update, &ctx.ip_address).await?;
    Ok(Json(StatusResponse {
        status: "password_changed",
    }))
}
