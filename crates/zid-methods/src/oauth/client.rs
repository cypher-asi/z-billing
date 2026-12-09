//! Generic OAuth client for provider interactions.

use crate::errors::*;
use crate::oauth::config::{OAuthConfig, TokenEndpointAuth};
use crate::oauth::pkce::PKCE_METHOD_S256;
use crate::oauth::providers::epic::parse_epic_accounts;
use crate::oauth::types::{OAuthTokenResponse, OAuthUserInfo};
use reqwest::Client;
use std::collections::HashMap;
use std::time::Duration;
use url::Url;

/// Default timeout for HTTP requests (30 seconds)
const DEFAULT_TIMEOUT_SECS: u64 = 30;
/// Default connection timeout (10 seconds)
const CONNECT_TIMEOUT_SECS: u64 = 10;

/// OAuth client for provider interactions
pub struct OAuthClient {
    http_client: Client,
}

impl OAuthClient {
    /// Create a new OAuth client with default timeouts
    pub fn new() -> Self {
        let http_client = Client::builder()
            .timeout(Duration::from_secs(DEFAULT_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()
            .unwrap_or_else(|_| Client::new()); // Fallback to default if builder fails

        Self { http_client }
    }

    /// Build authorization URL with a PKCE S256 challenge
    pub fn build_auth_url(
        &self,
        config: &OAuthConfig,
        state: &str,
        code_challenge: &str,
    ) -> Result<String> {
        let mut url = Url::parse(&config.auth_url).map_err(|e| {
            AuthMethodsError::OAuthConfigInvalid(format!("Invalid auth URL: {}", e))
        })?;

        url.query_pairs_mut()
            .append_pair("client_id", &config.client_id)
            .append_pair("redirect_uri", &config.redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", &config.scopes.join(" "))
            .append_pair("state", state)
            .append_pair("code_challenge", code_challenge)
            .append_pair("code_challenge_method", PKCE_METHOD_S256);

        Ok(url.to_string())
    }

    /// Exchange authorization code for access token, proving PKCE
    pub async fn exchange_code(
        &self,
        config: &OAuthConfig,
        code: &str,
        code_verifier: &str,
    ) -> Result<OAuthTokenResponse> {
        let mut params = HashMap::new();
        params.insert("grant_type", "authorization_code");
        params.insert("code", code);
        params.insert("redirect_uri", &config.redirect_uri);
        params.insert("client_id", &config.client_id);
        params.insert("code_verifier", code_verifier);

        let mut request = self.http_client.post(&config.token_url);
        match config.token_auth {
            TokenEndpointAuth::ClientSecretPost => {
                params.insert("client_secret", &config.client_secret);
            }
            TokenEndpointAuth::ClientSecretBasic => {
                request = request.basic_auth(&config.client_id, Some(&config.client_secret));
            }
        }

        let response = request.form(&params).send().await.map_err(|e| {
            AuthMethodsError::OAuthProviderError(format!("Token exchange failed: {}", e))
        })?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(AuthMethodsError::OAuthProviderError(format!(
                "Token exchange failed with status {}: {}",
                status, body
            )));
        }

        let token_response: OAuthTokenResponse = response.json().await.map_err(|e| {
            AuthMethodsError::OAuthProviderError(format!("Failed to parse token response: {}", e))
        })?;

        Ok(token_response)
    }

    /// Get user info from provider
    pub async fn get_user_info(
        &self,
        config: &OAuthConfig,
        access_token: &str,
    ) -> Result<OAuthUserInfo> {
        let request = self
            .http_client
            .get(&config.user_info_url)
            .bearer_auth(access_token);
        parse_user_info(&fetch_json(request, "User info").await?)
    }

    /// Read the Epic Games account the token was issued for.
    ///
    /// Epic's account endpoint needs the account ID as an `accountId` query
    /// parameter and answers with an array of accounts; the ID comes from
    /// the token response, which Epic returns over the client-authenticated
    /// token request, so it is the account the user signed in with.
    pub async fn get_epic_account(
        &self,
        config: &OAuthConfig,
        tokens: &OAuthTokenResponse,
    ) -> Result<OAuthUserInfo> {
        let account_id = tokens.account_id.as_deref().ok_or_else(|| {
            AuthMethodsError::OAuthProviderError(
                "Epic Games token response has no account_id".to_string(),
            )
        })?;
        let request = self
            .http_client
            .get(&config.user_info_url)
            .query(&[("accountId", account_id)])
            .bearer_auth(&tokens.access_token);
        parse_epic_accounts(
            &fetch_json(request, "Epic Games account").await?,
            account_id,
        )
    }
}

/// Send `request` and read a JSON body from a successful response.
async fn fetch_json(request: reqwest::RequestBuilder, what: &str) -> Result<serde_json::Value> {
    let response = request
        .send()
        .await
        .map_err(|e| AuthMethodsError::OAuthProviderError(format!("{what} request failed: {e}")))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(AuthMethodsError::OAuthProviderError(format!(
            "{what} request failed with status {status}: {body}"
        )));
    }

    response.json().await.map_err(|e| {
        AuthMethodsError::OAuthProviderError(format!("Failed to parse {what} response: {e}"))
    })
}

/// Read user info from a provider response.
///
/// Formats vary: Google answers with a flat object, X wraps the user in
/// `data` (`{"data": {"id", "name", "username"}}`).
fn parse_user_info(json: &serde_json::Value) -> Result<OAuthUserInfo> {
    let user = json.get("data").filter(|d| d.is_object()).unwrap_or(json);
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| user[*key].as_str())
            .map(str::to_string)
    };
    let id = text(&["id", "sub", "account_id", "accountId"])
        .ok_or_else(|| AuthMethodsError::OAuthProviderError("Missing user ID".to_string()))?;

    Ok(OAuthUserInfo {
        id,
        email: text(&["email"]),
        name: text(&["name", "display_name", "displayName", "username"]),
        picture: text(&["picture", "avatar", "profile_image_url"]),
    })
}

