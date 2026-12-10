use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Json,
};
use base64::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use zid_methods::{
    AuthMethods, CredentialInfo, CredentialRef, CredentialType, EmailRegisterFinishRequest,
    EmailRegisterInitRequest, WalletNoncePurpose,
};

use crate::{
    api::helpers::{
        authorize_new_sign_in_method, format_timestamp_rfc3339, parse_oauth_provider,
        require_recent_sign_in,
    },
    api::wallet_proof::{issue_nonce, SignedWalletMessage, WalletNonceBody, WalletNonceResponse},
    error::{map_service_error, ApiError},
    extractors::AuthenticatedUser,
    state::AppState,
    validation::{validate_email, validate_oauth_callback},
};

// ============================================================================
// Request/Response Types
// ============================================================================

/// OPAQUE credential attachment – step 1 API request
#[derive(Debug, Deserialize)]
pub struct AddEmailCredentialInitRequest {
    pub email: String,
    /// base64-encoded OPAQUE `RegistrationRequest`
    pub registration_request: String,
}

/// OPAQUE credential attachment – step 1 API response
#[derive(Debug, Serialize)]
pub struct AddEmailCredentialInitResponse {
    /// base64-encoded OPAQUE `RegistrationResponse`
    pub registration_response: String,
}

/// OPAQUE credential attachment – step 2 API request
#[derive(Debug, Deserialize)]
pub struct AddEmailCredentialFinishRequest {
    pub email: String,
    /// base64-encoded OPAQUE `RegistrationUpload`
    pub registration_upload: String,
}

