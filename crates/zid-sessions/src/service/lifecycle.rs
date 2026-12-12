//! Session lifecycle operations: create, refresh, revoke.

use crate::{errors::*, types::*, EventPublisher};
use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_storage::{column_families::*, Storage};

use super::{index_keys, sha256, SessionService};

/// Refuse an identity that may not hold sessions: only an active one may.
/// Verifiers that only check JWKS would accept any token issued, so a
/// disabled, frozen or deleted identity must get none.
pub(super) fn ensure_identity_active(identity: &zid_identity_core::Identity) -> Result<()> {
    match identity.status {
        zid_identity_core::IdentityStatus::Active => Ok(()),
        zid_identity_core::IdentityStatus::Frozen => Err(SessionError::IdentityFrozen),
        _ => Err(SessionError::IdentityNotActive),
    }
}

impl<S: Storage, I: IdentityCore, E: EventPublisher> SessionService<S, I, E> {
    /// Create a new session for an authenticated identity. A registered
    /// service identity gets none: it signs in only for its audience
    /// ([`SessionService::create_service_session`]).
    pub(crate) async fn create_session_internal(
        &self,
        identity_id: Uuid,
        machine_id: Uuid,
        namespace_id: Uuid,
        capabilities: Vec<String>,
        scope: Vec<String>,
    ) -> Result<SessionTokens> {
        if self.is_service_identity(identity_id) {
            return Err(SessionError::ServiceIdentity);
        }
        let session = self
            .open_session(identity_id, machine_id, namespace_id)
            .await?;

        // Generate tokens
        let access_token = self
            .issue_access_token(&session, capabilities, scope)
            .await?;

        let refresh_token = self
            .generate_refresh_token(session.session_id, machine_id, session.token_family_id, 1)
            .await?;

        Ok(SessionTokens {
            access_token,
            refresh_token,
            session_id: session.session_id,
            expires_in: self.access_token_ttl,
            token_type: "Bearer".to_string(),
        })
    }

    /// Store a new live session of `identity_id` on `machine_id`, after
    /// checking the identity is active and the machine is its own and not
    /// revoked. Issues no token.
    pub(super) async fn open_session(
        &self,
        identity_id: Uuid,
        machine_id: Uuid,
        namespace_id: Uuid,
    ) -> Result<Session> {
        let identity = self.identity_core.get_identity(identity_id).await?;
        ensure_identity_active(&identity)?;

        // Check machine status
        let machine = self.identity_core.get_machine_key(machine_id).await?;

        // A session carries its machine's capabilities, so it may only be
        // bound to a machine of the identity it is for.
        if machine.identity_id != identity_id {
            return Err(SessionError::MachineNotOwned {
                machine_id,
                identity_id,
            });
        }

        if machine.revoked {
            return Err(SessionError::MachineRevoked);
        }

        // Create session
        let session_id = Uuid::new_v4();
        let token_family_id = Uuid::new_v4();

        let session = Session {
            session_id,
            identity_id,
            machine_id,
            namespace_id,
            token_family_id,
            created_at: current_timestamp(),
            expires_at: current_timestamp() + self.refresh_token_ttl,
            last_activity_at: current_timestamp(),
            revoked: false,
            revoked_at: None,
            revoked_reason: None,
        };

        // Store session
        self.storage
            .put(CF_SESSIONS, session_id.as_bytes(), &session)
            .await?;

        // Index by identity
        let identity_index_key = index_keys::session_index_key(identity_id, session_id);

        let empty_value: Vec<u8> = vec![];
        self.storage
            .put(CF_SESSIONS_BY_IDENTITY, &identity_index_key, &empty_value)
            .await?;

        Ok(session)
    }

