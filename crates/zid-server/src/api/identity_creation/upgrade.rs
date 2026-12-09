//! Tier status and the managed-to-self-custody upgrade.

use axum::{extract::State, response::Json};
use std::sync::Arc;
use zid_identity_core::REAUTH_MAX_AGE_SECS;
use zid_sessions::SessionManager;

use super::helpers::parse_hex_32;
use super::types::{TierStatusResponse, UpgradeIdentityRequest, UpgradeIdentityResponse};
use crate::api::helpers::{
    format_timestamp_rfc3339, parse_hex_signature, parse_hex_verifying_key, require_verified_email,
};
use crate::{
    error::{ApiError, MapServiceErr},
    extractors::{AuthenticatedUser, JsonWithErrors},
    state::AppState,
};

const VERIFY_EMAIL_REQUIREMENT: &str = "Verify your email address";
const UPGRADE_DONE_MESSAGE: &str = "Your identity is now self-custody: only your Neural Key \
     can sign for it. Back up your Neural Key shards, then sign in with your new device.";

/// GET /v1/identity/tier - Get tier status
pub async fn get_tier_status(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
) -> Result<Json<TierStatusResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    let auth_methods_count = state
        .auth_service
        .get_auth_method_count(identity_id)
        .await
        .map_svc_err()?;
    let mut status = state
        .identity_service
        .get_tier_status(identity_id, auth_methods_count)
        .await
        .map_svc_err()?;
    if status.can_upgrade && !email_verified(&state, identity_id).await? {
        status.can_upgrade = false;
        status
            .upgrade_requirements
            .push(VERIFY_EMAIL_REQUIREMENT.to_string());
    }
    Ok(Json(TierStatusResponse {
        tier: status.tier.as_str().to_string(),
        auth_methods_count: status.auth_methods_count,
        can_upgrade: status.can_upgrade,
        upgrade_requirements: status.upgrade_requirements,
        reauth_max_age_seconds: REAUTH_MAX_AGE_SECS,
    }))
}

/// Whether the identity's sign-up email (if any) is verified.
async fn email_verified(state: &AppState, identity_id: uuid::Uuid) -> Result<bool, ApiError> {
    match state.auth_service.ensure_email_verified(identity_id).await {
        Ok(()) => Ok(true),
        Err(zid_methods::AuthMethodsError::EmailNotVerified) => Ok(false),
        Err(e) => Err(e).map_svc_err(),
    }
}

/// POST /v1/identity/upgrade - Upgrade a managed identity to self-custody.
///
/// Needs a session started by a sign-in at most `REAUTH_MAX_AGE_SECS` ago:
/// a refreshed token keeps its session's start, so only signing in again
/// re-authenticates.
pub async fn upgrade_identity(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    JsonWithErrors(req): JsonWithErrors<UpgradeIdentityRequest>,
) -> Result<Json<UpgradeIdentityResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    require_verified_email(&state, identity_id).await?;
    let session = state
        .session_service
        .get_session(auth.claims.session_id)
        .await
        .map_svc_err()?;

    let request = zid_identity_core::UpgradeIdentityRequest {
        identity_id,
        new_identity_signing_public_key: parse_hex_verifying_key(&req.new_isk_public)?,
        neural_key_commitment: parse_hex_32(&req.commitment)?,
        new_key_signature: parse_hex_signature(&req.new_isk_signature)?,
        machine_key: req
            .machine_key
            .to_machine_key(identity_id, req.created_at)?,
        machine_authorization_signature: parse_hex_signature(&req.machine_authorization_signature)?,
        authenticated_at: session.created_at,
    };
    let upgraded = state
        .identity_service
        .upgrade_identity(request)
        .await
        .map_svc_err()?;

    let record = upgraded.record;
    Ok(Json(UpgradeIdentityResponse {
        success: true,
        identity_id,
        tier: upgraded.identity.tier.as_str().to_string(),
        identity_signing_public_key: hex::encode(&record.new_public_key),
        machine_id: record.machine_id,
        handover_signature: hex::encode(&record.handover_signature),
        previous_public_key: hex::encode(&record.previous_public_key),
        upgraded_at: format_timestamp_rfc3339(record.upgraded_at)?,
        message: UPGRADE_DONE_MESSAGE.to_string(),
    }))
}
