//! OAuth 2.0 authorization codes for registered clients (RFC 6749 4.1,
//! RFC 7636), redeemed for short-lived access tokens of the client's
//! audience.
//!
//! Invariants enforced here:
//! - Only the SHA-256 of a code is stored; the code (32 random bytes,
//!   base64url) exists only in the redirect to the client.
//! - A code lives [`AUTHORIZATION_CODE_TTL_SECS`] and is redeemed at most
//!   once across every server instance: the first redeem wins an atomic
//!   `put_if_absent` on a marker in `CF_USED_NONCES`, and every redeem that
//!   finds the code consumes it, whether or not its checks pass.
//! - A redeem must repeat the exact client and redirect URI of the
//!   authorize request and present the PKCE verifier of its S256 challenge.
//! - The token rides on the session that approved the request: it is issued
//!   only while that session is live (not revoked or expired, identity
//!   active, machine not revoked), carries its `session_id`, and lives at
//!   most [`MAX_CLIENT_TOKEN_TTL_SECS`]. No refresh token is issued.
//!
//! Failure modes: every refusal of a code is `SessionError::InvalidGrant`
//! with a reason for logs; storage and signing failures pass through.

use crate::{errors::*, types::*, EventPublisher};
use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_storage::{column_families::*, Storage};

use super::pkce::{is_valid_code_challenge, verify_pkce};
use super::{base64_url_encode, generate_random_bytes, sha256, SessionService};

/// How long an authorization code can be exchanged.
pub const AUTHORIZATION_CODE_TTL_SECS: u64 = 60;

/// Longest lifetime of a token issued to a registered client.
pub const MAX_CLIENT_TOKEN_TTL_SECS: u64 = 900;

/// Prefix of the single-use markers kept in `CF_USED_NONCES`.
const USED_CODE_MARKER_PREFIX: &str = "oauth_code:";

/// Storage key of a code: the hex SHA-256 of the code.
fn code_key(code: &str) -> String {
    sha256(code.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl<S: Storage, I: IdentityCore, E: EventPublisher> SessionService<S, I, E> {
    /// Issue a code for `request`, bound to its live session; returns the
    /// code. The audience must be a registered client audience.
    pub async fn create_authorization_code(&self, request: NewAuthorizationCode) -> Result<String> {
        if !self.client_audiences.contains(&request.audience) {
            return Err(SessionError::InvalidAudience);
        }
        if !is_valid_code_challenge(&request.code_challenge) {
            return Err(SessionError::InvalidGrant("malformed code challenge"));
        }
        let session = self.live_session(request.session_id).await?;
        let code = base64_url_encode(&generate_random_bytes::<32>());
        let now = current_timestamp();
        let record = AuthorizationCodeRecord {
            client_id: request.client_id,
            redirect_uri: request.redirect_uri,
            code_challenge: request.code_challenge,
            audience: request.audience,
            session_id: session.session_id,
            identity_id: session.identity_id,
            created_at: now,
            expires_at: now + AUTHORIZATION_CODE_TTL_SECS,
        };
        self.storage
            .put(CF_OAUTH_AUTHORIZATION_CODES, &code_key(&code), &record)
            .await?;
        Ok(code)
    }

    /// Exchange a code for an access token of its client's audience.
    pub async fn redeem_authorization_code(
        &self,
        exchange: CodeExchange<'_>,
    ) -> Result<ClientAccessToken> {
        let record = self.consume_code(exchange.code).await?;
        if let Some(reason) = rejection_reason(&record, &exchange, current_timestamp()) {
            return Err(SessionError::InvalidGrant(reason));
        }
        let session = self
            .live_session(record.session_id)
            .await
            .map_err(|_| SessionError::InvalidGrant("session ended"))?;
        if session.identity_id != record.identity_id {
            return Err(SessionError::InvalidGrant("session identity changed"));
        }
        let expires_in = self.access_token_ttl.min(MAX_CLIENT_TOKEN_TTL_SECS);
        let access_token = self
            .issue_client_token(&session, &record.audience, expires_in)
            .await?;
        Ok(ClientAccessToken {
            access_token,
            expires_in,
        })
    }

    /// Load the code's record and mark it used; only the first caller on
    /// any instance gets it.
    async fn consume_code(&self, code: &str) -> Result<AuthorizationCodeRecord> {
        let key = code_key(code);
        let record: AuthorizationCodeRecord = self
            .storage
            .get(CF_OAUTH_AUTHORIZATION_CODES, &key)
            .await?
            .ok_or(SessionError::InvalidGrant("unknown code"))?;
        let marker = format!("{USED_CODE_MARKER_PREFIX}{key}");
        let claimed = self
            .storage
            .put_if_absent(CF_USED_NONCES, &marker, &record.expires_at)
            .await?;
        // The marker enforces single use; deleting the row only tidies up,
        // and the expiry sweep removes it if this fails.
        if let Err(error) = self
            .storage
            .delete(CF_OAUTH_AUTHORIZATION_CODES, &key)
            .await
        {
            tracing::warn!(%error, "Failed to delete a consumed authorization code");
        }
        if !claimed {
            return Err(SessionError::InvalidGrant("code already used"));
        }
        Ok(record)
    }

    /// The session if it may still carry tokens: present, not revoked or
    /// expired, its identity active and its machine not revoked.
    async fn live_session(&self, session_id: Uuid) -> Result<Session> {
        let session = self.get_session_internal(session_id).await?;
        if session.revoked {
            return Err(SessionError::SessionRevoked {
                reason: "Session revoked".to_string(),
            });
        }
        if session.expires_at < current_timestamp() {
            return Err(SessionError::SessionExpired {
                session_id,
                expired_at: session.expires_at,
            });
        }
        let identity = self.identity_core.get_identity(session.identity_id).await?;
        if identity.status != zid_identity_core::IdentityStatus::Active {
            return Err(SessionError::IdentityNotActive);
        }
        let machine = self
            .identity_core
            .get_machine_key(session.machine_id)
            .await?;
        if machine.revoked || machine.identity_id != session.identity_id {
            return Err(SessionError::MachineRevoked);
        }
        Ok(session)
    }
}

/// Why `record` cannot be exchanged by `exchange` at `now`, if it cannot.
fn rejection_reason(
    record: &AuthorizationCodeRecord,
    exchange: &CodeExchange<'_>,
    now: u64,
) -> Option<&'static str> {
    if record.expires_at <= now {
        return Some("code expired");
    }
    if record.client_id != exchange.client_id {
        return Some("client mismatch");
    }
    if record.redirect_uri != exchange.redirect_uri {
        return Some("redirect_uri mismatch");
    }
    if !verify_pkce(exchange.code_verifier, &record.code_challenge) {
        return Some("PKCE verifier mismatch");
    }
    None
}