#[derive(Debug, Serialize)]
pub struct AddCredentialResponse {
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct OAuthInitiateResponse {
    pub authorization_url: String,
    pub state: String,
    /// PKCE verifier: the browser keeps it with `state` and sends it back
    /// on the callback.
    pub code_verifier: String,
}

#[derive(Debug, Deserialize)]
pub struct OAuthCompleteRequest {
    pub code: String,
    pub state: String,
    /// PKCE verifier returned by the initiate call that issued `state`
    pub code_verifier: String,
}

// ============================================================================
// Handlers
// ============================================================================

/// POST /v1/credentials/email/register/init — OPAQUE step 1 (authenticated)
pub async fn add_email_credential_init(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Json(req): Json<AddEmailCredentialInitRequest>,
) -> Result<Json<AddEmailCredentialInitResponse>, ApiError> {
    let identity_id = authorize_new_sign_in_method(&state, &auth).await?;

    tracing::info!(
        identity_id = %identity_id,
        email_pseudonym = %state.log_pseudonyms.email(&req.email),
        "OPAQUE email credential attachment init"
    );

    let email = validate_email(&req.email)?;
    let registration_request = BASE64_STANDARD
        .decode(&req.registration_request)
        .map_err(|_| ApiError::InvalidRequest("Invalid base64 for registration_request".into()))?;

    let result = state
        .auth_service
        .email_credential_register_init(
            identity_id,
            EmailRegisterInitRequest {
                email,
                registration_request,
            },
        )
        .await
        .map_err(|e| {
            tracing::warn!(
                identity_id = %identity_id,
                email_pseudonym = %state.log_pseudonyms.email(&req.email),
                error = %e,
                "OPAQUE email credential init failed"
            );
            map_service_error(anyhow::anyhow!(e))
        })?;

    Ok(Json(AddEmailCredentialInitResponse {
        registration_response: BASE64_STANDARD.encode(&result.registration_response),
    }))
}

/// POST /v1/credentials/email/register/finish — OPAQUE step 2 (authenticated)
pub async fn add_email_credential_finish(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Json(req): Json<AddEmailCredentialFinishRequest>,
) -> Result<Json<AddCredentialResponse>, ApiError> {
    let started = tokio::time::Instant::now();
    let identity_id = authorize_new_sign_in_method(&state, &auth).await?;

    tracing::info!(
        identity_id = %identity_id,
        email_pseudonym = %state.log_pseudonyms.email(&req.email),
        "OPAQUE email credential attachment finish"
    );

    let registration_upload = BASE64_STANDARD
        .decode(&req.registration_upload)
        .map_err(|_| ApiError::InvalidRequest("Invalid base64 for registration_upload".into()))?;

    let email = validate_email(&req.email)?;
    let issued = state
        .auth_service
        .email_credential_register_finish(
            identity_id,
            EmailRegisterFinishRequest {
                email: email.clone(),
                registration_upload,
                namespace_name: None,
            },
        )
        .await
        .map_err(|e| {
            tracing::warn!(
                identity_id = %identity_id,
                email_pseudonym = %state.log_pseudonyms.email(&req.email),
                error = %e,
                "OPAQUE email credential finish failed"
            );
            map_service_error(anyhow::anyhow!(e))
        })?;
    // The same answer, after the same time, whether or not the address was
    // free: only a free one gets an email, attached once its link is opened.
    state.mailer.send_enumeration_safe(started, issued).await;

    Ok(Json(AddCredentialResponse {
        message: format!("Check {email} for a link to confirm this address"),
    }))
}

/// POST /v1/credentials/oauth/:provider
pub async fn initiate_oauth_link(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Path(provider_str): Path<String>,
) -> Result<Json<OAuthInitiateResponse>, ApiError> {
    let identity_id = authorize_new_sign_in_method(&state, &auth).await?;
    let provider = parse_oauth_provider(&provider_str)?;

    let response = state
        .auth_service
        .oauth_initiate(identity_id, provider)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

    Ok(Json(OAuthInitiateResponse {
        authorization_url: response.auth_url,
        state: response.state,
        code_verifier: response.code_verifier,
    }))
}

/// POST /v1/credentials/oauth/:provider/callback
pub async fn complete_oauth_link(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Path(provider_str): Path<String>,
    Json(req): Json<OAuthCompleteRequest>,
) -> Result<Json<AddCredentialResponse>, ApiError> {
    let identity_id = authorize_new_sign_in_method(&state, &auth).await?;
    let provider = parse_oauth_provider(&provider_str)?;
    validate_oauth_callback(&req.code, &req.state, &req.code_verifier)?;

    let oauth_request = zid_methods::OAuthCompleteRequest {
        provider,
        code: req.code,
        state: req.state,
        code_verifier: req.code_verifier,
    };

    state
        .auth_service
        .oauth_complete(identity_id, oauth_request)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

    Ok(Json(AddCredentialResponse {
        message: "OAuth credential linked successfully".to_string(),
    }))
}

// ============================================================================
// Credential Listing / Revocation / Wallet
// ============================================================================

/// One sign-in method in `GET /v1/credentials`.
#[derive(Debug, Serialize)]
pub struct CredentialRecord {
    /// `email`, `oauth` or `wallet`
    pub method_type: String,
    /// Address (email, wallet) or provider (`google`, `x`, `epic`); the
    /// DELETE and primary routes take it back as is.
    pub method_id: String,
    pub primary: bool,
    pub verified: bool,
    /// When ownership was proven (RFC 3339); `null` when unverified or
    /// verified before verification times were recorded
    pub verified_at: Option<String>,
    /// How ownership was proven: `email_link`, `wallet_signature` or
    /// `oauth`; `null` only when unverified
    pub verification_method: Option<&'static str>,
    /// Provider (`google`, `x`, `epic`) when `verification_method` is
    /// `oauth`, else `null`
    pub verification_provider: Option<&'static str>,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

impl From<CredentialInfo> for CredentialRecord {
    fn from(c: CredentialInfo) -> Self {
        let rfc3339 = |at: u64| format_timestamp_rfc3339(at).ok();
        Self {
            method_type: c.credential_type.as_str().to_string(),
            method_id: c.identifier,
            primary: c.primary,
            verified: c.verified,
            verified_at: c.verified_at.and_then(rfc3339),
            verification_method: c.verified_by.map(|how| how.as_str()),
            verification_provider: c
                .verified_by
                .and_then(|how| how.provider())
                .map(|provider| provider.api_name()),
            created_at: rfc3339(c.created_at).unwrap_or_default(),
            last_used_at: c.last_used_at.and_then(rfc3339),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct CredentialListResponse {
    pub credentials: Vec<CredentialRecord>,
}

/// GET /v1/credentials: every email, OAuth and wallet sign-in method.
pub async fn list_credentials(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
) -> Result<Json<CredentialListResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;

    let creds = state
        .auth_service
        .list_credentials(identity_id)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

    Ok(Json(CredentialListResponse {
        credentials: creds.into_iter().map(CredentialRecord::from).collect(),
    }))
}

/// POST /v1/credentials/wallet/nonce: nonce and message to link a wallet to
/// the signed-in identity.
pub async fn wallet_link_nonce(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Json(body): Json<WalletNonceBody>,
) -> Result<Json<WalletNonceResponse>, ApiError> {
    let identity_id = authorize_new_sign_in_method(&state, &auth).await?;
    issue_nonce(&state, body, WalletNoncePurpose::Link, Some(identity_id)).await
}

/// POST /v1/credentials/wallet: link a wallet, proven by a signed link nonce.
pub async fn add_wallet_credential(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Json(req): Json<SignedWalletMessage>,
) -> Result<Json<AddCredentialResponse>, ApiError> {
    let identity_id = authorize_new_sign_in_method(&state, &auth).await?;
    let proof = req.into_proof()?;
    let wallet = state
        .auth_service
        .link_wallet(identity_id, proof)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;

    Ok(Json(AddCredentialResponse {
        message: format!("Wallet credential '{}' added successfully", wallet.address),
    }))
}

/// The method named by a `/v1/credentials/:method_type/:method_id` path.
fn credential_from_path(method_type: &str, method_id: &str) -> Result<CredentialRef, ApiError> {
    let credential_type = CredentialType::parse(method_type).ok_or_else(|| {
        ApiError::InvalidRequest(format!(
            "Unknown credential type {method_type}; use email, oauth or wallet"
        ))
    })?;
    if credential_type == CredentialType::OAuth {
        return Ok(CredentialRef::oauth(parse_oauth_provider(method_id)?));
    }
    Ok(CredentialRef {
        credential_type,
        identifier: method_id.to_string(),
    })
}

/// DELETE /v1/credentials/:method_type/:method_id: remove a sign-in method.
/// 409 when it is the identity's last one.
pub async fn revoke_credential(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Path((method_type, method_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    remove_credential(&state, &auth, &method_type, &method_id).await
}

/// DELETE /v1/credentials/oauth/:provider
pub async fn remove_oauth_credential(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Path(provider): Path<String>,
) -> Result<StatusCode, ApiError> {
    remove_credential(&state, &auth, "oauth", &provider).await
}

async fn remove_credential(
    state: &AppState,
    auth: &AuthenticatedUser,
    method_type: &str,
    method_id: &str,
) -> Result<StatusCode, ApiError> {
    let credential = credential_from_path(method_type, method_id)?;
    let identity_id = require_recent_sign_in(state, auth).await?;
    state
        .auth_service
        .remove_credential(identity_id, &credential)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize)]
pub struct PrimaryCredential {
    pub method_type: String,
    pub method_id: String,
}

#[derive(Debug, Serialize)]
pub struct SetPrimaryResponse {
    pub message: String,
    pub primary: PrimaryCredential,
}

/// PUT /v1/credentials/:method_type/:method_id/primary
pub async fn set_primary_credential(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Path((method_type, method_id)): Path<(String, String)>,
) -> Result<Json<SetPrimaryResponse>, ApiError> {
    set_primary(&state, &auth, &method_type, &method_id).await
}

/// PUT /v1/credentials/oauth/:provider/primary
pub async fn set_primary_oauth_credential(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Path(provider): Path<String>,
) -> Result<Json<SetPrimaryResponse>, ApiError> {
    set_primary(&state, &auth, "oauth", &provider).await
}

async fn set_primary(
    state: &AppState,
    auth: &AuthenticatedUser,
    method_type: &str,
    method_id: &str,
) -> Result<Json<SetPrimaryResponse>, ApiError> {
    let credential = credential_from_path(method_type, method_id)?;
    let identity_id = require_recent_sign_in(state, auth).await?;
    let primary = state
        .auth_service
        .set_primary_credential(identity_id, &credential)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;
    Ok(Json(SetPrimaryResponse {
        message: "Primary credential updated".to_string(),
        primary: PrimaryCredential {
            method_type: primary.credential_type.as_str().to_string(),
            method_id: primary.identifier,
        },
    }))
}
