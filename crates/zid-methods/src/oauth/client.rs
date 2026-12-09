//! Generic OAuth client for provider interactions.

use crate::errors::*;
use crate::oauth::config::OAuthConfig;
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

    /// Build authorization URL
    pub fn build_auth_url(&self, config: &OAuthConfig, state: &str) -> Result<String> {
        let mut url = Url::parse(&config.auth_url).map_err(|e| {
            AuthMethodsError::OAuthConfigInvalid(format!("Invalid auth URL: {}", e))
        })?;

        url.query_pairs_mut()
            .append_pair("client_id", &config.client_id)
            .append_pair("redirect_uri", &config.redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", &config.scopes.join(" "))
            .append_pair("state", state);

        Ok(url.to_string())
    }

    /// Exchange authorization code for access token
    pub async fn exchange_code(
        &self,
        config: &OAuthConfig,
        code: &str,
    ) -> Result<OAuthTokenResponse> {
        let mut params = HashMap::new();
        params.insert("grant_type", "authorization_code");
        params.insert("code", code);
        params.insert("redirect_uri", &config.redirect_uri);
        params.insert("client_id", &config.client_id);
        params.insert("client_secret", &config.client_secret);

        let response = self
            .http_client
            .post(&config.token_url)
            .form(&params)
            .send()
            .await
            .map_err(|e| {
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
        let response = self
            .http_client
            .get(&config.user_info_url)
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(|e| {
                AuthMethodsError::OAuthProviderError(format!("User info request failed: {}", e))
            })?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(AuthMethodsError::OAuthProviderError(format!(
                "User info request failed with status {}: {}",
                status, body
            )));
        }

        // Parse response based on provider format
        let json: serde_json::Value = response.json().await.map_err(|e| {
            AuthMethodsError::OAuthProviderError(format!("Failed to parse user info: {}", e))
        })?;

        // Extract user info (format varies by provider)
        let user_info = OAuthUserInfo {
            id: json["id"]
                .as_str()
                .or_else(|| json["sub"].as_str())
                .or_else(|| json["account_id"].as_str())
                .ok_or_else(|| AuthMethodsError::OAuthProviderError("Missing user ID".to_string()))?
                .to_string(),
            email: json["email"].as_str().map(|s| s.to_string()),
            name: json["name"]
                .as_str()
                .or_else(|| json["display_name"].as_str())
                .map(|s| s.to_string()),
            picture: json["picture"]
                .as_str()
                .or_else(|| json["avatar"].as_str())
                .map(|s| s.to_string()),
        };

        Ok(user_info)
    }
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
    fn test_build_auth_url() {
        let config = OAuthConfig::google(
            "test_client".to_string(),
            "test_secret".to_string(),
            "http://localhost/callback".to_string(),
        );

        let client = OAuthClient::new();
        let url = client.build_auth_url(&config, "test_state").unwrap();

        assert!(url.contains("client_id=test_client"));
        assert!(url.contains("state=test_state"));
        assert!(url.contains("response_type=code"));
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
            .exchange_code(&config, "code-1")
            .await
            .unwrap();

        assert_eq!(token.access_token, "at-1");
        assert_eq!(token.expires_in, Some(3600));
        let request = server.await.unwrap();
        assert!(request.starts_with("POST /token "));
        assert!(request.contains("grant_type=authorization_code"));
        assert!(request.contains("code=code-1"));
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
