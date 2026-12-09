//! OAuth provider configuration.

/// Epic Account Services authorization page.
pub(crate) const EPIC_AUTH_URL: &str = "https://www.epicgames.com/id/authorize";
/// Epic token endpoint; v1 is deprecated in favour of v2.
pub(crate) const EPIC_TOKEN_URL: &str = "https://api.epicgames.dev/epic/oauth/v2/token";
/// Epic account lookup; takes one or more `accountId` query parameters.
pub(crate) const EPIC_ACCOUNTS_URL: &str = "https://api.epicgames.dev/epic/id/v2/accounts";

/// OAuth configuration for a provider
#[derive(Debug, Clone)]
pub struct OAuthConfig {
    /// Client ID
    pub client_id: String,
    /// Client secret
    pub client_secret: String,
    /// Authorization endpoint
    pub auth_url: String,
    /// Token exchange endpoint
    pub token_url: String,
    /// User info endpoint
    pub user_info_url: String,
    /// Redirect URI
    pub redirect_uri: String,
    /// Scopes to request
    pub scopes: Vec<String>,
    /// How the client authenticates at the token endpoint
    pub token_auth: TokenEndpointAuth,
}

/// Client authentication at the token endpoint (RFC 6749 section 2.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenEndpointAuth {
    /// `client_id` and `client_secret` in the form body.
    ClientSecretPost,
    /// HTTP Basic `client_id:client_secret`; X and Epic Games require it.
    ClientSecretBasic,
}

impl OAuthConfig {
    /// Create Google OAuth configuration
    pub fn google(client_id: String, client_secret: String, redirect_uri: String) -> Self {
        Self {
            client_id,
            client_secret,
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
            token_url: "https://oauth2.googleapis.com/token".to_string(),
            user_info_url: "https://www.googleapis.com/oauth2/v2/userinfo".to_string(),
            redirect_uri,
            scopes: vec![
                "openid".to_string(),
                "email".to_string(),
                "profile".to_string(),
            ],
            token_auth: TokenEndpointAuth::ClientSecretPost,
        }
    }

    /// Create X (Twitter) OAuth configuration
    pub fn x(client_id: String, client_secret: String, redirect_uri: String) -> Self {
        Self {
            client_id,
            client_secret,
            auth_url: "https://twitter.com/i/oauth2/authorize".to_string(),
            token_url: "https://api.twitter.com/2/oauth2/token".to_string(),
            user_info_url: "https://api.twitter.com/2/users/me".to_string(),
            redirect_uri,
            scopes: vec!["tweet.read".to_string(), "users.read".to_string()],
            token_auth: TokenEndpointAuth::ClientSecretBasic,
        }
    }

    /// Create Epic Games OAuth configuration
    ///
    /// Epic has no user-info endpoint keyed by the token alone: the account
    /// is read from `user_info_url` with the `accountId` the token response
    /// names (see `OAuthClient::get_epic_account`).
    pub fn epic_games(client_id: String, client_secret: String, redirect_uri: String) -> Self {
        Self {
            client_id,
            client_secret,
            auth_url: EPIC_AUTH_URL.to_string(),
            token_url: EPIC_TOKEN_URL.to_string(),
            user_info_url: EPIC_ACCOUNTS_URL.to_string(),
            redirect_uri,
            scopes: vec!["basic_profile".to_string()],
            token_auth: TokenEndpointAuth::ClientSecretBasic,
        }
    }
}
