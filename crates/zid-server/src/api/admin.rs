//! Admin routes (`/v1/admin/*`), all behind [`AdminUser`].
//!
//! Every call is logged at `info` with the admin's identity, the action and
//! its target. Errors from the services keep their usual mapping.

use axum::{
    extract::{Path, State},
    Json,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_integrations::{
    Integrations, RegisterServiceRequest as CoreRegisterServiceRequest, Scope, WebhookConfig,
};
use zid_sessions::SessionManager;

use crate::validation::{ensure_max_len, MAX_NAME_LENGTH, MAX_OAUTH_FIELD_LENGTH};
use crate::{
    error::{map_service_error, ApiError},
    extractors::AdminUser,
    state::AppState,
};

/// Body of the admin routes that only report success.
#[derive(Debug, Serialize)]
pub struct AdminOk {
    pub ok: bool,
}

fn ok() -> Json<AdminOk> {
    Json(AdminOk { ok: true })
}

fn audit(admin: &AdminUser, action: &str, target: Uuid) {
    tracing::info!(admin = %admin.identity_id, action, %target, "Admin action");
}

fn internal(error: impl std::fmt::Display) -> ApiError {
    ApiError::Internal(anyhow::anyhow!("{error}"))
}

/// Map integrations errors to HTTP: unknown is 404, revoked is 409, invalid
/// input is 400, the rest 500.
fn integrations_error(error: zid_integrations::Error) -> ApiError {
    use zid_integrations::Error;
    match error {
        Error::UnknownService => ApiError::NotFound("Integration service not found".to_string()),
        Error::ServiceRevoked => ApiError::Conflict("Integration service is revoked".to_string()),
        Error::ServiceNameTooLong
        | Error::TooManyNamespaces
        | Error::InvalidWebhookUrl(_)
        | Error::InvalidNamespaceFilter
        | Error::InvalidScope => ApiError::InvalidRequest(error.to_string()),
        other => internal(other),
    }
}

/// POST /v1/admin/identities/:id/disable: the identity can no longer sign in
/// or refresh, and every session it has is revoked.
pub async fn disable_identity(
    State(state): State<Arc<AppState>>,
    admin: AdminUser,
    Path(identity_id): Path<Uuid>,
) -> Result<Json<AdminOk>, ApiError> {
    audit(&admin, "disable_identity", identity_id);
    state
        .identity_service
        .disable_identity(identity_id)
        .await
        .map_err(|e| map_service_error(e.into()))?;
    // The status flips first, so no new session can start (create and
    // refresh require an active identity); then the live ones end. Disabling
    // again retries a revocation that failed here.
    state
        .session_service
        .revoke_all_sessions(identity_id)
        .await
        .map_err(|e| map_service_error(e.into()))?;
    Ok(ok())
}

/// POST /v1/admin/identities/:id/enable
pub async fn enable_identity(
    State(state): State<Arc<AppState>>,
    admin: AdminUser,
    Path(identity_id): Path<Uuid>,
) -> Result<Json<AdminOk>, ApiError> {
    audit(&admin, "enable_identity", identity_id);
    state
        .identity_service
        .enable_identity(identity_id)
        .await
        .map_err(|e| map_service_error(e.into()))?;
    Ok(ok())
}

/// POST /v1/admin/token-families/:id/revoke
pub async fn revoke_token_family(
    State(state): State<Arc<AppState>>,
    admin: AdminUser,
    Path(token_family_id): Path<Uuid>,
) -> Result<Json<AdminOk>, ApiError> {
    audit(&admin, "revoke_token_family", token_family_id);
    state
        .session_service
        .revoke_token_family(token_family_id)
        .await
        .map_err(internal)?;
    Ok(ok())
}

/// Answer of a forced signing-key rotation.
#[derive(Debug, Serialize)]
pub struct RotatedKey {
    pub kid: String,
}

/// POST /v1/admin/signing-keys/rotate (forced; the cron does scheduled ones)
pub async fn rotate_signing_key(
    State(state): State<Arc<AppState>>,
    admin: AdminUser,
) -> Result<Json<RotatedKey>, ApiError> {
    audit(&admin, "rotate_signing_key", Uuid::nil());
    let kid = state
        .session_service
        .rotate_signing_key()
        .await
        .map_err(internal)?;
    Ok(Json(RotatedKey { kid }))
}

/// Webhook settings in admin requests; `secret` is 32 bytes, hex.
#[derive(Debug, Deserialize)]
pub struct WebhookRequest {
    pub url: String,
    pub secret: String,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

fn enabled_by_default() -> bool {
    true
}

impl WebhookRequest {
    fn into_config(self) -> Result<WebhookConfig, ApiError> {
        ensure_max_len("webhook.url", &self.url, MAX_OAUTH_FIELD_LENGTH)?;
        let bytes = hex::decode(self.secret.trim())
            .map_err(|_| ApiError::InvalidRequest("Webhook secret must be hex".to_string()))?;
        let secret: [u8; 32] = bytes
            .try_into()
            .map_err(|_| ApiError::InvalidRequest("Webhook secret must be 32 bytes".to_string()))?;
        Ok(WebhookConfig {
            url: self.url,
            secret,
            enabled: self.enabled,
        })
    }
}

/// Body of `POST /v1/admin/integrations`.
#[derive(Debug, Deserialize)]
pub struct RegisterIntegrationRequest {
    pub service_name: String,
    /// `events:machine_revoked`, `events:session_revoked`,
    /// `events:identity_frozen`, `auth:introspect`
    pub scopes: Vec<String>,
    /// Namespaces whose events the service receives; required (non-empty)
    /// unless `all_namespaces` is true.
    #[serde(default)]
    pub namespace_filter: Vec<Uuid>,
    /// Grant every namespace instead of a list (default false).
    #[serde(default)]
    pub all_namespaces: bool,
    pub webhook: Option<WebhookRequest>,
}

/// A newly issued API key, shown this once.
#[derive(Debug, Serialize)]
pub struct IssuedKey {
    pub service_id: Uuid,
    pub api_key: String,
}

/// POST /v1/admin/integrations: register a service and issue its first key.
pub async fn register_integration(
    State(state): State<Arc<AppState>>,
    admin: AdminUser,
    Json(req): Json<RegisterIntegrationRequest>,
) -> Result<Json<IssuedKey>, ApiError> {
    ensure_max_len("service_name", &req.service_name, MAX_NAME_LENGTH)?;
    let request = CoreRegisterServiceRequest {
        service_name: req.service_name,
        namespace_filter: req.namespace_filter,
        all_namespaces: req.all_namespaces,
        scopes: parse_scopes(&req.scopes)?,
        webhook_config: req.webhook.map(WebhookRequest::into_config).transpose()?,
    };
    let integrations = &state.integrations_service;
    let service_id = integrations
        .register_service(request)
        .await
        .map_err(integrations_error)?;
    audit(&admin, "register_integration", service_id);
    let api_key = integrations
        .issue_api_key(service_id, 0)
        .await
        .map_err(integrations_error)?;
    Ok(Json(IssuedKey {
        service_id,
        api_key,
    }))
}

/// Body of `POST /v1/admin/integrations/:id/keys`.
#[derive(Debug, Default, Deserialize)]
pub struct RotateKeyRequest {
    /// How long older keys keep working (seconds, at most 24 h).
    #[serde(default)]
    pub grace_seconds: u64,
}

/// POST /v1/admin/integrations/:id/keys: issue a new key; older keys end
/// after the grace period.
pub async fn rotate_integration_key(
    State(state): State<Arc<AppState>>,
    admin: AdminUser,
    Path(service_id): Path<Uuid>,
    body: Option<Json<RotateKeyRequest>>,
) -> Result<Json<IssuedKey>, ApiError> {
    audit(&admin, "rotate_integration_key", service_id);
    let grace = body.map(|Json(body)| body.grace_seconds).unwrap_or(0);
    let api_key = state
        .integrations_service
        .issue_api_key(service_id, grace)
        .await
        .map_err(integrations_error)?;
    Ok(Json(IssuedKey {
        service_id,
        api_key,
    }))
}

/// POST /v1/admin/integrations/:id/revoke
pub async fn revoke_integration(
    State(state): State<Arc<AppState>>,
    admin: AdminUser,
    Path(service_id): Path<Uuid>,
) -> Result<Json<AdminOk>, ApiError> {
    audit(&admin, "revoke_integration", service_id);
    state
        .integrations_service
        .revoke_service(service_id)
        .await
        .map_err(integrations_error)?;
    Ok(ok())
}

/// PUT /v1/admin/integrations/:id/webhook (`null` removes the webhook)
pub async fn update_integration_webhook(
    State(state): State<Arc<AppState>>,
    admin: AdminUser,
    Path(service_id): Path<Uuid>,
    Json(webhook): Json<Option<WebhookRequest>>,
) -> Result<Json<AdminOk>, ApiError> {
    audit(&admin, "update_integration_webhook", service_id);
    let config = webhook.map(WebhookRequest::into_config).transpose()?;
    state
        .integrations_service
        .update_webhook_config(service_id, config)
        .await
        .map_err(integrations_error)?;
    Ok(ok())
}

/// Parse scope names; at least one is required.
fn parse_scopes(names: &[String]) -> Result<Vec<Scope>, ApiError> {
    let scopes = names
        .iter()
        .map(|name| match name.as_str() {
            "events:machine_revoked" => Ok(Scope::EventsMachineRevoked),
            "events:session_revoked" => Ok(Scope::EventsSessionRevoked),
            "events:identity_frozen" => Ok(Scope::EventsIdentityFrozen),
            "auth:introspect" => Ok(Scope::AuthIntrospect),
            other => Err(ApiError::InvalidRequest(format!(
                "Invalid scope: {other}. Valid scopes: events:machine_revoked, \
                 events:session_revoked, events:identity_frozen, auth:introspect"
            ))),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if scopes.is_empty() {
        return Err(ApiError::InvalidRequest(
            "At least one scope must be specified".to_string(),
        ));
    }
    Ok(scopes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_parse_and_reject_unknown_names() {
        let names = [
            "events:machine_revoked".to_string(),
            "auth:introspect".to_string(),
        ];
        assert_eq!(
            parse_scopes(&names).unwrap(),
            vec![Scope::EventsMachineRevoked, Scope::AuthIntrospect]
        );
        assert!(parse_scopes(&[]).is_err());
        assert!(parse_scopes(&["admin".to_string()]).is_err());
    }

    #[test]
    fn webhook_secret_must_be_32_hex_bytes() {
        let request = |secret: &str| WebhookRequest {
            url: "https://hooks.example/zid".to_string(),
            secret: secret.to_string(),
            enabled: true,
        };
        assert!(request(&"ab".repeat(32)).into_config().is_ok());
        assert!(request(&"ab".repeat(31)).into_config().is_err());
        assert!(request("zz").into_config().is_err());
    }
}
