//! OPAQUE-based email authentication and credential attachment.

use crate::{errors::*, types::*};
use tracing::{info, warn};
use uuid::Uuid;
use zid_crypto::{
    current_timestamp, OpaqueLoginState, ZeroAuthOpaque, OPAQUE_LOGIN_STATE_TTL_SECS,
};
use zid_identity_core::IdentityCore;
use zid_policy::{Operation, PolicyContext, PolicyEngine, Verdict};
use zid_storage::Storage;

use super::identity_status::{ensure_can_sign_in, policy_status};
use super::login_limits::LoginGate;
use super::{AuthMethodsService, CF_AUTH_CREDENTIALS, CF_OPAQUE_LOGIN_STATE};

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// OPAQUE login step 1: evaluate the blinded credential request.
    ///
    /// Returns a `CredentialResponse` (and persists ephemeral server state)
    /// regardless of whether the email exists, to prevent user enumeration.
    /// The attempt is counted from the client IP bucket of `ip_address`.
    pub(super) async fn email_login_init(
        &self,
        request: EmailLoginInitRequest,
        ip_address: &str,
    ) -> Result<EmailLoginInitResponse> {
        let credential_request = opaque_ke::CredentialRequest::<ZeroAuthOpaque>::deserialize(
            &request.credential_request,
        )
        .map_err(|e| AuthMethodsError::OpaqueProtocol(format!("{e}")))?;

        let email_lower = request.email.trim().to_lowercase();
        let client_bucket = zid_policy::client_bucket(ip_address);
        let credential: Option<EmailCredential> =
            self.storage.get(CF_AUTH_CREDENTIALS, &email_lower).await?;
        let identity_id = credential.as_ref().map(|c| c.identity_id);
        let gate = self
            .admit_login_attempt(&email_lower, identity_id, &client_bucket)
            .await?;

        // A locked account is answered like an unknown address (see
        // `login_limits`): no password file, so no guess can be checked.
        let credential = credential.filter(|_| gate == LoginGate::Open);
        let (message, server_login_bytes) =
            self.start_server_login(credential.as_ref(), credential_request, &email_lower)?;

        let login_state_id = Uuid::new_v4();
        let state = OpaqueLoginState {
            server_login_bytes,
            email: email_lower,
            created_at: current_timestamp(),
            credential_fingerprint: credential.map(|c| password_fingerprint(&c.opaque_record)),
            client_bucket,
        };
        self.storage
            .put(CF_OPAQUE_LOGIN_STATE, &login_state_id, &state)
            .await?;

        Ok(EmailLoginInitResponse {
            credential_response: message,
            login_state_id,
        })
    }

    /// Run `ServerLogin::start` against the credential's password file (or
    /// none). Returns the serialized response message and server state.
    fn start_server_login(
        &self,
        credential: Option<&EmailCredential>,
        credential_request: opaque_ke::CredentialRequest<ZeroAuthOpaque>,
        email: &str,
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        let password_file = credential
            .map(|c| decode_password_file(&c.opaque_record))
            .transpose()?;
        let mut rng = rand::rngs::OsRng;
        let started = opaque_ke::ServerLogin::start(
            &mut rng,
            &self.opaque_server_setup,
            password_file,
            credential_request,
            email.as_bytes(),
            opaque_ke::ServerLoginParameters::default(),
        )
        .map_err(|e| AuthMethodsError::OpaqueProtocol(format!("{e}")))?;
        let message = serde_json::to_vec(&started.message)
            .map_err(|e| AuthMethodsError::OpaqueProtocol(format!("{e}")))?;
        let state = serde_json::to_vec(&started.state)
            .map_err(|e| AuthMethodsError::OpaqueProtocol(format!("{e}")))?;
        Ok((message, state))
    }

    /// OPAQUE login step 2: verify the credential finalisation.
    pub(super) async fn email_login_finish(
        &self,
        request: EmailLoginFinishRequest,
        ip_address: String,
        user_agent: String,
    ) -> Result<AuthResult> {
        let credential = self
            .finish_opaque_login(request.login_state_id, &request.credential_finalization)
            .await?;
        let identity = self
            .identity_core
            .get_identity(credential.identity_id)
            .await?;
        ensure_can_sign_in(&identity)?;

        // A password proves no device key, so the session is always on the
        // login virtual machine; never on a device the caller merely names.
        let machine_id = self.create_virtual_machine(credential.identity_id).await?;
        let warning = Some("Consider enrolling a real device for enhanced security".to_string());

        let auth_result = self
            .evaluate_email_auth_policy(
                credential.identity_id,
                &identity,
                machine_id,
                ip_address,
                user_agent,
                warning,
            )
            .await?;

        info!(
            "OPAQUE email login succeeded for identity {}",
            credential.identity_id
        );

        Ok(auth_result)
    }

    /// Consume a login state and check its finalisation, which proves the
    /// password. Returns the credential the login was for.
    ///
    /// The state is used up atomically, so of racing finishes at most one
    /// succeeds. A login started before the password file was replaced
    /// (reset or change) is refused, even with the old password.
    pub(crate) async fn finish_opaque_login(
        &self,
        login_state_id: Uuid,
        credential_finalization: &[u8],
    ) -> Result<EmailCredential> {
        let state = self.take_login_state(login_state_id).await?;
        let server_login: opaque_ke::ServerLogin<ZeroAuthOpaque> =
            serde_json::from_slice(&state.server_login_bytes)
                .map_err(|e| AuthMethodsError::OpaqueProtocol(format!("{e}")))?;

        let finalization = opaque_ke::CredentialFinalization::<ZeroAuthOpaque>::deserialize(
            credential_finalization,
        )
        .map_err(|e| AuthMethodsError::OpaqueProtocol(format!("{e}")))?;

        if server_login
            .finish(finalization, opaque_ke::ServerLoginParameters::default())
            .is_err()
        {
            self.record_failed_login(&state.email).await;
            return Err(AuthMethodsError::InvalidCredentials);
        }

        let credential: EmailCredential = self
            .storage
            .get(CF_AUTH_CREDENTIALS, &state.email)
            .await?
            .ok_or(AuthMethodsError::InvalidCredentials)?;
        if state.credential_fingerprint != Some(password_fingerprint(&credential.opaque_record)) {
            warn!(identity_id = %credential.identity_id, "Email login refused: password replaced since it started");
            return Err(AuthMethodsError::InvalidCredentials);
        }
        // The password is proven, so earlier attempts were not guesses.
        if let Err(e) = self
            .clear_login_attempts(&state.email, credential.identity_id, &state.client_bucket)
            .await
        {
            warn!(error = %e, "Could not clear login attempts");
        }
        Ok(credential)
    }

    /// Delete a login state and return it, if this call deleted it and it
    /// has not expired.
    async fn take_login_state(&self, login_state_id: Uuid) -> Result<OpaqueLoginState> {
        let not_found = || AuthMethodsError::OpaqueLoginStateNotFound(login_state_id);
        let state: OpaqueLoginState = self
            .storage
            .get(CF_OPAQUE_LOGIN_STATE, &login_state_id)
            .await?
            .ok_or_else(not_found)?;
        // Delete only if unchanged: of racing finishes, one wins this swap.
        let taken = self
            .storage
            .compare_and_swap_entry(CF_OPAQUE_LOGIN_STATE, &login_state_id, Some(&state), None)
            .await?;
        if !taken || current_timestamp() > state.created_at + OPAQUE_LOGIN_STATE_TTL_SECS {
            return Err(not_found());
        }
        Ok(state)
    }

    // ========================================================================
    // OPAQUE helpers
    // ========================================================================

    /// Run the server side of OPAQUE registration step 1.
    pub(crate) fn opaque_register_init(
        &self,
        email: &str,
        registration_request_bytes: &[u8],
    ) -> Result<EmailRegisterInitResponse> {
        let reg_request = opaque_ke::RegistrationRequest::<ZeroAuthOpaque>::deserialize(
            registration_request_bytes,
        )
        .map_err(|e| AuthMethodsError::OpaqueProtocol(format!("{e}")))?;

        let result = opaque_ke::ServerRegistration::<ZeroAuthOpaque>::start(
            &self.opaque_server_setup,
            reg_request,
            email.as_bytes(),
        )
        .map_err(|e| AuthMethodsError::OpaqueProtocol(format!("{e}")))?;

        let response_bytes = serde_json::to_vec(&result.message)
            .map_err(|e| AuthMethodsError::OpaqueProtocol(format!("{e}")))?;

        Ok(EmailRegisterInitResponse {
            registration_response: response_bytes,
        })
    }

    /// Run the server side of OPAQUE registration finish.
    ///
    /// Returns the password file in opaque-ke's binary encoding, the format
    /// [`decode_password_file`] reads at login.
    pub(crate) fn opaque_register_finish(
        &self,
        registration_upload_bytes: &[u8],
    ) -> Result<Vec<u8>> {
        let upload =
            opaque_ke::RegistrationUpload::<ZeroAuthOpaque>::deserialize(registration_upload_bytes)
                .map_err(|e| AuthMethodsError::OpaqueProtocol(format!("{e}")))?;

        let record = opaque_ke::ServerRegistration::<ZeroAuthOpaque>::finish(upload);
        Ok(record.serialize().to_vec())
    }

    // ========================================================================
    // Auth-flow helpers
    // ========================================================================

    /// Evaluate policy for email authentication.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn evaluate_email_auth_policy(
        &self,
        identity_id: Uuid,
        identity: &zid_identity_core::Identity,
        machine_id: Uuid,
        ip_address: String,
        user_agent: String,
        warning: Option<String>,
    ) -> Result<AuthResult> {
        let namespace_id = identity.identity_id;
        let reputation_score = self.policy.get_reputation(identity_id).await.unwrap_or(50);

        let decision = self
            .policy
            .evaluate(PolicyContext {
                identity_id,
                machine_id: Some(machine_id),
                namespace_id,
                auth_method: zid_policy::AuthMethod::EmailPassword,
                operation: Operation::Login,
                resource: None,
                ip_address,
                user_agent,
                timestamp: current_timestamp(),
                reputation_score,
                recent_failed_attempts: 0,
                identity_status: policy_status(identity),
                machine_revoked: None,
                machine_capabilities: None,
                namespace_active: None,
            })
            .await?;

        if decision.verdict != Verdict::Allow {
            return Err(AuthMethodsError::PolicyDenied(decision.reason));
        }

        self.policy
            .record_attempt(identity_id, Operation::Login, true)
            .await?;

        Ok(AuthResult {
            identity_id,
            machine_id,
            namespace_id,
            auth_method: AuthMethod::EmailPassword,
            warning,
        })
    }
}

