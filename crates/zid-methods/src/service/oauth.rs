//! OAuth 2.0 and OIDC sign-in, sign-up and account linking.
//!
//! Every flow starts with a state bound to its purpose and a PKCE verifier
//! held by the browser (see `oauth_state`). Sign-in never links an account
//! to an existing identity: it signs in through an existing link or creates
//! a new identity. Linking only attaches an account to the identity that
//! started the link flow, and never moves a link away from another identity.

use crate::{errors::*, oauth::*, types::*};
use tracing::info;
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::IdentityCore;
use zid_policy::{Operation, PolicyEngine, Verdict};
use zid_storage::Storage;

use super::oauth_state::{state_hash_for_log, OAuthFlow};
use super::{AuthMethodsService, OAuthProviderConfig, CF_OAUTH_LINKS, CF_OAUTH_LINKS_BY_IDENTITY};

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore + 'static,
    P: PolicyEngine + 'static,
    S: Storage + 'static,
{
    /// Start linking `provider` to `identity_id` (authenticated caller).
    pub(super) async fn oauth_initiate(
        &self,
        identity_id: Uuid,
        provider: OAuthProvider,
    ) -> Result<OAuthInitiateResponse> {
        info!(identity_id = %identity_id, provider = ?provider, "Initiating OAuth link flow");
        self.load_active_identity(identity_id).await?;
        self.start_oauth_flow(OAuthFlow::Link(identity_id), provider)
            .await
    }

    /// Start signing in (or signing up) with `provider`.
    pub(super) async fn oauth_initiate_login(
        &self,
        provider: OAuthProvider,
    ) -> Result<OAuthInitiateResponse> {
        info!(provider = ?provider, "Initiating OAuth login flow");
        self.start_oauth_flow(OAuthFlow::SignIn, provider).await
    }

    async fn start_oauth_flow(
        &self,
        flow: OAuthFlow,
        provider: OAuthProvider,
    ) -> Result<OAuthInitiateResponse> {
        // Fail before storing anything when the provider is unavailable.
        let config = self.oauth_config(provider)?;
        let started = self.create_oauth_state(flow, provider).await?;
        let auth_url = build_provider_auth_url(&config, &started.stored)?;

        info!(
            provider = ?provider,
            state_hash = %state_hash_for_log(&started.stored.state),
            "OAuth flow initiated"
        );

        Ok(OAuthInitiateResponse {
            auth_url,
            state: started.stored.state,
            code_verifier: started.code_verifier,
        })
    }

    /// Complete a link flow started by `identity_id`.
    pub(super) async fn oauth_complete(
        &self,
        identity_id: Uuid,
        request: OAuthCompleteRequest,
    ) -> Result<Uuid> {
        let profile = self
            .finish_oauth_exchange(&request, OAuthFlow::Link(identity_id))
            .await?;
        let link = self
            .link_oauth_account(identity_id, request.provider, profile)
            .await?;
        Ok(link.link_id)
    }

    /// Complete a sign-in flow; creates the identity on first sign-in.
    pub(super) async fn authenticate_oauth(
        &self,
        request: OAuthCompleteRequest,
        ip_address: String,
        user_agent: String,
    ) -> Result<AuthResult> {
        info!(provider = ?request.provider, "Authenticating with OAuth provider");

        let profile = self
            .finish_oauth_exchange(&request, OAuthFlow::SignIn)
            .await?;
        let (identity_id, created_machine_id) =
            self.sign_in_or_sign_up(request.provider, &profile).await?;
        let identity = self.load_active_identity(identity_id).await?;
        let machine_id = match created_machine_id {
            Some(machine_id) => machine_id,
            None => self.create_virtual_machine(identity_id).await?,
        };
        let decision = self
            .evaluate_oauth_login(&identity, identity_id, machine_id, ip_address, user_agent)
            .await?;

        if decision.verdict != Verdict::Allow {
            return Err(AuthMethodsError::PolicyDenied(decision.reason));
        }

        self.policy
            .record_attempt(identity_id, Operation::Login, true)
            .await?;

        info!(identity_id = %identity_id, "OAuth authentication successful");

        Ok(self.build_oauth_auth_result(&identity, identity_id, machine_id))
    }

    /// Revoke an OAuth link for an identity.
    pub(super) async fn revoke_oauth_link(
        &self,
        identity_id: Uuid,
        provider: OAuthProvider,
    ) -> Result<()> {
        info!(identity_id = %identity_id, provider = ?provider, "Revoking OAuth link");

        let identity_index_key = format!("{}:{}", identity_id, provider.as_str());
        let link_id: Uuid = self
            .storage
            .get(CF_OAUTH_LINKS_BY_IDENTITY, &identity_index_key)
            .await?
            .ok_or_else(|| AuthMethodsError::Other("OAuth link not found".to_string()))?;

        let link_key = format!("{}:{}", provider.as_str(), link_id);
        let mut link: OAuthLink = self
            .storage
            .get(CF_OAUTH_LINKS, &link_key)
            .await?
            .ok_or_else(|| AuthMethodsError::Other("OAuth link not found".to_string()))?;

        link.revoked = true;
        link.revoked_at = Some(current_timestamp());
        self.storage.put(CF_OAUTH_LINKS, &link_key, &link).await?;

        info!(identity_id = %identity_id, "OAuth link revoked");
        Ok(())
    }

    /// Consume the state for `flow`, exchange the code and read the account.
    async fn finish_oauth_exchange(
        &self,
        request: &OAuthCompleteRequest,
        flow: OAuthFlow,
    ) -> Result<OAuthProfile> {
        info!(
            provider = ?request.provider,
            state_hash = %state_hash_for_log(&request.state),
            "Completing OAuth flow"
        );

        let state = self.consume_oauth_state(request, flow).await?;
        let config = self.oauth_config(request.provider)?;
        let tokens = OAuthClient::new()
            .exchange_code(&config, &request.code, &request.code_verifier)
            .await?;
        self.fetch_oauth_profile(request.provider, &state, &config, &tokens)
            .await
    }

    /// Read the provider account: ID token for OIDC, user info otherwise.
    async fn fetch_oauth_profile(
        &self,
        provider: OAuthProvider,
        state: &OAuthState,
        config: &OAuthConfig,
        tokens: &OAuthTokenResponse,
    ) -> Result<OAuthProfile> {
        if provider == OAuthProvider::Google {
            let id_token = tokens
                .id_token
                .as_ref()
                .ok_or(AuthMethodsError::MissingIdToken)?;
            let claims = validate_id_token_with_cache(
                id_token,
                provider,
                &state.nonce,
                &config.client_id,
                &self.jwks_cache,
            )
            .await?;
            return Ok(OAuthProfile {
                provider_user_id: claims.sub,
                email: claims.email,
                email_verified: claims.email_verified,
                display_name: claims.name,
            });
        }

        let user_info = if provider == OAuthProvider::EpicGames {
            OAuthClient::new().get_epic_account(config, tokens).await?
        } else {
            OAuthClient::new()
                .get_user_info(config, &tokens.access_token)
                .await?
        };
        Ok(OAuthProfile {
            provider_user_id: user_info.id,
            email: user_info.email,
            email_verified: None,
            display_name: user_info.name,
        })
    }

    /// Identity and, for a new identity, its machine for this account.
    async fn sign_in_or_sign_up(
        &self,
        provider: OAuthProvider,
        profile: &OAuthProfile,
    ) -> Result<(Uuid, Option<Uuid>)> {
        let link_key = oauth_link_key(provider, &profile.provider_user_id);
        if let Some(link) = self.touch_oauth_link_for_sign_in(&link_key).await? {
            return Ok((link.identity_id, None));
        }

        info!(provider = ?provider, "No OAuth link yet; creating identity");
        let created = self
            .create_identity_via_oauth(provider, profile, None)
            .await?;
        Ok((created.identity_id, Some(created.machine_id)))
    }

    /// Client configuration for `provider`, if this server has credentials.
    pub(super) fn oauth_config(&self, provider: OAuthProvider) -> Result<OAuthConfig> {
        let provider_config = match provider {
            OAuthProvider::Google => self.oauth_configs.google.as_ref(),
            OAuthProvider::X => self.oauth_configs.x.as_ref(),
            OAuthProvider::EpicGames => self.oauth_configs.epic_games.as_ref(),
        }
        .filter(|config| is_configured(config))
        .ok_or_else(|| {
            AuthMethodsError::OAuthProviderNotConfigured(provider.as_str().to_string())
        })?;

        let (id, secret, redirect) = (
            provider_config.client_id.clone(),
            provider_config.client_secret.clone(),
            provider_config.redirect_uri.clone(),
        );
        #[allow(unused_mut)] // Only tests point the endpoints elsewhere.
        let mut config = match provider {
            OAuthProvider::Google => OAuthConfig::google(id, secret, redirect),
            OAuthProvider::X => OAuthConfig::x(id, secret, redirect),
            OAuthProvider::EpicGames => OAuthConfig::epic_games(id, secret, redirect),
        };
        #[cfg(test)]
        self.apply_test_oauth_endpoints(provider, &mut config);
        Ok(config)
    }
}

/// Authorization URL with state, PKCE challenge and, for OIDC, the nonce.
fn build_provider_auth_url(config: &OAuthConfig, state: &OAuthState) -> Result<String> {
    if state.provider == OAuthProvider::Google {
        build_auth_url_with_nonce(config, &state.state, &state.nonce, &state.code_challenge)
    } else {
        OAuthClient::new().build_auth_url(config, &state.state, &state.code_challenge)
    }
}

fn is_configured(config: &OAuthProviderConfig) -> bool {
    [
        &config.client_id,
        &config.client_secret,
        &config.redirect_uri,
    ]
    .iter()
    .all(|value| !value.trim().is_empty())
}

/// Key of an account's link in `CF_OAUTH_LINKS`.
pub(super) fn oauth_link_key(provider: OAuthProvider, provider_user_id: &str) -> String {
    format!("{}:{}", provider.as_str(), provider_user_id)
}
