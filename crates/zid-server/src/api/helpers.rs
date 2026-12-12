//! Shared API helper functions.

use std::sync::Arc;

use super::auth::LoginResponse;
use crate::error::{map_service_error, ApiError, MapServiceErr};
use crate::extractors::AuthenticatedUser;
use crate::state::AppState;
use uuid::Uuid;
use zid_crypto::{
    MachineKeyCapabilities, IDENTITY_VERIFYING_KEY_SIZE, MACHINE_PUBLIC_KEY_SIZE, SIGNATURE_SIZE,
};
use zid_identity_core::{Approval, Identity, IdentityCore, IdentityTier, REAUTH_MAX_AGE_SECS};
use zid_methods::{AuthResult, OAuthProvider};
use zid_sessions::SessionManager;

/// Parse a hex string into a variable-length byte vector with expected size
pub fn parse_hex_bytes(
    hex_str: &str,
    expected_size: usize,
    name: &str,
) -> Result<Vec<u8>, ApiError> {
    let bytes = hex::decode(hex_str)
        .map_err(|_| ApiError::InvalidRequest(format!("Invalid hex encoding for {}", name)))?;
    if bytes.len() != expected_size {
        return Err(ApiError::InvalidRequest(format!(
            "Invalid {} size: expected {} bytes, got {}",
            name,
            expected_size,
            bytes.len()
        )));
    }
    Ok(bytes)
}

/// Parse a hex-encoded zid signature (algorithm tag + ML-DSA-87 signature)
pub fn parse_hex_signature(hex_str: &str) -> Result<Vec<u8>, ApiError> {
    parse_hex_bytes(hex_str, SIGNATURE_SIZE, "signature")
}

/// Parse a hex-encoded zid machine public key
pub fn parse_hex_machine_public_key(hex_str: &str) -> Result<Vec<u8>, ApiError> {
    parse_hex_bytes(hex_str, MACHINE_PUBLIC_KEY_SIZE, "machine public key")
}

/// Parse a hex-encoded zid identity verifying key
pub fn parse_hex_verifying_key(hex_str: &str) -> Result<Vec<u8>, ApiError> {
    parse_hex_bytes(
        hex_str,
        IDENTITY_VERIFYING_KEY_SIZE,
        "identity verifying key",
    )
}

/// Parse capability strings into MachineKeyCapabilities bitflags
pub fn parse_capabilities(caps: &[String]) -> Result<MachineKeyCapabilities, ApiError> {
    let mut result = MachineKeyCapabilities::empty();
    for s in caps {
        match s.as_str() {
            "FULL_DEVICE" => result |= MachineKeyCapabilities::FULL_DEVICE,
            "AUTHENTICATE" => result |= MachineKeyCapabilities::AUTHENTICATE,
            "SIGN" => result |= MachineKeyCapabilities::SIGN,
            "ENCRYPT" => result |= MachineKeyCapabilities::ENCRYPT,
            "SVK_UNWRAP" => result |= MachineKeyCapabilities::SVK_UNWRAP,
            "MLS_MESSAGING" => result |= MachineKeyCapabilities::MLS_MESSAGING,
            "VAULT_OPERATIONS" => result |= MachineKeyCapabilities::VAULT_OPERATIONS,
            "STORE" => result |= MachineKeyCapabilities::STORE,
            "FETCH" => result |= MachineKeyCapabilities::FETCH,
            "SERVICE_MACHINE" => result |= MachineKeyCapabilities::SERVICE_MACHINE,
            _ => {
                return Err(ApiError::InvalidRequest(format!(
                    "Invalid capability: {}",
                    s
                )))
            }
        }
    }
    Ok(result)
}

/// Format a unix timestamp (seconds) as RFC3339.
pub fn format_timestamp_rfc3339(timestamp: u64) -> Result<String, ApiError> {
    Ok(chrono::DateTime::from_timestamp(timestamp as i64, 0)
        .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("Invalid timestamp")))?
        .to_rfc3339())
}

pub fn parse_oauth_provider(provider_str: &str) -> Result<OAuthProvider, ApiError> {
    match provider_str.to_lowercase().as_str() {
        "google" => Ok(OAuthProvider::Google),
        "x" | "twitter" => Ok(OAuthProvider::X),
        // `epic_games` is the provider's own name (`OAuthProvider::as_str`),
        // which clients read back from credential listings and errors.
        "epic" | "epic_games" => Ok(OAuthProvider::EpicGames),
        _ => Err(ApiError::InvalidRequest(format!(
            "Unknown OAuth provider: {}",
            provider_str
        ))),
    }
}

