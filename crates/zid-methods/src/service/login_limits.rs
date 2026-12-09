//! Email login attempt limits (see [`zid_policy::login_limits`]).
//!
//! Every OPAQUE login start is counted against the address and against its
//! account, each from the client's IP bucket ([`zid_policy::client_bucket`]),
//! so a stranger's guesses never lock the owner out of another network. A
//! locked address is refused with
//! [`AuthMethodsError::TooManyLoginAttempts`], identically for known and
//! unknown addresses. A locked account is enforced silently: the login is
//! answered as for an unknown address, so the answer never reveals that the
//! account exists. Addresses without an account update a stand-in row, so
//! both cases cost the same storage writes.

use crate::errors::*;
use tracing::warn;
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::IdentityCore;
use zid_policy::{Admission, LoginSubject, Operation, PolicyEngine, PolicyError};
use zid_storage::Storage;

use super::{AuthMethodsService, CF_AUTH_CREDENTIALS};
use crate::types::EmailCredential;

/// Whether a counted login start may use the account's password file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoginGate {
    /// Run the login against the stored password file.
    Open,
    /// The account is locked: answer as for an unknown address.
    AccountLocked,
}

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Count one login start for `email` (normalized) and its account from
    /// the client IP bucket `client`.
    pub(crate) async fn admit_login_attempt(
        &self,
        email: &str,
        identity_id: Option<Uuid>,
        client: &str,
    ) -> Result<LoginGate> {
        let limiter = self.login_limiter();
        let now = current_timestamp();
        let admission = limiter
            .admit(LoginSubject::Email(email).from_client(client), now)
            .await
            .map_err(limit_error)?;
        if let Admission::Locked { retry_after_secs } = admission {
            // No address in logs, not even hashed (see the server's log
            // privacy rules); the request log identifies the client.
            warn!(retry_after_secs, "Email login refused: address locked");
            return Err(AuthMethodsError::TooManyLoginAttempts { retry_after_secs });
        }
        let account = match identity_id {
            Some(identity_id) => LoginSubject::Account(identity_id),
            None => LoginSubject::NoAccount(email),
        };
        let admission = limiter
            .admit(account.from_client(client), now)
            .await
            .map_err(limit_error)?;
        match (admission, identity_id) {
            (Admission::Locked { .. }, Some(identity_id)) => {
                warn!(identity_id = %identity_id, "Account login locked");
                Ok(LoginGate::AccountLocked)
            }
            _ => Ok(LoginGate::Open),
        }
    }

    /// Forget the attempts of `email` and its account from the client IP
    /// bucket `client` after the password was proven (login, password
    /// change) or replaced (password reset).
    pub(crate) async fn clear_login_attempts(
        &self,
        email: &str,
        identity_id: Uuid,
        client: &str,
    ) -> Result<()> {
        let limiter = self.login_limiter();
        limiter
            .clear(LoginSubject::Email(email).from_client(client))
            .await
            .map_err(limit_error)?;
        limiter
            .clear(LoginSubject::Account(identity_id).from_client(client))
            .await
            .map_err(limit_error)
    }

    /// Record a login whose password check failed: a warning, and a failed
    /// attempt on the account's reputation when the address has one. The
    /// attempt itself was already counted when the login started.
    pub(crate) async fn record_failed_login(&self, email: &str) {
        let credential: Option<EmailCredential> = match self
            .storage
            .get(CF_AUTH_CREDENTIALS, &email.to_string())
            .await
        {
            Ok(credential) => credential,
            Err(e) => {
                warn!(error = %e, "Could not look up the account of a failed login");
                None
            }
        };
        let identity_id = credential.map(|c| c.identity_id);
        warn!(identity_id = ?identity_id, "Email login failed: wrong password");
        if let Some(identity_id) = identity_id {
            if let Err(e) = self
                .policy
                .record_attempt(identity_id, Operation::Login, false)
                .await
            {
                warn!(identity_id = %identity_id, error = %e, "Could not record failed login");
            }
        }
    }
}

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Remove idle login-attempt rows and ended per-IP windows.
    pub(crate) async fn cleanup_rate_limit_rows(&self, now: u64) -> Result<usize> {
        let attempts = self.login_limiter().remove_idle(now).await?;
        let windows = zid_policy::IpLimiter::new(self.storage.as_ref())
            .remove_ended(now)
            .await?;
        Ok(attempts + windows)
    }
}

/// A row that stays contended is treated as locked (fail closed).
fn limit_error(error: PolicyError) -> AuthMethodsError {
    match error {
        PolicyError::RateLimitExceeded(_) => AuthMethodsError::TooManyLoginAttempts {
            retry_after_secs: 1,
        },
        other => AuthMethodsError::Policy(other),
    }
}
