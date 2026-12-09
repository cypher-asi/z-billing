use axum::{
    extract::{Path, State},
    response::Json,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;
use zid_identity_core::{
    CreateIdentityRequest as CoreCreateIdentityRequest, FreezeReason, IdentityCore, IdentityStatus,
    MachineKey, RecoveryRequest, RotationRequest,
};
use zid_sessions::SessionManager;

use crate::validation::{ensure_max_len, MAX_NAME_LENGTH};
use crate::{
    error::{ApiError, MapServiceErr},
    extractors::{AuthenticatedUser, JsonWithErrors},
    state::AppState,
};

use super::helpers::{
    format_timestamp_rfc3339, parse_approvals, parse_capabilities, parse_hex_bytes,
    parse_hex_machine_public_key, parse_hex_signature, parse_hex_verifying_key,
    require_self_sovereign,
};

// ============================================================================
// Request/Response Types
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct CreateIdentityRequest {
    pub identity_id: Uuid,
    pub identity_signing_public_key: String, // hex
    pub authorization_signature: String,     // hex
    pub machine_key: MachineKeyRequest,
    pub namespace_name: String,
    pub created_at: u64, // Unix timestamp - must match the timestamp used to create the signature
}

#[derive(Debug, Deserialize)]
pub struct MachineKeyRequest {
    pub machine_id: Uuid,
    /// Encoded zid machine public key (hex)
    pub public_key: String,
    pub capabilities: Vec<String>,
    pub device_name: String,
    pub device_platform: String,
}

impl MachineKeyRequest {
    /// Build the machine record this request describes.
    pub(crate) fn to_machine_key(
        &self,
        identity_id: Uuid,
        created_at: u64,
    ) -> Result<MachineKey, ApiError> {
        Ok(MachineKey {
            machine_id: self.machine_id,
            identity_id,
            namespace_id: identity_id, // Personal namespace
            public_key: parse_hex_machine_public_key(&self.public_key)?,
            capabilities: parse_capabilities(&self.capabilities)?,
            epoch: 0,
            created_at,
            expires_at: None,
            last_used_at: None,
            device_name: self.device_name.clone(),
            device_platform: self.device_platform.clone(),
            revoked: false,
            revoked_at: None,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct CreateIdentityResponse {
    pub identity_id: Uuid,
    pub machine_id: Uuid,
    pub namespace_id: Uuid,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct GetIdentityResponse {
    pub identity_id: Uuid,
    pub identity_signing_public_key: String,
    pub status: String,
    pub created_at: String,
}

/// Body of POST /v1/identity/freeze. Each approval signs
/// `zid_identity_core::freeze_approval_message` for `approval_timestamp`.
#[derive(Debug, Deserialize)]
pub struct FreezeCeremonyRequest {
    #[serde(default)]
    pub approver_machine_ids: Vec<Uuid>,
    #[serde(default)]
    pub approval_signatures: Vec<String>, // hex
    /// Unix timestamp every approval signs; required with approvals.
    #[serde(default)]
    pub approval_timestamp: Option<u64>,
    pub reason: String,
}

/// Body of POST /v1/identity/unfreeze. Needs no session (a frozen identity
/// cannot have one): the approvals, each over
/// `zid_identity_core::unfreeze_approval_message` for `approval_timestamp`,
/// are the only authorization.
#[derive(Debug, Deserialize)]
pub struct UnfreezeCeremonyRequest {
    /// The frozen identity.
    pub identity_id: Uuid,
    #[serde(default)]
    pub approver_machine_ids: Vec<Uuid>,
    #[serde(default)]
    pub approval_signatures: Vec<String>, // hex
    /// Unix timestamp every approval signs.
    #[serde(default)]
    pub approval_timestamp: Option<u64>,
}

/// Body of POST /v1/identity/recovery. Needs no session: `signature` is the
/// identity key's signature over the recovery message (see
/// `zid_identity_core` recovery docs), which is the only authorization.
#[derive(Debug, Deserialize)]
pub struct RecoveryCeremonyRequest {
    /// The identity to recover; it keeps this ID.
    pub identity_id: Uuid,
    /// The new machine, keyed from a fresh device root.
    pub machine_key: MachineKeyRequest,
    /// Unix timestamp covered by the signature.
    pub timestamp: u64,
    /// Random 32-byte nonce covered by the signature (hex).
    pub nonce: String,
    /// Identity signature (hex).
    pub signature: String,
}

#[derive(Debug, Serialize)]
pub struct RecoveryResponse {
    pub identity_id: Uuid,
    pub machine_id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct RotationCeremonyRequest {
    pub new_identity_signing_public_key: String, // hex
    /// Signature from current identity signing key proving authorization
    pub rotation_signature: String, // hex from current identity signing key
    #[serde(default)]
    pub approver_machine_ids: Vec<Uuid>,
    #[serde(default)]
    pub approval_signatures: Vec<String>, // hex
    /// Unix timestamp every approval signs; required with approvals.
    #[serde(default)]
    pub approval_timestamp: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct CeremonyResponse {
    pub success: bool,
    pub message: String,
}

// ============================================================================
// Handlers
// ============================================================================

/// POST /v1/identity
pub async fn create_identity(
    State(state): State<Arc<AppState>>,
    JsonWithErrors(req): JsonWithErrors<CreateIdentityRequest>,
) -> Result<Json<CreateIdentityResponse>, ApiError> {
    ensure_max_len("namespace_name", &req.namespace_name, MAX_NAME_LENGTH)?;
    let identity_signing_public_key = parse_hex_verifying_key(&req.identity_signing_public_key)?;
    let authorization_signature = parse_hex_signature(&req.authorization_signature)?;
    // The client-provided timestamp is part of the signed message.
    let machine_key = req
        .machine_key
        .to_machine_key(req.identity_id, req.created_at)?;

    // Create identity request
    let create_request = CoreCreateIdentityRequest {
        identity_id: req.identity_id,
        identity_signing_public_key,
        machine_key,
        authorization_signature,
        namespace_name: Some(req.namespace_name),
        created_at: req.created_at, // Use client-provided timestamp for signature verification
    };

    // Create identity
    let identity = state
        .identity_service
        .create_identity(create_request)
        .await
        .map_svc_err()?;

    // Personal namespace has same ID as identity
    let namespace_id = req.identity_id;

    Ok(Json(CreateIdentityResponse {
        identity_id: identity.identity_id,
        machine_id: req.machine_key.machine_id,
        namespace_id,
        created_at: format_timestamp_rfc3339(identity.created_at)?,
    }))
}

/// GET /v1/identity — returns the authenticated caller's identity
pub async fn get_current_identity(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
) -> Result<Json<GetIdentityResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    get_identity_inner(&state, identity_id).await
}

/// GET /v1/identity/:identity_id
///
/// Only the caller's own identity: any other id answers 404 exactly as an
/// unknown one does, so the endpoint neither reveals other identities'
/// status, key and age nor whether an id exists.
pub async fn get_identity(
    State(state): State<Arc<AppState>>,
    Path(identity_id): Path<Uuid>,
    auth: AuthenticatedUser,
) -> Result<Json<GetIdentityResponse>, ApiError> {
    if identity_id != auth.claims.identity_id()? {
        let not_found = zid_identity_core::IdentityCoreError::NotFound(identity_id);
        return Err(ApiError::NotFound(not_found.to_string()));
    }
    get_identity_inner(&state, identity_id).await
}

async fn get_identity_inner(
    state: &AppState,
    identity_id: Uuid,
) -> Result<Json<GetIdentityResponse>, ApiError> {
    let identity = state
        .identity_service
        .get_identity(identity_id)
        .await
        .map_svc_err()?;

    let status_str = match identity.status {
        IdentityStatus::Active => "active",
        IdentityStatus::Disabled => "disabled",
        IdentityStatus::Frozen => "frozen",
        IdentityStatus::Deleted => "deleted",
    };

    Ok(Json(GetIdentityResponse {
        identity_id: identity.identity_id,
        identity_signing_public_key: hex::encode(identity.identity_signing_public_key),
        status: status_str.to_string(),
        created_at: format_timestamp_rfc3339(identity.created_at)?,
    }))
}

/// POST /v1/identity/freeze
pub async fn freeze_identity(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Json(req): Json<FreezeCeremonyRequest>,
) -> Result<Json<CeremonyResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;

    // Check tier - freeze requires self-sovereign
    let identity = state
        .identity_service
        .get_identity(identity_id)
        .await
        .map_svc_err()?;

    require_self_sovereign(&identity, "Freeze ceremony")?;

    let freeze_reason = parse_freeze_reason(&req.reason);
    // Every freeze needs one signed approval from an active machine of the
    // identity (identity-core enforces it); see its ceremony docs.
    let approvals = parse_approvals(
        &req.approver_machine_ids,
        &req.approval_signatures,
        req.approval_timestamp,
    )?;

    state
        .identity_service
        .freeze_identity(identity_id, freeze_reason, approvals)
        .await
        .map_svc_err()?;
    // The status flips first, so no new session can start; then the live
    // ones end. Introspection and refresh refuse a frozen identity anyway.
    state
        .session_service
        .revoke_all_sessions(identity_id)
        .await
        .map_svc_err()?;

    Ok(Json(CeremonyResponse {
        success: true,
        message: "Identity frozen successfully".to_string(),
    }))
}

fn parse_freeze_reason(reason: &str) -> FreezeReason {
    match reason {
        "security_incident" => FreezeReason::SecurityIncident,
        "suspicious_activity" => FreezeReason::SuspiciousActivity,
        "user_requested" => FreezeReason::UserRequested,
        _ => FreezeReason::Administrative,
    }
}

/// POST /v1/identity/unfreeze (no session; see [`UnfreezeCeremonyRequest`])
pub async fn unfreeze_identity(
    State(state): State<Arc<AppState>>,
    Json(req): Json<UnfreezeCeremonyRequest>,
) -> Result<Json<CeremonyResponse>, ApiError> {
    let identity_id = req.identity_id;

    // Check tier - unfreeze requires self-sovereign
    let identity = state
        .identity_service
        .get_identity(identity_id)
        .await
        .map_svc_err()?;

    require_self_sovereign(&identity, "Unfreeze ceremony")?;

    let approvals = parse_approvals(
        &req.approver_machine_ids,
        &req.approval_signatures,
        req.approval_timestamp,
    )?;

    // Execute unfreeze ceremony
    state
        .identity_service
        .unfreeze_identity(identity_id, approvals)
        .await
        .map_svc_err()?;

    Ok(Json(CeremonyResponse {
        success: true,
        message: "Identity unfrozen successfully".to_string(),
    }))
}

/// POST /v1/identity/recovery (no session; authorized by the identity key)
pub async fn recovery_ceremony(
    State(state): State<Arc<AppState>>,
    JsonWithErrors(req): JsonWithErrors<RecoveryCeremonyRequest>,
) -> Result<Json<RecoveryResponse>, ApiError> {
    let nonce: [u8; 32] = parse_hex_bytes(&req.nonce, 32, "nonce")?
        .try_into()
        .map_err(|_| ApiError::InvalidRequest("Invalid nonce size".to_string()))?;
    let request = RecoveryRequest {
        identity_id: req.identity_id,
        machine_key: req
            .machine_key
            .to_machine_key(req.identity_id, req.timestamp)?,
        timestamp: req.timestamp,
        nonce,
        signature: parse_hex_signature(&req.signature)?,
    };

    let machine_id = state
        .identity_service
        .recover_identity(request)
        .await
        .map_svc_err()?;

    Ok(Json(RecoveryResponse {
        identity_id: req.identity_id,
        machine_id,
    }))
}

/// POST /v1/identity/rotation
pub async fn rotation_ceremony(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    Json(req): Json<RotationCeremonyRequest>,
) -> Result<Json<CeremonyResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;

    // Check tier - rotation ceremony requires self-sovereign
    let identity = state
        .identity_service
        .get_identity(identity_id)
        .await
        .map_svc_err()?;

    require_self_sovereign(&identity, "Rotation ceremony")?;

    let new_identity_signing_public_key =
        parse_hex_verifying_key(&req.new_identity_signing_public_key)?;

    // Rotation signature from the current identity signing key
    let rotation_signature_bytes = parse_hex_signature(&req.rotation_signature)?;

    verify_rotation_signature(
        identity_id,
        &identity.identity_signing_public_key,
        &new_identity_signing_public_key,
        &rotation_signature_bytes,
    )?;

    let approvals = parse_approvals(
        &req.approver_machine_ids,
        &req.approval_signatures,
        req.approval_timestamp,
    )?;

    // Create rotation request
    let rotation_request = RotationRequest {
        identity_id,
        new_identity_signing_public_key,
        approvals,
        new_machines: Vec::new(), // TODO: Should come from request
    };

    // Execute rotation ceremony
    state
        .identity_service
        .rotate_neural_key(rotation_request)
        .await
        .map_svc_err()?;

    Ok(Json(CeremonyResponse {
        success: true,
        message: "Identity signing key rotated successfully".to_string(),
    }))
}

fn verify_rotation_signature(
    identity_id: Uuid,
    identity_signing_public_key: &[u8],
    new_identity_signing_public_key: &[u8],
    rotation_signature: &[u8],
) -> Result<(), ApiError> {
    let mut message = Vec::with_capacity(6 + 16 + new_identity_signing_public_key.len());
    message.extend_from_slice(b"rotate");
    message.extend_from_slice(identity_id.as_bytes());
    message.extend_from_slice(new_identity_signing_public_key);

    zid_crypto::verify_identity_signature(
        identity_signing_public_key,
        zid_crypto::SignaturePurpose::IdentityRotation,
        &message,
        rotation_signature,
    )
    .map_err(|_| ApiError::InvalidSignature)
}