/// Most approvals one ceremony request may carry.
const MAX_APPROVALS: usize = 16;

/// Parse approval signatures into Approval structs.
///
/// Every approval of a request signs the same client-chosen `timestamp`
/// (it is part of the signed message), so it is required whenever there are
/// approvals. The number of machine IDs must match the number of signatures.
pub fn parse_approvals(
    machine_ids: &[Uuid],
    signatures: &[String],
    timestamp: Option<u64>,
) -> Result<Vec<Approval>, ApiError> {
    if machine_ids.len() != signatures.len() {
        return Err(ApiError::InvalidRequest(
            "Number of approvers must match number of signatures".to_string(),
        ));
    }
    if machine_ids.len() > MAX_APPROVALS {
        return Err(ApiError::InvalidRequest(format!(
            "At most {MAX_APPROVALS} approvals are accepted"
        )));
    }
    if machine_ids.is_empty() {
        return Ok(Vec::new());
    }
    let timestamp = timestamp.ok_or_else(|| {
        ApiError::InvalidRequest("approval_timestamp is required with approvals".to_string())
    })?;

    machine_ids
        .iter()
        .zip(signatures)
        .map(|(machine_id, sig_hex)| {
            let signature = hex::decode(sig_hex)
                .map_err(|_| ApiError::InvalidRequest("Invalid hex encoding".to_string()))?;
            Ok(Approval {
                machine_id: *machine_id,
                signature,
                timestamp,
            })
        })
        .collect()
}

/// Require that the identity is self-sovereign for the given operation.
///
/// Returns an error if the identity is managed.
pub fn require_self_sovereign(identity: &Identity, operation: &str) -> Result<(), ApiError> {
    if identity.tier == IdentityTier::Managed {
        return Err(ApiError::InvalidRequest(format!(
            "{} requires self-sovereign identity. Please upgrade your identity first.",
            operation
        )));
    }
    Ok(())
}

/// Create a login session from an authentication result.
///
/// This helper consolidates the common pattern across auth handlers:
/// 1. Get machine key to extract capabilities
/// 2. Create session with machine capabilities
/// 3. Format the login response
///
/// A registered service identity (`SERVICE_CLIENTS`) is refused with 403
/// on every sign-in method: it may only get tokens of its own audience
/// ([`create_service_login_session`]), never a person's session.
pub async fn create_login_session(
    state: &Arc<AppState>,
    auth_result: &AuthResult,
) -> Result<LoginResponse, ApiError> {
    if let Some(client) = state
        .config
        .service_clients
        .for_identity(auth_result.identity_id)
    {
        tracing::warn!(
            client_id = %client.client_id,
            "Service identity refused a sign-in without its audience"
        );
        return Err(ApiError::Forbidden(SERVICE_IDENTITY_SIGN_IN.to_string()));
    }
    // Get machine key to extract capabilities
    let machine = state
        .identity_service
        .get_machine_key(auth_result.machine_id)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "Failed to get machine key");
            map_service_error(anyhow::anyhow!(e))
        })?;

    // Create session with machine capabilities
    let session = state
        .session_service
        .create_session(
            auth_result.identity_id,
            auth_result.machine_id,
            auth_result.namespace_id,
            machine.capabilities.to_string_vec(),
            vec!["default".to_string()],
        )
        .await
        .map_svc_err()?;

    login_response(session, auth_result)
}

/// Why a service identity cannot sign in without its audience.
const SERVICE_IDENTITY_SIGN_IN: &str =
    "Service identities sign in only with their registered audience";

/// Open a session for a registered service client that proved its machine
/// key (`POST /v1/auth/login/machine` with `audience`). Its tokens carry
/// `audience` alone, no capabilities, at most 900 s; refresh keeps it.
/// 403 unless the identity is registered for exactly that audience.
pub async fn create_service_login_session(
    state: &Arc<AppState>,
    auth_result: &AuthResult,
    audience: &str,
) -> Result<LoginResponse, ApiError> {
    let Some(client) = state
        .config
        .service_clients
        .for_identity(auth_result.identity_id)
        .filter(|client| client.audience == audience && !client.disabled)
    else {
        tracing::warn!(
            identity_id = %auth_result.identity_id,
            audience,
            "Machine sign-in for an audience the identity is not registered for"
        );
        return Err(ApiError::Forbidden(
            "This identity may not sign in for that audience".to_string(),
        ));
    };
    let session = state
        .session_service
        .create_service_session(
            auth_result.identity_id,
            auth_result.machine_id,
            auth_result.namespace_id,
            audience,
        )
        .await
        .map_svc_err()?;
    tracing::info!(
        client_id = %client.client_id,
        session_id = %session.session_id,
        audience,
        "Service session opened"
    );
    login_response(session, auth_result)
}

