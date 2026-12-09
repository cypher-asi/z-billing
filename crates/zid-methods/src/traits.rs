//! Auth Methods trait definitions.

use crate::{errors::Result, types::*};
use async_trait::async_trait;
use uuid::Uuid;

/// Auth Methods subsystem trait
#[async_trait]
pub trait AuthMethods: Send + Sync {
    /// Create an authentication challenge
    ///
    /// Returns a structured challenge that the client must sign with their machine key.
    async fn create_challenge(&self, request: ChallengeRequest) -> Result<Challenge>;

    /// Authenticate with Machine Key challenge-response
    ///
    /// Verifies the signature on the challenge and returns an auth result.
    async fn authenticate_machine(
        &self,
        response: ChallengeResponse,
        ip_address: String,
        user_agent: String,
    ) -> Result<AuthResult>;

    /// OPAQUE email login – step 1.
    ///
    /// Returns a `CredentialResponse` and an ephemeral login state ID. The
    /// attempt is counted against the address and account from the client
    /// IP bucket of `ip_address`.
    async fn email_login_init(
        &self,
        request: EmailLoginInitRequest,
        ip_address: String,
    ) -> Result<EmailLoginInitResponse>;

    /// OPAQUE email login – step 2.
    ///
    /// Verifies the `CredentialFinalization` and issues a session.
    async fn email_login_finish(
        &self,
        request: EmailLoginFinishRequest,
        ip_address: String,
        user_agent: String,
    ) -> Result<AuthResult>;

    /// OPAQUE email credential attachment – step 1 (authenticated).
    async fn email_credential_register_init(
        &self,
        identity_id: Uuid,
        request: EmailRegisterInitRequest,
    ) -> Result<EmailRegisterInitResponse>;

    /// OPAQUE email credential attachment – step 2 (authenticated).
    async fn email_credential_register_finish(
        &self,
        identity_id: Uuid,
        request: EmailRegisterFinishRequest,
    ) -> Result<Option<crate::email_token::IssuedEmailToken>>;

    /// Initiate OAuth link flow
    ///
    /// Generates OAuth state and returns authorization URL.
    async fn oauth_initiate(
        &self,
        identity_id: Uuid,
        provider: OAuthProvider,
    ) -> Result<OAuthInitiateResponse>;

    /// Initiate OAuth login flow
    ///
    /// Generates OAuth state for login and returns authorization URL.
    async fn oauth_initiate_login(&self, provider: OAuthProvider) -> Result<OAuthInitiateResponse>;

    /// Complete OAuth link flow
    ///
    /// Exchanges code for tokens, gets user info, and links to identity.
    async fn oauth_complete(
        &self,
        identity_id: Uuid,
        request: OAuthCompleteRequest,
    ) -> Result<Uuid>;

    /// Authenticate with OAuth
    ///
    /// Performs OAuth flow and returns auth result if account is linked.
    async fn authenticate_oauth(
        &self,
        request: OAuthCompleteRequest,
        ip_address: String,
        user_agent: String,
    ) -> Result<AuthResult>;

    /// Remove a sign-in method from the identity.
    ///
    /// Fails with `SignInMethodNotFound` when the identity has no such method
    /// and `LastSignInMethod` when it is the identity's only way in.
    async fn remove_credential(&self, identity_id: Uuid, credential: &CredentialRef) -> Result<()>;

    /// Make one of the identity's sign-in methods its primary one.
    async fn set_primary_credential(
        &self,
        identity_id: Uuid,
        credential: &CredentialRef,
    ) -> Result<CredentialRef>;

    /// Every email, OAuth and wallet sign-in method of the identity, oldest
    /// first, with its primary method marked.
    async fn list_credentials(&self, identity_id: Uuid) -> Result<Vec<CredentialInfo>>;
}

pub use crate::credentials::{CredentialInfo, CredentialRef, CredentialType};