impl Default for OAuthClient {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oauth::config::OAuthConfig;

    #[test]
    fn auth_url_carries_state_and_s256_challenge_for_every_provider() {
        let redirect = "http://localhost/callback".to_string();
        let configs = [
            OAuthConfig::google("c".into(), "s".into(), redirect.clone()),
            OAuthConfig::x("c".into(), "s".into(), redirect.clone()),
            OAuthConfig::epic_games("c".into(), "s".into(), redirect),
        ];
        for config in configs {
            let url = OAuthClient::new()
                .build_auth_url(&config, "test_state", "test_challenge")
                .unwrap();
            assert!(url.contains("client_id=c"), "{url}");
            assert!(url.contains("state=test_state"), "{url}");
            assert!(url.contains("response_type=code"), "{url}");
            assert!(url.contains("code_challenge=test_challenge"), "{url}");
            assert!(url.contains("code_challenge_method=S256"), "{url}");
        }
    }

    #[test]
    fn user_info_reads_flat_and_x_wrapped_responses() {
        let google = serde_json::json!({"id": "g1", "email": "a@b.c", "name": "A"});
        let x = serde_json::json!({"data": {"id": "x1", "name": "X User", "username": "xu"}});
        let parsed = parse_user_info(&google).unwrap();
        assert_eq!(
            (parsed.id.as_str(), parsed.email.as_deref()),
            ("g1", Some("a@b.c"))
        );
        let parsed = parse_user_info(&x).unwrap();
        assert_eq!(
            (parsed.id.as_str(), parsed.name.as_deref()),
            ("x1", Some("X User"))
        );
        assert!(parse_user_info(&serde_json::json!({"data": {}})).is_err());
    }

    /// Serves one HTTP request on loopback with `body` as a JSON 200 reply,
    /// and returns the base URL plus a handle yielding the raw request.
    async fn serve_once(body: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            while !request_complete(&request) {
                let n = stream.read(&mut buf).await.unwrap();
                assert!(n > 0, "client closed before sending the full request");
                request.extend_from_slice(&buf[..n]);
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        });
        (base, handle)
    }

    fn request_complete(request: &[u8]) -> bool {
        let text = String::from_utf8_lossy(request);
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            return false;
        };
        let length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        body.len() >= length
    }

    fn local_config(base: &str) -> OAuthConfig {
        let mut config = OAuthConfig::google(
            "test_client".to_string(),
            "test_secret".to_string(),
            "http://localhost/callback".to_string(),
        );
        config.token_url = format!("{base}/token");
        config.user_info_url = format!("{base}/userinfo");
        config
    }

    #[tokio::test]
    async fn exchange_code_posts_form_and_parses_token() {
        let (base, server) =
            serve_once(r#"{"access_token":"at-1","token_type":"Bearer","expires_in":3600}"#).await;
        let config = local_config(&base);

        let token = OAuthClient::new()
            .exchange_code(&config, "code-1", "verifier-1")
            .await
            .unwrap();

        assert_eq!(token.access_token, "at-1");
        assert_eq!(token.expires_in, Some(3600));
        let request = server.await.unwrap();
        assert!(request.starts_with("POST /token "));
        assert!(request.contains("grant_type=authorization_code"));
        assert!(request.contains("code=code-1"));
        assert!(request.contains("code_verifier=verifier-1"));
        assert!(request.contains("client_secret=test_secret"));
    }

    #[tokio::test]
    async fn get_user_info_sends_bearer_and_maps_sub() {
        let (base, server) = serve_once(r#"{"sub":"user-1","email":"a@example.com"}"#).await;
        let config = local_config(&base);

        let info = OAuthClient::new()
            .get_user_info(&config, "at-1")
            .await
            .unwrap();

        assert_eq!(info.id, "user-1");
        assert_eq!(info.email.as_deref(), Some("a@example.com"));
        let request = server.await.unwrap().to_ascii_lowercase();
        assert!(request.starts_with("get /userinfo "));
        assert!(request.contains("authorization: bearer at-1"));
    }
}
