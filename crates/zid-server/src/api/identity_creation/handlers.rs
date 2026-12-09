//! API endpoint handlers for identity creation.

use axum::{
    extract::{Path, State},
    response::Json,
};
use base64::prelude::*;
use std::sync::Arc;
use zid_identity_core::IdentityCore;
use zid_methods::{
    AuthMethods, EmailRegisterFinishRequest, EmailRegisterInitRequest, WalletNoncePurpose,
};
use zid_sessions::SessionManager;

use super::helpers::{
    format_expires_at, parse_hex_32, parse_oauth_provider, provider_display_name,
    truncate_wallet_address,
};
use super::types::{
    CompleteWalletIdentityRequest, CreateEmailIdentityFinishRequest,
    CreateEmailIdentityInitRequest, CreateEmailIdentityInitResponse, IdentityCreationResponse,
    OAuthIdentityCallbackRequest, OAuthIdentityInitiateResponse, TierStatusResponse,
    UpgradeIdentityRequest, UpgradeIdentityResponse,
};
use crate::api::helpers::{parse_hex_signature, parse_hex_verifying_key, require_verified_email};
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

/// POST /v1/identity/email/register/finish — OPAQUE registration step 2 (auto-login)
pub async fn create_email_identity_finish(
    State(state): State<Arc<AppState>>,
    ctx: RequestContext,
    JsonWithErrors(req): JsonWithErrors<CreateEmailIdentityFinishRequest>,
) -> Result<Json<IdentityCreationResponse>, ApiError> {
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

    let response = state
        .auth_service
        .create_identity_via_email_finish(EmailRegisterFinishRequest {
            email: email.clone(),
            registration_upload,
            namespace_name: req.namespace_name,
        })
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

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
        tier = %response.tier.as_str(),
        "Email identity created successfully"
    );
    send_verification_email(&state, response.identity_id, &email).await;

    Ok(Json(IdentityCreationResponse {
        identity_id: response.identity_id,
        machine_id: response.machine_id,
        namespace_id: response.namespace_id,
        tier: response.tier.as_str().to_string(),
        auth_method: "email".to_string(),
        primary_identifier: email,
        access_token: session.access_token,
        refresh_token: session.refresh_token,
        session_id: session.session_id,
        expires_at: format_expires_at(session.expires_in)?,
        warning: response.warning,
        email_verified: Some(false),
    }))
}

/// Email the sign-up verification link. Sign-up already succeeded, so a
/// failure here is logged, not returned; the user can ask for a resend.
async fn send_verification_email(state: &AppState, identity_id: uuid::Uuid, email: &str) {
    match state
        .auth_service
        .start_email_verification(identity_id, email)
        .await
    {
        Ok(Some(issued)) => state.mailer.send_token(issued),
        Ok(None) => {}
        Err(e) => {
            tracing::error!(identity_id = %identity_id, error = %e, "Verification token not issued")
        }
    }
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

/// GET /v1/identity/tier - Get tier status
pub async fn get_tier_status(
    State(state): State<Arc<AppState>>,
    auth: crate::extractors::AuthenticatedUser,
) -> Result<Json<TierStatusResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;

    let auth_methods_count = state
        .auth_service
        .get_auth_method_count(identity_id)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

    let status = state
        .identity_service
        .get_tier_status(identity_id, auth_methods_count)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

    Ok(Json(TierStatusResponse {
        tier: status.tier.as_str().to_string(),
        auth_methods_count: status.auth_methods_count,
        can_upgrade: status.can_upgrade,
        upgrade_requirements: status.upgrade_requirements,
    }))
}

/// POST /v1/identity/upgrade - Upgrade to self-sovereign
pub async fn upgrade_identity(
    State(state): State<Arc<AppState>>,
    auth: crate::extractors::AuthenticatedUser,
    JsonWithErrors(req): JsonWithErrors<UpgradeIdentityRequest>,
) -> Result<Json<UpgradeIdentityResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    require_verified_email(&state, identity_id).await?;

    let new_isk = parse_hex_verifying_key(&req.new_isk_public)?;
    let commitment = parse_hex_32(&req.commitment)?;
    let signature = parse_hex_signature(&req.upgrade_signature)?;

    let upgrade_request = zid_identity_core::UpgradeIdentityRequest {
        identity_id,
        new_identity_signing_public_key: new_isk,
        neural_key_commitment: commitment,
        upgrade_signature: signature,
    };

    let result = state
        .identity_service
        .upgrade_identity(upgrade_request)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

    Ok(Json(UpgradeIdentityResponse {
        success: result.success,
        tier: result.tier.as_str().to_string(),
        message: result.message,
    }))
}