/// The sign-in answer for new session tokens.
fn login_response(
    session: zid_sessions::SessionTokens,
    auth_result: &AuthResult,
) -> Result<LoginResponse, ApiError> {
    let now = chrono::Utc::now().timestamp();
    let expires_in = session.expires_in as i64;
    let expires_at = now
        .checked_add(expires_in)
        .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("Timestamp overflow")))?;

    Ok(LoginResponse {
        access_token: session.access_token,
        refresh_token: session.refresh_token,
        session_id: session.session_id,
        machine_id: auth_result.machine_id,
        expires_at: format_timestamp_rfc3339(expires_at as u64)?,
        warning: auth_result.warning.clone(),
    })
}

/// Refuse while the identity's sign-up email is unverified (see
/// `zid_methods` email accounts: unverified accounts may not add ways in).
pub async fn require_verified_email(state: &AppState, identity_id: Uuid) -> Result<(), ApiError> {
    state
        .auth_service
        .ensure_email_verified(identity_id)
        .await
        .map_svc_err()
}

/// Gate for adding a sign-in method (email, OAuth link, wallet): the
/// caller's sign-up email is verified and its session is recent
/// ([`require_recent_sign_in`]). Returns the identity.
///
/// A bearer token alone is not enough to plant a lasting way in: whoever
/// holds a stolen token must also prove a credential again (password,
/// wallet, OAuth or device key), as for the self-custody upgrade.
pub async fn authorize_new_sign_in_method(
    state: &AppState,
    auth: &AuthenticatedUser,
) -> Result<Uuid, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    require_verified_email(state, identity_id).await?;
    require_recent_sign_in(state, auth).await
}

/// Gate for actions that change or remove a way into the account (adding,
/// removing or choosing the primary sign-in method, revoking a device): the
/// caller's session started with a sign-in at most `REAUTH_MAX_AGE_SECS`
/// ago, otherwise 401 `REAUTH_REQUIRED`. Returns the identity.
///
/// A stolen short-lived access token then cannot lock the owner out by
/// removing their methods or devices. Token refresh keeps the session's
/// start, so only a new sign-in counts, and identities without a password
/// re-authenticate with their own method.
pub async fn require_recent_sign_in(
    state: &AppState,
    auth: &AuthenticatedUser,
) -> Result<Uuid, ApiError> {
    let identity_id = auth.claims.identity_id()?;
    let session = state
        .session_service
        .get_session(auth.claims.session_id)
        .await
        .map_svc_err()?;
    let now = zid_crypto::current_timestamp();
    if !signed_in_recently(session.created_at, now) {
        tracing::info!(%identity_id, "Account change needs a recent sign-in");
        return Err(ApiError::ReauthRequired {
            max_age_secs: REAUTH_MAX_AGE_SECS,
        });
    }
    Ok(identity_id)
}

/// Whether a session started at `signed_in_at` is recent enough at `now`.
fn signed_in_recently(signed_in_at: u64, now: u64) -> bool {
    now.saturating_sub(signed_in_at) <= REAUTH_MAX_AGE_SECS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_sign_in_within_the_reauth_window_is_recent() {
        let now = 1_700_000_000;
        for (signed_in_at, recent) in [
            (now, true),
            (now - REAUTH_MAX_AGE_SECS, true),
            (now - REAUTH_MAX_AGE_SECS - 1, false),
            (now - 86_400, false),
            // A clock step backwards must not lock the user out.
            (now + 5, true),
        ] {
            assert_eq!(
                signed_in_recently(signed_in_at, now),
                recent,
                "{signed_in_at}"
            );
        }
    }

    #[test]
    fn oauth_provider_names_parse_including_their_own_names() {
        for provider in [
            OAuthProvider::Google,
            OAuthProvider::X,
            OAuthProvider::EpicGames,
        ] {
            assert_eq!(parse_oauth_provider(provider.as_str()).unwrap(), provider);
        }
        assert_eq!(
            parse_oauth_provider("epic").unwrap(),
            OAuthProvider::EpicGames
        );
        assert!(parse_oauth_provider("myspace").is_err());
    }
}
