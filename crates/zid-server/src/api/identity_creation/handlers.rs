//! API endpoint handlers for identity creation.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Json,
};
use base64::prelude::*;
use std::sync::Arc;
use tokio::time::Instant;
use zid_identity_core::IdentityCore;
use zid_methods::{
    AuthMethods, EmailRegisterFinishRequest, EmailRegisterInitRequest, WalletNoncePurpose,
};
use zid_sessions::SessionManager;

use super::helpers::{
    format_expires_at, parse_oauth_provider, provider_display_name, truncate_wallet_address,
};
use super::types::{
    CompleteWalletIdentityRequest, CreateEmailIdentityFinishRequest,
    CreateEmailIdentityInitRequest, CreateEmailIdentityInitResponse, EmailSignUpStartedResponse,
    IdentityCreationResponse, OAuthIdentityCallbackRequest, OAuthIdentityInitiateResponse,
};
use crate::api::wallet_proof::{
    issue_nonce, SignedWalletMessage, WalletNonceBody, WalletNonceResponse,
};
use crate::validation::{ensure_optional_max_len, validate_oauth_callback, MAX_NAME_LENGTH};
use crate::{
    error::{map_service_error, ApiError},
    extractors::JsonWithErrors,
    request_context::RequestContext,
    state::AppState,
    validation::validate_email,
};

/// POST /v1/identity/email/register/init — OPAQUE registration step 1
pub async fn create_email_identity_init(
    State(state): State<Arc<AppState>>,
    ctx: RequestContext,
    JsonWithErrors(req): JsonWithErrors<CreateEmailIdentityInitRequest>,
) -> Result<Json<CreateEmailIdentityInitResponse>, ApiError> {
    tracing::info!(
        ip_pseudonym = %ctx.ip_pseudonym,
        user_agent = %ctx.user_agent,
        "OPAQUE email identity registration init"
    );

    let email = validate_email(&req.email)?;

    let registration_request = BASE64_STANDARD
        .decode(&req.registration_request)
        .map_err(|_| ApiError::InvalidRequest("Invalid base64 for registration_request".into()))?;

    let result = state
        .auth_service
        .create_identity_via_email_init(EmailRegisterInitRequest {
            email,
            registration_request,
        })
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

    Ok(Json(CreateEmailIdentityInitResponse {
        registration_response: BASE64_STANDARD.encode(&result.registration_response),
    }))
}

/// POST /v1/identity/email/register/finish — OPAQUE registration step 2.
///
/// Creates nothing and signs nobody in: a new address is emailed a link
/// that finishes the sign-up, a taken one an "account exists" notice. The
/// answer is `202 {"status": "accepted", "pending_sign_up_secret": ..}`
/// after the same minimum time either way, so it says nothing about the
/// address. The client keeps the secret: the link completes only with it.
pub async fn create_email_identity_finish(
    State(state): State<Arc<AppState>>,
    ctx: RequestContext,
    JsonWithErrors(req): JsonWithErrors<CreateEmailIdentityFinishRequest>,
) -> Result<(StatusCode, Json<EmailSignUpStartedResponse>), ApiError> {
    let started = Instant::now();
    tracing::info!(
        ip_pseudonym = %ctx.ip_pseudonym,
        user_agent = %ctx.user_agent,
        "OPAQUE email identity registration finish"
    );

    let email = validate_email(&req.email)?;
    ensure_optional_max_len(
        "namespace_name",
        req.namespace_name.as_deref(),
        MAX_NAME_LENGTH,
    )?;

    let registration_upload = BASE64_STANDARD
        .decode(&req.registration_upload)
        .map_err(|_| ApiError::InvalidRequest("Invalid base64 for registration_upload".into()))?;

    let sign_up = state
        .auth_service
        .start_email_sign_up(EmailRegisterFinishRequest {
            email,
            registration_upload,
            namespace_name: req.namespace_name,
        })
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;
    state
        .mailer
        .send_enumeration_safe(started, sign_up.email)
        .await;
    let body = EmailSignUpStartedResponse {
        status: "accepted",
        pending_sign_up_secret: sign_up.pending_secret.expose().to_string(),
    };
    Ok((StatusCode::ACCEPTED, Json(body)))
}

/// POST /v1/identity/oauth/:provider - Initiate OAuth identity creation
pub async fn initiate_oauth_identity(
    State(state): State<Arc<AppState>>,
    Path(provider): Path<String>,
) -> Result<Json<OAuthIdentityInitiateResponse>, ApiError> {
    let provider = parse_oauth_provider(&provider)?;

    let response = state
        .auth_service
        .oauth_initiate_login(provider)
        .await
        .map_err(|e: zid_methods::errors::AuthMethodsError| {
            map_service_error(anyhow::anyhow!(e))
        })?;

    Ok(Json(OAuthIdentityInitiateResponse {
        auth_url: response.auth_url,
        state: response.state,
        code_verifier: response.code_verifier,
    }))
}