/// `BLAKE3` of a stored password file: changes whenever the password file
/// is replaced, even by the same password (registration is randomized).
pub(crate) fn password_fingerprint(opaque_record: &[u8]) -> [u8; 32] {
    zid_crypto::blake3_hash(opaque_record)
}

/// Read a stored OPAQUE password file.
///
/// Records are written in opaque-ke's binary encoding. Earlier builds wrote
/// them as JSON, which login could not read (HTTP 500 on every email login
/// after sign-up); those records are still accepted so the accounts work.
pub(crate) fn decode_password_file(
    bytes: &[u8],
) -> Result<opaque_ke::ServerRegistration<ZeroAuthOpaque>> {
    opaque_ke::ServerRegistration::<ZeroAuthOpaque>::deserialize(bytes).or_else(|binary_err| {
        serde_json::from_slice(bytes).map_err(|json_err| {
            AuthMethodsError::OpaqueProtocol(format!(
                "stored password file is unreadable (binary: {binary_err}; json: {json_err})"
            ))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use opaque_ke::{ClientRegistration, ClientRegistrationFinishParameters, ServerRegistration};

    fn registered_password_file() -> ServerRegistration<ZeroAuthOpaque> {
        let mut rng = rand::rngs::OsRng;
        let setup = zid_crypto::generate_server_setup();
        let start = ClientRegistration::<ZeroAuthOpaque>::start(&mut rng, b"pw").unwrap();
        let response = ServerRegistration::start(&setup, start.message, b"a@example.com").unwrap();
        let finish = start
            .state
            .finish(
                &mut rng,
                b"pw",
                response.message,
                ClientRegistrationFinishParameters::default(),
            )
            .unwrap();
        ServerRegistration::finish(finish.message)
    }

    #[test]
    fn password_file_decodes_from_binary_and_legacy_json() {
        let record = registered_password_file();
        let binary = record.serialize().to_vec();
        let json = serde_json::to_vec(&record).unwrap();
        for stored in [binary.as_slice(), json.as_slice()] {
            let decoded = decode_password_file(stored).unwrap();
            assert_eq!(decoded.serialize(), record.serialize());
        }
    }

    #[test]
    fn unreadable_password_file_is_an_opaque_error() {
        let err = decode_password_file(b"not a record").unwrap_err();
        assert!(matches!(err, AuthMethodsError::OpaqueProtocol(_)));
    }
}
