//! Namespace invite API handlers.
//!
//! Owners and admins invite an identity with
//! `POST /v1/namespaces/:namespace_id/members`; the identity becomes a
//! member only when it accepts. The invite answer is the same whether or
//! not the invited identity exists.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Json,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;
use zid_identity_core::{IdentityCore, NamespaceInvite};

use crate::{
    error::{ApiError, MapServiceErr},
    extractors::AuthenticatedUser,
    state::AppState,
};

use super::helpers::format_timestamp_rfc3339;
use super::namespaces::{parse_role, role_to_string, MemberResponse};

#[derive(Debug, Deserialize)]
pub struct InviteMemberRequest {
    pub identity_id: Uuid,
    pub role: String,
}

#[derive(Debug, Serialize)]
pub struct InviteResponse {
    pub namespace_id: Uuid,
    /// Name of the namespace; only in the invitee's own invite list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace_name: Option<String>,
    pub identity_id: Uuid,
    pub role: String,
    pub invited_by: Uuid,
    pub created_at: String,
    pub expires_at: String,
}

#[derive(Debug, Serialize)]
pub struct ListInvitesResponse {
    pub invites: Vec<InviteResponse>,
}

fn invite_response(
    invite: NamespaceInvite,
    namespace_name: Option<String>,
) -> Result<InviteResponse, ApiError> {
    Ok(InviteResponse {
        namespace_id: invite.namespace_id,
        namespace_name,
        identity_id: invite.identity_id,
        role: role_to_string(invite.role),
        invited_by: invite.invited_by,
        created_at: format_timestamp_rfc3339(invite.created_at)?,
        expires_at: format_timestamp_rfc3339(invite.expires_at)?,
    })
}

/// POST /v1/namespaces/:namespace_id/members - Invite an identity
pub async fn invite_member(
    State(state): State<Arc<AppState>>,
    Path(namespace_id): Path<Uuid>,
    auth: AuthenticatedUser,
    Json(req): Json<InviteMemberRequest>,
) -> Result<(StatusCode, Json<InviteResponse>), ApiError> {
    let requester_id = auth.claims.identity_id()?;
    let role = parse_role(&req.role)?;

    let invite = state
        .identity_service
        .invite_namespace_member(namespace_id, req.identity_id, role, requester_id)
        .await
        .map_svc_err()?;

    Ok((StatusCode::ACCEPTED, Json(invite_response(invite, None)?)))
}

/// GET /v1/namespace-invites - The caller's pending invites
pub async fn list_invites(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
) -> Result<Json<ListInvitesResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;

    let invites = state
        .identity_service
        .list_namespace_invites(identity_id)
        .await
        .map_svc_err()?;

    let invites = invites
        .into_iter()
        .map(|(invite, namespace)| invite_response(invite, Some(namespace.name)))
        .collect::<Result<Vec<_>, ApiError>>()?;
    Ok(Json(ListInvitesResponse { invites }))
}

/// POST /v1/namespaces/:namespace_id/invites/accept - Accept the caller's invite
pub async fn accept_invite(
    State(state): State<Arc<AppState>>,
    Path(namespace_id): Path<Uuid>,
    auth: AuthenticatedUser,
) -> Result<(StatusCode, Json<MemberResponse>), ApiError> {
    let identity_id = auth.claims.identity_id()?;

    let membership = state
        .identity_service
        .accept_namespace_invite(namespace_id, identity_id)
        .await
        .map_svc_err()?;

    Ok((
        StatusCode::CREATED,
        Json(MemberResponse {
            identity_id: membership.identity_id,
            namespace_id: membership.namespace_id,
            role: role_to_string(membership.role),
            joined_at: format_timestamp_rfc3339(membership.joined_at)?,
        }),
    ))
}

/// POST /v1/namespaces/:namespace_id/invites/decline - Decline the caller's invite
pub async fn decline_invite(
    State(state): State<Arc<AppState>>,
    Path(namespace_id): Path<Uuid>,
    auth: AuthenticatedUser,
) -> Result<StatusCode, ApiError> {
    let identity_id = auth.claims.identity_id()?;

    state
        .identity_service
        .decline_namespace_invite(namespace_id, identity_id)
        .await
        .map_svc_err()?;

    Ok(StatusCode::NO_CONTENT)
}