/// POST /v1/identity/oauth/:provider/callback - Complete OAuth identity creation (auto-login)
pub async fn complete_oauth_identity(
    State(state): State<Arc<AppState>>,
    ctx: RequestContext,
    Path(provider_str): Path<String>,
    JsonWithErrors(req): JsonWithErrors<OAuthIdentityCallbackRequest>,
) -> Result<Json<IdentityCreationResponse>, ApiError> {
    let provider = parse_oauth_provider(&provider_str)?;

    tracing::info!(
        ip_pseudonym = %ctx.ip_pseudonym,
        provider = ?provider,
        "OAuth identity creation attempt"
    );

    validate_oauth_callback(&req.code, &req.state, &req.code_verifier)?;
    let auth_method = format!("oauth:{}", provider_str.to_lowercase());
    let primary_identifier = format!("{} Account", provider_display_name(provider));

    let oauth_request = zid_methods::types::OAuthCompleteRequest {
        provider,
        code: req.code,
        state: req.state,
        code_verifier: req.code_verifier,
    };

    let result = state
        .auth_service
        .authenticate_oauth(
            oauth_request,
            ctx.ip_address.clone(),
            ctx.user_agent.clone(),
        )
        .await
        .map_err(|e: zid_methods::errors::AuthMethodsError| {
            map_service_error(anyhow::anyhow!(e))
        })?;

    let machine = state
        .identity_service
        .get_machine_key(result.machine_id)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

    let session = state
        .session_service
        .create_session(
            result.identity_id,
            result.machine_id,
            result.namespace_id,
            machine.capabilities.to_string_vec(),
            vec!["default".to_string()],
        )
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

    tracing::info!(
        identity_id = %result.identity_id,
        provider = %auth_method,
        "OAuth identity created successfully"
    );

    Ok(Json(IdentityCreationResponse {
        identity_id: result.identity_id,
        machine_id: result.machine_id,
        namespace_id: result.namespace_id,
        tier: "managed".to_string(),
        auth_method,
        primary_identifier,
        access_token: session.access_token,
        refresh_token: session.refresh_token,
        session_id: session.session_id,
        expires_at: format_expires_at(session.expires_in)?,
        warning: result.warning,
        email_verified: None,
    }))
}

/// POST /v1/identity/wallet/challenge - Nonce and message for wallet sign-up
pub async fn initiate_wallet_identity(
    State(state): State<Arc<AppState>>,
    JsonWithErrors(body): JsonWithErrors<WalletNonceBody>,
) -> Result<Json<WalletNonceResponse>, ApiError> {
    issue_nonce(&state, body, WalletNoncePurpose::SignUp, None).await
}

/// POST /v1/identity/wallet/verify - Complete wallet identity creation (auto-login)
pub async fn complete_wallet_identity(
    State(state): State<Arc<AppState>>,
    ctx: RequestContext,
    JsonWithErrors(req): JsonWithErrors<CompleteWalletIdentityRequest>,
) -> Result<Json<IdentityCreationResponse>, ApiError> {
    tracing::info!(ip_pseudonym = %ctx.ip_pseudonym, "Wallet identity creation attempt");
    ensure_optional_max_len(
        "namespace_name",
        req.namespace_name.as_deref(),
        MAX_NAME_LENGTH,
    )?;

    let proof = SignedWalletMessage {
        message: req.message,
        signature: req.signature,
    }
    .into_proof()?;
    let (response, wallet) = state
        .auth_service
        .sign_up_with_wallet(proof, req.namespace_name)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;
    let wallet_type = wallet.wallet_type;
    let auth_method = format!("wallet:{}", wallet_type.as_str());
    let wallet_address = wallet.address;

    let machine = state
        .identity_service
        .get_machine_key(response.machine_id)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

    let session = state
        .session_service
        .create_session(
            response.identity_id,
            response.machine_id,
            response.namespace_id,
            machine.capabilities.to_string_vec(),
            vec!["default".to_string()],
        )
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

    tracing::info!(
        identity_id = %response.identity_id,
        wallet_type = ?wallet_type,
        "Wallet identity created successfully"
    );

    let primary_identifier = truncate_wallet_address(&wallet_address);

    Ok(Json(IdentityCreationResponse {
        identity_id: response.identity_id,
        machine_id: response.machine_id,
        namespace_id: response.namespace_id,
        tier: response.tier.as_str().to_string(),
        auth_method,
        primary_identifier,
        access_token: session.access_token,
        refresh_token: session.refresh_token,
        session_id: session.session_id,
        expires_at: format_expires_at(session.expires_in)?,
        warning: response.warning,
        email_verified: None,
    }))
}
