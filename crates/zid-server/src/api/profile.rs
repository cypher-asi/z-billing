//! Profile of the signed-in identity, and public avatar images.
//!
//! - `GET /v1/profile`, `PATCH /v1/profile`: the caller's own profile only.
//! - `PUT /v1/profile/avatar`: the body is the image file itself (any or no
//!   `Content-Type`; the type is read from the bytes), at most
//!   [`MAX_AVATAR_BYTES`]. `DELETE /v1/profile/avatar` removes it.
//! - `GET /v1/avatars/:avatar_id`: public, so the link works in an `<img>`
//!   without a token. Ids are random and new per upload, so a link is
//!   unguessable, its image never changes (cached as immutable) and it
//!   stops working once the avatar is replaced or removed.
//!
//! `avatar_url` is absolute, built from `APP_BASE_URL`: the hosted web app
//! and the API share one origin, so that is also the API's public origin.

use axum::{
    body::Bytes,
    extract::{rejection::BytesRejection, DefaultBodyLimit, Path, State},
    http::{header, HeaderName, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::{get, put},
    Router,
};
use serde::{Deserialize, Deserializer, Serialize};
use std::sync::Arc;
use uuid::Uuid;
use zid_identity_core::profile::MAX_AVATAR_BYTES;
use zid_identity_core::{FieldUpdate, Profile, ProfileUpdate};

use super::helpers::format_timestamp_rfc3339;
use crate::{
    error::{ApiError, MapServiceErr},
    extractors::{AuthenticatedUser, JsonWithErrors},
    state::AppState,
};

/// An avatar id names one image forever, so clients may keep it a year.
const AVATAR_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

/// Profile routes, merged into the API router.
pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/profile", get(get_profile).patch(update_profile))
        .route(
            "/v1/profile/avatar",
            put(upload_avatar)
                .delete(remove_avatar)
                // Replaces the router-wide limit for this route only.
                .layer(DefaultBodyLimit::max(MAX_AVATAR_BYTES)),
        )
        .route("/v1/avatars/:avatar_id", get(get_avatar))
}

/// A profile as the API returns it. Every field is always present.
#[derive(Debug, Serialize)]
pub struct ProfileResponse {
    pub identity_id: Uuid,
    pub name: Option<String>,
    pub bio: Option<String>,
    pub status: Option<String>,
    /// Absolute link to the image, usable directly in an `<img>`
    pub avatar_url: Option<String>,
    /// RFC 3339 time of the last change; `null` if never edited
    pub updated_at: Option<String>,
}

/// Body of `PATCH /v1/profile`: an absent field is kept, `null` or a
/// blank string clears it, a string sets it (trimmed).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateProfileRequest {
    #[serde(default, deserialize_with = "present")]
    pub name: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub bio: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub status: Option<Option<String>>,
}

/// Tells a field sent as `null` (`Some(None)`) from an absent one (`None`).
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

fn field_update(value: Option<Option<String>>) -> FieldUpdate {
    match value {
        None => FieldUpdate::Keep,
        Some(None) => FieldUpdate::Clear,
        Some(Some(value)) => FieldUpdate::Set(value),
    }
}

impl From<UpdateProfileRequest> for ProfileUpdate {
    fn from(request: UpdateProfileRequest) -> Self {
        ProfileUpdate {
            name: field_update(request.name),
            bio: field_update(request.bio),
            status: field_update(request.status),
        }
    }
}

/// GET /v1/profile
pub async fn get_profile(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
) -> Result<Json<ProfileResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    let service = &state.identity_service;
    let profile = service.get_profile(identity_id).await.map_svc_err()?;
    profile_response(&state, identity_id, profile).map(Json)
}

/// PATCH /v1/profile
pub async fn update_profile(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    JsonWithErrors(request): JsonWithErrors<UpdateProfileRequest>,
) -> Result<Json<ProfileResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    let profile = state
        .identity_service
        .update_profile(identity_id, request.into())
        .await
        .map_svc_err()?;
    profile_response(&state, identity_id, profile).map(Json)
}

/// PUT /v1/profile/avatar (body: the image file)
pub async fn upload_avatar(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<ProfileResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    let bytes = body.map_err(body_error)?;
    let profile = state
        .identity_service
        .set_avatar(identity_id, bytes.to_vec())
        .await
        .map_svc_err()?;
    profile_response(&state, identity_id, profile).map(Json)
}

/// DELETE /v1/profile/avatar
pub async fn remove_avatar(
    State(state): State<Arc<AppState>>,
    auth: AuthenticatedUser,
) -> Result<Json<ProfileResponse>, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    let service = &state.identity_service;
    let profile = service.remove_avatar(identity_id).await.map_svc_err()?;
    profile_response(&state, identity_id, profile).map(Json)
}

/// GET /v1/avatars/:avatar_id (no authentication). An id that is not a
/// UUID answers 404 like an unknown one.
pub async fn get_avatar(
    State(state): State<Arc<AppState>>,
    Path(avatar_id): Path<String>,
) -> Result<Response, ApiError> {
    let not_found = || ApiError::NotFound("Avatar not found".to_string());
    let avatar_id = Uuid::parse_str(&avatar_id).map_err(|_| not_found())?;
    let image = state
        .identity_service
        .get_avatar_image(avatar_id)
        .await
        .map_svc_err()?
        .ok_or_else(not_found)?;
    let headers = [
        (header::CONTENT_TYPE, image.image_type.mime_type()),
        (header::CACHE_CONTROL, AVATAR_CACHE_CONTROL),
        // Other origins may embed it (e.g. pages with COEP).
        (
            HeaderName::from_static("cross-origin-resource-policy"),
            "cross-origin",
        ),
    ];
    Ok((headers, image.bytes).into_response())
}

/// A body read failure: over the route's limit, or unreadable.
fn body_error(rejection: BytesRejection) -> ApiError {
    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return ApiError::PayloadTooLarge(format!(
            "The avatar image is too large (max {MAX_AVATAR_BYTES} bytes)"
        ));
    }
    ApiError::InvalidRequest("Failed to read the request body".to_string())
}

fn profile_response(
    state: &AppState,
    identity_id: Uuid,
    profile: Profile,
) -> Result<ProfileResponse, ApiError> {
    let base = state.config.email.app_base_url.trim_end_matches('/');
    let updated_at = match profile.updated_at {
        0 => None,
        at => Some(format_timestamp_rfc3339(at)?),
    };
    Ok(ProfileResponse {
        identity_id,
        name: profile.name,
        bio: profile.bio,
        status: profile.status,
        avatar_url: profile
            .avatar
            .map(|avatar| format!("{base}/v1/avatars/{}", avatar.avatar_id)),
        updated_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(body: &str) -> Result<ProfileUpdate, serde_json::Error> {
        serde_json::from_str::<UpdateProfileRequest>(body).map(Into::into)
    }

    #[test]
    fn absent_null_and_string_fields_map_to_updates() {
        let update = parse(r#"{"name": "Ada", "bio": null}"#).unwrap();
        assert_eq!(update.name, FieldUpdate::Set("Ada".to_string()));
        assert_eq!(update.bio, FieldUpdate::Clear);
        assert_eq!(update.status, FieldUpdate::Keep);
        assert!(parse("{}").unwrap().is_noop());
    }

    #[test]
    fn unknown_and_mistyped_fields_are_refused() {
        assert!(parse(r#"{"avatar_url": "x"}"#).is_err());
        assert!(parse(r#"{"name": 5}"#).is_err());
    }
}
