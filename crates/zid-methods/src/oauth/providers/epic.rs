//! Epic Games OAuth provider implementation.

use crate::errors::{AuthMethodsError, Result};
use crate::oauth::config::{OAuthConfig, EPIC_ACCOUNTS_URL, EPIC_AUTH_URL, EPIC_TOKEN_URL};
use crate::oauth::providers::Provider;
use crate::oauth::types::OAuthUserInfo;

/// Epic Games OAuth provider
///
/// Epic Account Services: OAuth 2.0 authorization code flow with HTTP
/// Basic client authentication; the account is read by `accountId`.
pub struct EpicGamesProvider;

impl Provider for EpicGamesProvider {
    fn name(&self) -> &str {
        "Epic Games"
    }

    fn auth_url(&self) -> &str {
        EPIC_AUTH_URL
    }

    fn token_url(&self) -> &str {
        EPIC_TOKEN_URL
    }

    fn user_info_url(&self) -> &str {
        EPIC_ACCOUNTS_URL
    }

    fn scopes(&self) -> &[&str] {
        &["basic_profile"]
    }

    fn supports_oidc(&self) -> bool {
        false // Unknown, assuming no for now
    }

    fn discovery_url(&self) -> Option<&str> {
        None
    }

    fn build_config(
        &self,
        client_id: String,
        client_secret: String,
        redirect_uri: String,
    ) -> OAuthConfig {
        OAuthConfig::epic_games(client_id, client_secret, redirect_uri)
    }
}

/// The account `account_id` from Epic's account lookup response.
///
/// Epic answers `GET /epic/id/v2/accounts?accountId=...` with an array of
/// `{"accountId", "displayName", "preferredLanguage", "linkedAccounts"}`.
/// Epic does not share email addresses through this endpoint, and an
/// account may have no display name.
pub(crate) fn parse_epic_accounts(
    json: &serde_json::Value,
    account_id: &str,
) -> Result<OAuthUserInfo> {
    let accounts = json.as_array().ok_or_else(|| {
        AuthMethodsError::OAuthProviderError("Epic Games accounts response is not a list".into())
    })?;
    let account = accounts
        .iter()
        .find(|account| account["accountId"].as_str() == Some(account_id))
        .ok_or_else(|| {
            AuthMethodsError::OAuthProviderError(
                "Epic Games accounts response lacks the signed-in account".into(),
            )
        })?;

    Ok(OAuthUserInfo {
        id: account_id.to_string(),
        email: None,
        name: account["displayName"].as_str().map(str::to_string),
        picture: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_epic_provider() {
        let provider = EpicGamesProvider;

        assert_eq!(provider.name(), "Epic Games");
        assert!(!provider.supports_oidc());
        assert!(provider.discovery_url().is_none());
        assert!(provider.auth_url().contains("epicgames"));
        assert_eq!(provider.scopes().len(), 1);
    }

    #[test]
    fn test_epic_config() {
        let provider = EpicGamesProvider;
        let config = provider.build_config(
            "client_id".to_string(),
            "client_secret".to_string(),
            "http://localhost/callback".to_string(),
        );

        assert_eq!(config.client_id, "client_id");
        assert!(config.auth_url.contains("epicgames"));
        assert_eq!(config.token_url, EPIC_TOKEN_URL);
        assert_eq!(config.user_info_url, EPIC_ACCOUNTS_URL);
    }

    #[test]
    fn token_response_carries_epic_account_id() {
        let body = serde_json::json!({
            "scope": "basic_profile",
            "token_type": "bearer",
            "access_token": "eg1~access",
            "expires_in": 7200,
            "expires_at": "2024-01-01T02:00:00.000Z",
            "refresh_token": "eg1~refresh",
            "refresh_expires_in": 28800,
            "refresh_expires_at": "2024-01-01T08:00:00.000Z",
            "account_id": "4f4cbb8c2f3a4b5e9c0d1e2f3a4b5c6d",
            "client_id": "xyz",
            "application_id": "fghi",
            "acr": "AAL1",
            "auth_time": "2024-01-01T00:00:00.000Z"
        });
        let tokens: crate::oauth::OAuthTokenResponse = serde_json::from_value(body).unwrap();
        assert_eq!(
            tokens.account_id.as_deref(),
            Some("4f4cbb8c2f3a4b5e9c0d1e2f3a4b5c6d")
        );
    }

    #[test]
    fn accounts_response_yields_the_signed_in_account() {
        let body = serde_json::json!([
            {"accountId": "other", "displayName": "Other"},
            {"accountId": "me", "displayName": "Me", "preferredLanguage": "en",
             "linkedAccounts": [{"identityProviderId": "psn", "displayName": "MePsn"}]}
        ]);
        let account = parse_epic_accounts(&body, "me").unwrap();
        assert_eq!(
            (account.id.as_str(), account.name.as_deref()),
            ("me", Some("Me"))
        );
        assert!(account.email.is_none());

        let nameless = parse_epic_accounts(&serde_json::json!([{"accountId": "me"}]), "me");
        assert!(nameless.unwrap().name.is_none());
    }

    #[test]
    fn accounts_response_without_the_account_is_rejected() {
        let cases = [
            serde_json::json!([]),
            serde_json::json!([{"accountId": "someone-else"}]),
            serde_json::json!({"accountId": "me"}),
            serde_json::json!({"errorCode": "errors.com.epicgames.common.missing_parameter"}),
        ];
        for body in cases {
            assert!(parse_epic_accounts(&body, "me").is_err(), "{body}");
        }
    }
}
