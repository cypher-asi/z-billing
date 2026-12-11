//! The back-channel authorization-code exchange with zauth.
//!
//! One `reqwest::Client` is built per process: ten second total timeout, no
//! redirects followed, and the response body read in chunks up to 64 KiB.
//! Failures are classified so the handler can tell "zauth refused this code"
//! (the user is not signed in) from "zauth could not be asked" (unavailable).

use std::time::Duration;

use reqwest::header::ACCEPT;
use reqwest::redirect::Policy;
use serde::Deserialize;

use super::config::RedirectSignInConfig;

const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

/// Why a code did not become an access token.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ExchangeError {
    /// The token endpoint answered 400 or 401: the code is not valid.
    #[error("token endpoint refused the code with status {0}")]
    Rejected(u16),
    /// Any other non-200 answer, including redirects.
    #[error("token endpoint answered status {0}")]
    Status(u16),
    /// The request failed or timed out.
    #[error("token endpoint request failed: {0}")]
    Transport(#[from] reqwest::Error),
    /// The answer exceeds the 64 KiB limit.
    #[error("token endpoint response is too large")]
    TooLarge,
    /// The answer is not a bearer access token response.
    #[error("token endpoint response is not a bearer access token")]
    BadBody,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    token_type: Option<String>,
}

/// An enabled redirect flow: its settings and the client that exchanges codes.
#[derive(Debug, Clone)]
pub(crate) struct RedirectSignIn {
    config: RedirectSignInConfig,
    client: reqwest::Client,
}

impl RedirectSignIn {
    pub(crate) fn new(config: RedirectSignInConfig) -> Result<Self, reqwest::Error> {
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .timeout(EXCHANGE_TIMEOUT)
            .build()?;
        Ok(Self { config, client })
    }

    pub(crate) fn config(&self) -> &RedirectSignInConfig {
        &self.config
    }

    /// Trade `code` and its PKCE `verifier` for an access token.
    pub(crate) async fn exchange_code(
        &self,
        code: &str,
        verifier: &str,
    ) -> Result<String, ExchangeError> {
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", self.config.redirect_uri()),
            ("client_id", self.config.client_id()),
            ("code_verifier", verifier),
        ];
        let mut response = self
            .client
            .post(self.config.token_url().clone())
            .header(ACCEPT, "application/json")
            .form(&form)
            .send()
            .await?;
        match response.status().as_u16() {
            200 => {}
            status @ (400 | 401) => return Err(ExchangeError::Rejected(status)),
            status => return Err(ExchangeError::Status(status)),
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(ExchangeError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        parse_token(&body)
    }
}

fn parse_token(body: &[u8]) -> Result<String, ExchangeError> {
    let parsed: TokenResponse = serde_json::from_slice(body).map_err(|_| ExchangeError::BadBody)?;
    let bearer = match parsed.token_type.as_deref() {
        None => true,
        Some(kind) => kind.eq_ignore_ascii_case("bearer"),
    };
    if parsed.access_token.is_empty() || !bearer {
        return Err(ExchangeError::BadBody);
    }
    Ok(parsed.access_token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_response_needs_a_non_empty_token_and_bearer_type() {
        let ok = |body: &str| parse_token(body.as_bytes()).ok();
        assert_eq!(ok(r#"{"access_token":"t"}"#).as_deref(), Some("t"));
        assert_eq!(
            ok(r#"{"access_token":"t","token_type":"bearer","expires_in":900}"#).as_deref(),
            Some("t")
        );
        assert_eq!(
            ok(r#"{"access_token":"t","token_type":null}"#).as_deref(),
            Some("t")
        );
        for body in [
            "",
            "[]",
            "{}",
            r#"{"access_token":""}"#,
            r#"{"access_token":5}"#,
            r#"{"access_token":null}"#,
            r#"{"access_token":"t","token_type":"mac"}"#,
        ] {
            assert!(ok(body).is_none(), "{body}");
        }
    }
}
