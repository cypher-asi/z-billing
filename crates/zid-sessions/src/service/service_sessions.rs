//! Sessions of registered service identities (`SERVICE_CLIENTS`): a service
//! such as aura-gateway signs in with its machine key and gets tokens for
//! one other service's audience (`z-billing`), never a full zauth token.
//!
//! Invariants:
//! - Only a registered (identity, audience) pair gets a service session. Its
//!   access tokens carry `aud` = that audience alone, no capabilities or
//!   scope, and live at most [`MAX_CLIENT_TOKEN_TTL_SECS`]; they ride on a
//!   real session, so every session, machine and identity revocation ends
//!   them.
//! - A session is a service session exactly when `service_sessions` holds a
//!   record under its id. Refresh keeps its audience, and refresh and
//!   introspection refuse it once the pair is no longer registered or is
//!   disabled, so disabling (or removing) a `SERVICE_CLIENTS` entry cuts
//!   the service off.
//! - A registered service identity, disabled or not, never gets a
//!   default-audience session (`create_session` refuses it), and a session
//!   of it without a record (opened before it was registered) is never
//!   active.
//!
//! Failure modes: an unregistered pair is [`SessionError::NotServiceClient`],
//! a service asking for the default audience [`SessionError::ServiceIdentity`].
//! If the record cannot be written after the session, the session is left
//! without one and so is never active.

use crate::{errors::*, types::*, EventPublisher};
use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_storage::{column_families::CF_SERVICE_SESSIONS, Storage};

use super::{SessionService, MAX_CLIENT_TOKEN_TTL_SECS};

impl<S: Storage, I: IdentityCore, E: EventPublisher> SessionService<S, I, E> {
    /// Whether `identity_id` is a registered service identity (disabled or
    /// not).
    pub fn is_service_identity(&self, identity_id: Uuid) -> bool {
        self.service_clients
            .iter()
            .any(|grant| grant.identity_id == identity_id)
    }

    /// Every audience a token may carry where any audience is accepted:
    /// the default one, registered clients' and registered services'.
    pub(super) fn accepted_audiences(&self) -> Vec<String> {
        let mut audiences = self.default_audience.clone();
        for audience in self
            .client_audiences
            .iter()
            .chain(self.service_clients.iter().map(|grant| &grant.audience))
        {
            if !audiences.contains(audience) {
                audiences.push(audience.clone());
            }
        }
        audiences
    }

    /// Lifetime of a service token: the access token lifetime, at most
    /// [`MAX_CLIENT_TOKEN_TTL_SECS`].
    pub(super) fn service_token_ttl(&self) -> u64 {
        self.access_token_ttl.min(MAX_CLIENT_TOKEN_TTL_SECS)
    }

    /// Whether `identity_id` is registered, and not disabled, for `audience`.
    fn is_registered(&self, identity_id: Uuid, audience: &str) -> bool {
        self.service_clients.iter().any(|grant| {
            grant.identity_id == identity_id && grant.audience == audience && !grant.disabled
        })
    }

    /// Open a session for a registered service identity, already
    /// authenticated with `machine_id`, and issue its first token of
    /// `audience` plus a refresh token.
    pub async fn create_service_session(
        &self,
        identity_id: Uuid,
        machine_id: Uuid,
        namespace_id: Uuid,
        audience: &str,
    ) -> Result<SessionTokens> {
        if !self.is_registered(identity_id, audience) {
            return Err(SessionError::NotServiceClient);
        }
        let session = self
            .open_session(identity_id, machine_id, namespace_id)
            .await?;
        let record = ServiceSessionRecord {
            identity_id,
            audience: audience.to_string(),
            created_at: session.created_at,
            expires_at: session.expires_at,
        };
        self.storage
            .put(CF_SERVICE_SESSIONS, session.session_id.as_bytes(), &record)
            .await?;

        let expires_in = self.service_token_ttl();
        let access_token = self
            .issue_client_token(&session, audience, expires_in)
            .await?;
        let refresh_token = self
            .generate_refresh_token(session.session_id, machine_id, session.token_family_id, 1)
            .await?;
        Ok(SessionTokens {
            access_token,
            refresh_token,
            session_id: session.session_id,
            expires_in,
            token_type: "Bearer".to_string(),
        })
    }

    /// The service record of a session, if it is a service session.
    pub(super) async fn service_session_record(
        &self,
        session_id: Uuid,
    ) -> Result<Option<ServiceSessionRecord>> {
        Ok(self
            .storage
            .get(CF_SERVICE_SESSIONS, session_id.as_bytes())
            .await?)
    }

    /// The audience a refresh of `session` issues: `None` (the default one)
    /// for a person's session, the registered audience for a service's.
    pub(super) async fn refresh_audience(&self, session: &Session) -> Result<Option<String>> {
        match self.service_session_record(session.session_id).await? {
            Some(record) => {
                self.check_service_record(&record, session.identity_id)?;
                Ok(Some(record.audience))
            }
            None if self.is_service_identity(session.identity_id) => {
                Err(SessionError::ServiceIdentity)
            }
            None => Ok(None),
        }
    }

    /// Whether a token of `audiences`, on a live session of `identity_id`,
    /// fits the session's kind: a service session's tokens carry exactly
    /// its still-registered audience; a service identity has no other kind.
    pub(super) async fn check_session_audience(
        &self,
        session_id: Uuid,
        identity_id: Uuid,
        audiences: &[String],
    ) -> Result<()> {
        match self.service_session_record(session_id).await? {
            Some(record) => {
                self.check_service_record(&record, identity_id)?;
                if audiences != std::slice::from_ref(&record.audience) {
                    return Err(SessionError::InvalidAudience);
                }
                Ok(())
            }
            None if self.is_service_identity(identity_id) => Err(SessionError::ServiceIdentity),
            None => Ok(()),
        }
    }

    fn check_service_record(&self, record: &ServiceSessionRecord, identity_id: Uuid) -> Result<()> {
        if record.identity_id != identity_id || !self.is_registered(identity_id, &record.audience) {
            return Err(SessionError::NotServiceClient);
        }
        Ok(())
    }
}
