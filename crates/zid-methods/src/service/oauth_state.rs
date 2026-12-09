//! OAuth state: creation, storage and one-time verification.
//!
//! Invariants enforced here:
//! - A state is tied to one purpose. A sign-in state carries no identity; a
//!   link state carries the identity that started it, and only a callback
//!   for that same identity accepts it.
//! - A state is accepted at most once, across every server instance: the
//!   first callback wins an atomic `put_if_absent` on a marker in
//!   `CF_USED_NONCES` (a single Postgres row in production). Every callback
//!   that finds the state consumes it, whether or not the checks pass.
//! - A state is accepted only before `expires_at` (10 minutes), for the
//!   provider it was issued for, and with the PKCE verifier whose S256 hash
//!   was stored. The verifier is never stored; only the browser that
//!   started the flow has it.
//!
//! Failure modes: every rejection returns `OAuthStateInvalid` so callers
//! cannot tell which check failed; the reason is logged with a state hash.

use crate::{errors::*, oauth::*, types::*};
use tracing::warn;
use uuid::Uuid;
use zid_crypto::{blake3_hash, current_timestamp};
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::{Storage, StorageError};

use super::{AuthMethodsService, CF_OAUTH_STATES, CF_USED_NONCES};

/// How long a started OAuth flow stays valid.
pub(crate) const OAUTH_STATE_TTL_SECS: u64 = 600;

/// Prefix of the single-use markers kept in `CF_USED_NONCES`.
const USED_STATE_MARKER_PREFIX: &str = "oauth_state:";

/// The flow a request starts, or a callback expects its state to belong to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OAuthFlow {
    /// Sign in or sign up, without an authenticated identity.
    SignIn,
    /// Link a provider account to this authenticated identity.
    Link(Uuid),
}

impl OAuthFlow {
    fn purpose(self) -> OAuthPurpose {
        match self {
            OAuthFlow::SignIn => OAuthPurpose::SignIn,
            OAuthFlow::Link(_) => OAuthPurpose::Link,
        }
    }

    fn identity_id(self) -> Option<Uuid> {
        match self {
            OAuthFlow::SignIn => None,
            OAuthFlow::Link(identity_id) => Some(identity_id),
        }
    }

    fn accepts(self, state: &OAuthState) -> bool {
        state.purpose == self.purpose() && state.identity_id == self.identity_id()
    }
}

/// A started flow: the stored state and the verifier for the browser.
pub(super) struct StartedOAuthState {
    pub stored: OAuthState,
    pub code_verifier: String,
}

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Create and store a state for `flow`.
    pub(super) async fn create_oauth_state(
        &self,
        flow: OAuthFlow,
        provider: OAuthProvider,
    ) -> Result<StartedOAuthState> {
        let pkce = generate_pkce();
        let now = current_timestamp();
        let stored = OAuthState {
            state: hex::encode(rand::random::<[u8; 32]>()),
            nonce: generate_oidc_nonce(),
            identity_id: flow.identity_id(),
            provider,
            created_at: now,
            expires_at: now + OAUTH_STATE_TTL_SECS,
            purpose: flow.purpose(),
            code_challenge: pkce.challenge,
        };
        self.storage
            .put(CF_OAUTH_STATES, &stored.state, &stored)
            .await?;
        Ok(StartedOAuthState {
            stored,
            code_verifier: pkce.verifier,
        })
    }

    /// Consume the state named by `request` and check it belongs to `flow`.
    pub(super) async fn consume_oauth_state(
        &self,
        request: &OAuthCompleteRequest,
        flow: OAuthFlow,
    ) -> Result<OAuthState> {
        let state = self.load_oauth_state(request).await?;
        self.claim_oauth_state(&state).await?;
        if let Some(reason) = rejection_reason(&state, request, flow, current_timestamp()) {
            warn!(
                provider = ?request.provider,
                state_hash = %state_hash_for_log(&request.state),
                reason,
                "OAuth state rejected"
            );
            return Err(AuthMethodsError::OAuthStateInvalid);
        }
        Ok(state)
    }

    async fn load_oauth_state(&self, request: &OAuthCompleteRequest) -> Result<OAuthState> {
        let state_hash = state_hash_for_log(&request.state);
        match self.storage.get(CF_OAUTH_STATES, &request.state).await {
            Ok(Some(state)) => Ok(state),
            Ok(None) => {
                warn!(state_hash = %state_hash, "OAuth state not found");
                Err(AuthMethodsError::OAuthStateInvalid)
            }
            // A row written before PKCE was added cannot be completed.
            Err(StorageError::Deserialization(_)) => {
                warn!(state_hash = %state_hash, "OAuth state in an old format");
                Err(AuthMethodsError::OAuthStateInvalid)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Mark the state used; only the first caller on any instance succeeds.
    async fn claim_oauth_state(&self, state: &OAuthState) -> Result<()> {
        let marker = format!(
            "{USED_STATE_MARKER_PREFIX}{}",
            hex::encode(blake3_hash(state.state.as_bytes()))
        );
        let claimed = self
            .storage
            .put_if_absent(CF_USED_NONCES, &marker, &state.expires_at)
            .await?;
        // The marker enforces single use; deleting the row only tidies up,
        // and expiry cleanup removes it if this fails.
        if let Err(e) = self.storage.delete(CF_OAUTH_STATES, &state.state).await {
            warn!(error = %e, "Failed to delete consumed OAuth state");
        }
        if !claimed {
            warn!(
                state_hash = %state_hash_for_log(&state.state),
                "OAuth state already used"
            );
            return Err(AuthMethodsError::OAuthStateInvalid);
        }
        Ok(())
    }
}

/// Why `state` cannot complete `request` for `flow` at `now`, if it cannot.
fn rejection_reason(
    state: &OAuthState,
    request: &OAuthCompleteRequest,
    flow: OAuthFlow,
    now: u64,
) -> Option<&'static str> {
    if state.expires_at < now {
        return Some("expired");
    }
    if state.provider != request.provider {
        return Some("provider mismatch");
    }
    if !flow.accepts(state) {
        return Some("purpose or identity mismatch");
    }
    if !verify_pkce(&request.code_verifier, &state.code_challenge) {
        return Some("PKCE verifier mismatch");
    }
    None
}

/// Short hash of a state for logs; the state itself is a bearer secret.
pub(super) fn state_hash_for_log(state: &str) -> String {
    let hash = blake3_hash(state.as_bytes());
    hex::encode(&hash[..8])
}