    /// Refresh a session using a refresh token
    pub(crate) async fn refresh_session_internal(
        &self,
        refresh_token: String,
        session_id: Uuid,
        machine_id: Uuid,
    ) -> Result<SessionTokens> {
        // Step 1: Hash token for lookup
        let token_hash = sha256(refresh_token.as_bytes());

        // Step 2: Get and validate refresh token record
        let token_record = self.get_refresh_token_record(&token_hash).await?;

        // A revoked token was already dealt with (its session or family was
        // revoked); refuse it without treating it as a fresh reuse.
        if token_record.revoked {
            return Err(SessionError::TokenFamilyRevoked);
        }

        // Check if already used (REUSE DETECTION)
        if token_record.used {
            return self.handle_token_reuse(&token_record).await;
        }

        // Validate token is not revoked or expired
        self.validate_refresh_token(&token_record, session_id, machine_id)?;

        // Step 3: Mark token as used, atomically. Only one concurrent refresh
        // can swap the unused record; a loser sees the token already used
        // (by the winner or by a revocation) and is handled as reuse.
        if !self.mark_refresh_token_used(&token_record).await? {
            let current = self.get_refresh_token_record(&token_hash).await?;
            return self.handle_token_reuse(&current).await;
        }

        // Step 4: Get and validate session
        let session = self.get_session_internal(session_id).await?;
        self.check_session_validity(&session, session_id)?;

        // Step 5: Only an active identity gets new tokens
        let identity = self.identity_core.get_identity(session.identity_id).await?;
        ensure_identity_active(&identity)?;

        // A revoked machine must not mint new tokens: verifiers that only
        // check JWKS would otherwise keep accepting a lost device.
        let machine = self.identity_core.get_machine_key(machine_id).await?;
        if machine.revoked {
            return Err(SessionError::MachineRevoked);
        }

        // A service session keeps its audience, while its identity is still
        // registered for it; a service identity never refreshes into a
        // token of the default audience.
        let audience = self.refresh_audience(&session).await?;
        self.build_refreshed_tokens(&session, &machine, &token_record, audience.as_deref())
            .await
    }

    /// Mark an unused token record used; `false` if it changed since read.
    async fn mark_refresh_token_used(&self, token_record: &RefreshTokenRecord) -> Result<bool> {
        let mut used = token_record.clone();
        used.used = true;
        used.used_at = Some(current_timestamp());
        self.swap_refresh_token_record(token_record, &used).await
    }

    /// Validate a refresh token record
    fn validate_refresh_token(
        &self,
        token_record: &RefreshTokenRecord,
        session_id: Uuid,
        machine_id: Uuid,
    ) -> Result<()> {
        // Check if revoked
        if token_record.revoked {
            return Err(SessionError::SessionRevoked {
                reason: token_record
                    .revoked_reason
                    .clone()
                    .unwrap_or_else(|| "Token revoked".to_string()),
            });
        }

        // Check expiration
        if token_record.expires_at < current_timestamp() {
            return Err(SessionError::RefreshTokenExpired);
        }

        // Check session binding
        if token_record.session_id != session_id {
            return Err(SessionError::SessionBindingMismatch);
        }

        // Check machine binding
        if token_record.machine_id != machine_id {
            return Err(SessionError::MachineBindingMismatch);
        }

        Ok(())
    }

    fn check_session_validity(&self, session: &Session, session_id: Uuid) -> Result<()> {
        if session.revoked {
            return Err(SessionError::SessionRevoked {
                reason: session
                    .revoked_reason
                    .clone()
                    .unwrap_or_else(|| "Session revoked".to_string()),
            });
        }

        let now = current_timestamp();
        if session.expires_at < now {
            return Err(SessionError::SessionExpired {
                session_id,
                expired_at: session.expires_at,
            });
        }

        Ok(())
    }

    async fn build_refreshed_tokens(
        &self,
        session: &Session,
        machine: &zid_identity_core::MachineKey,
        token_record: &RefreshTokenRecord,
        service_audience: Option<&str>,
    ) -> Result<SessionTokens> {
        let (new_access_token, expires_in) = match service_audience {
            Some(audience) => {
                let ttl = self.service_token_ttl();
                (self.issue_client_token(session, audience, ttl).await?, ttl)
            }
            None => {
                let capabilities = machine.capabilities.to_string_vec();
                let scope = vec![
                    format!("namespace:{}:*", machine.namespace_id),
                    "session:refresh".to_string(),
                ];
                let token = self
                    .issue_access_token(session, capabilities, scope)
                    .await?;
                (token, self.access_token_ttl)
            }
        };

        let new_refresh_token = self
            .generate_refresh_token(
                session.session_id,
                machine.machine_id,
                token_record.token_family_id,
                token_record.generation + 1,
            )
            .await?;

        Ok(SessionTokens {
            access_token: new_access_token,
            refresh_token: new_refresh_token,
            session_id: session.session_id,
            expires_in,
            token_type: "Bearer".to_string(),
        })
    }

    /// Get a session by ID
    pub(crate) async fn get_session_internal(&self, session_id: Uuid) -> Result<Session> {
        let session: Session = self
            .storage
            .get(CF_SESSIONS, session_id.as_bytes())
            .await?
            .ok_or(SessionError::SessionNotFound(session_id))?;

        Ok(session)
    }
}
