//! zpay HTTP client implementation.

use reqwest::Client;
use std::fmt;
use std::time::Duration;

use crate::error::ClientError;
use crate::types::{
    ApiErrorResponse, BalanceResponse, BatchUsageRequest, BatchUsageResponse, CheckBalanceRequest,
    CheckBalanceResponse, ComputeUsageEvent, LlmUsageEvent, UsageMetric, UsageQuoteRequest,
    UsageQuoteResponse, UsageRequest, UsageResponse,
};

/// zpay API client.
///
/// Provides methods for reporting usage and checking balances.
///
/// Service requests are authenticated with `Authorization: Bearer <token>`,
/// where the token is a zauth access token for audience `z-billing`. zauth
/// access tokens are short-lived (at most 900 seconds), so callers should
/// swap in a refreshed token with [`ZBillingClient::with_access_token`].
#[derive(Clone)]
pub struct ZBillingClient {
    client: Client,
    base_url: String,
    access_token: String,
}

impl fmt::Debug for ZBillingClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZBillingClient")
            .field("base_url", &self.base_url)
            .field("access_token", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl ZBillingClient {
    /// Create a new zpay client.
    ///
    /// # Arguments
    ///
    /// * `base_url` - Base URL of the zpay service (e.g., `"http://z-billing:8080"`)
    /// * `access_token` - zauth access token for audience `z-billing`
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP client cannot be built.
    pub fn new(
        base_url: impl Into<String>,
        access_token: impl Into<String>,
    ) -> Result<Self, ClientError> {
        Self::with_options(base_url, access_token, ClientOptions::default())
    }

    /// Create a new zpay client with custom options.
    ///
    /// # Arguments
    ///
    /// * `base_url` - Base URL of the zpay service (e.g., `"http://z-billing:8080"`)
    /// * `access_token` - zauth access token for audience `z-billing`
    /// * `options` - Client options
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP client cannot be built.
    pub fn with_options(
        base_url: impl Into<String>,
        access_token: impl Into<String>,
        options: ClientOptions,
    ) -> Result<Self, ClientError> {
        let client = Client::builder()
            .timeout(Duration::from_secs(options.timeout_seconds))
            .build()
            .map_err(|e| ClientError::Configuration(format!("Failed to build HTTP client: {e}")))?;

        Ok(Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            access_token: access_token.into(),
        })
    }

    /// Replace the zauth access token (audience `z-billing`) used for service requests.
    ///
    /// zauth access tokens live at most 900 seconds; use this to swap in a
    /// refreshed token while reusing the underlying HTTP client.
    #[must_use]
    pub fn with_access_token(mut self, access_token: impl Into<String>) -> Self {
        self.access_token = access_token.into();
        self
    }

    /// Report LLM usage.
    ///
    /// This is a convenience method that constructs a usage request for LLM tokens.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the server returns an error.
    pub async fn report_llm_usage(
        &self,
        event: LlmUsageEvent,
    ) -> Result<UsageResponse, ClientError> {
        let request = UsageRequest {
            event_id: event.event_id,
            user_id: event.user_id,
            agent_id: event.agent_id,
            metric: UsageMetric::LlmTokens {
                provider: event.provider,
                model: event.model,
                input_tokens: event.input_tokens,
                output_tokens: event.output_tokens,
            },
            cost_cents: None,
            metadata: event.metadata,
        };

        self.report_usage(request).await
    }

    /// Report compute usage.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the server returns an error.
    pub async fn report_compute_usage(
        &self,
        event: ComputeUsageEvent,
    ) -> Result<UsageResponse, ClientError> {
        let request = UsageRequest {
            event_id: event.event_id,
            user_id: event.user_id,
            agent_id: event.agent_id,
            metric: UsageMetric::Compute {
                cpu_hours: event.cpu_hours,
                memory_gb_hours: event.memory_gb_hours,
            },
            cost_cents: None,
            metadata: event.metadata,
        };

        self.report_usage(request).await
    }

    /// Report a generic usage event.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the server returns an error.
    pub async fn report_usage(&self, request: UsageRequest) -> Result<UsageResponse, ClientError> {
        let url = format!("{}/v1/usage", self.base_url);

        let response = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .json(&request)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Quote generic usage without deducting credits.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the server returns an error.
    pub async fn quote_usage(
        &self,
        request: UsageQuoteRequest,
    ) -> Result<UsageQuoteResponse, ClientError> {
        let url = format!("{}/v1/usage/quote", self.base_url);

        let response = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .json(&request)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Quote LLM token usage without deducting credits.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the server returns an error.
    pub async fn quote_llm_usage(
        &self,
        provider: impl Into<String>,
        model: impl Into<String>,
        input_tokens: u64,
        output_tokens: u64,
        zero_pro_user: bool,
    ) -> Result<UsageQuoteResponse, ClientError> {
        self.quote_usage(UsageQuoteRequest {
            metric: UsageMetric::LlmTokens {
                provider: provider.into(),
                model: model.into(),
                input_tokens,
                output_tokens,
            },
            zero_pro_user: Some(zero_pro_user),
        })
        .await
    }

    /// Report multiple usage events in a batch.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the server returns an error.
    pub async fn report_usage_batch(
        &self,
        events: Vec<UsageRequest>,
    ) -> Result<BatchUsageResponse, ClientError> {
        let url = format!("{}/v1/usage/batch", self.base_url);
        let request = BatchUsageRequest { events };

        let response = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .json(&request)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Check if a user has sufficient balance.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the server returns an error.
    pub async fn check_balance(
        &self,
        user_id: impl Into<String>,
        required_cents: i64,
    ) -> Result<CheckBalanceResponse, ClientError> {
        let url = format!("{}/v1/usage/check", self.base_url);
        let request = CheckBalanceRequest {
            user_id: user_id.into(),
            required_cents,
            provider: None,
            model: None,
        };

        let response = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .json(&request)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Check balance using a model-aware reserve derived by zpay.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the server returns an error.
    pub async fn check_model_balance(
        &self,
        user_id: impl Into<String>,
        provider: impl Into<String>,
        model: impl Into<String>,
    ) -> Result<CheckBalanceResponse, ClientError> {
        let url = format!("{}/v1/usage/check", self.base_url);
        let request = CheckBalanceRequest {
            user_id: user_id.into(),
            required_cents: 0,
            provider: Some(provider.into()),
            model: Some(model.into()),
        };

        let response = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .json(&request)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Get a user's current balance (requires a user JWT, not the service access token).
    ///
    /// This method is typically used by the user-facing dashboard, not by services.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the server returns an error.
    pub async fn get_balance(&self, user_jwt: &str) -> Result<BalanceResponse, ClientError> {
        let url = format!("{}/v1/credits/balance", self.base_url);

        let response = self
            .client
            .get(&url)
            .header("authorization", format!("Bearer {user_jwt}"))
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Handle API response and convert errors.
    async fn handle_response<T: serde::de::DeserializeOwned>(
        &self,
        response: reqwest::Response,
    ) -> Result<T, ClientError> {
        let status = response.status();

        if status.is_success() {
            return Ok(response.json().await?);
        }

        // Try to parse error response
        let error_body: Result<ApiErrorResponse, _> = response.json().await;

        match error_body {
            Ok(api_error) => {
                let code = api_error.error.code.as_str();
                let message = api_error.error.message;

                // Map specific error codes to typed errors
                match code {
                    "insufficient_credits" => {
                        let balance = api_error
                            .error
                            .details
                            .as_ref()
                            .and_then(|d| d.get("balance"))
                            .and_then(serde_json::Value::as_i64)
                            .unwrap_or(0);
                        let required = api_error
                            .error
                            .details
                            .as_ref()
                            .and_then(|d| d.get("required"))
                            .and_then(serde_json::Value::as_i64)
                            .unwrap_or(0);

                        Err(ClientError::InsufficientCredits { balance, required })
                    }
                    "duplicate_event" => Err(ClientError::DuplicateEvent { event_id: message }),
                    "not_found" if message.contains("Account") => {
                        Err(ClientError::AccountNotFound {
                            user_id: message.replace("Account not found: ", ""),
                        })
                    }
                    _ => Err(ClientError::Api {
                        code: code.to_string(),
                        message,
                        status: status.as_u16(),
                    }),
                }
            }
            Err(_) => Err(ClientError::Api {
                code: "unknown".to_string(),
                message: format!("HTTP {status}"),
                status: status.as_u16(),
            }),
        }
    }
}

/// Client options for customization.
#[derive(Debug, Clone, Copy)]
pub struct ClientOptions {
    /// Request timeout in seconds (default: 30).
    pub timeout_seconds: u64,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            timeout_seconds: 30,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const TEST_TOKEN: &str = "test-zauth-access-token";

    #[test]
    fn client_creation() {
        let client = ZBillingClient::new("http://localhost:8080", TEST_TOKEN).unwrap();
        assert_eq!(client.base_url, "http://localhost:8080");
        assert_eq!(client.access_token, TEST_TOKEN);
    }

    #[test]
    fn client_trims_trailing_slash() {
        let client = ZBillingClient::new("http://localhost:8080/", TEST_TOKEN).unwrap();
        assert_eq!(client.base_url, "http://localhost:8080");
    }

    #[test]
    fn client_options() {
        let options = ClientOptions { timeout_seconds: 5 };
        let client =
            ZBillingClient::with_options("http://localhost:8080", TEST_TOKEN, options).unwrap();
        assert_eq!(client.base_url, "http://localhost:8080");
        assert_eq!(client.access_token, TEST_TOKEN);
    }

    #[test]
    fn with_access_token_replaces_token() {
        let client = ZBillingClient::new("http://localhost:8080", TEST_TOKEN)
            .unwrap()
            .with_access_token("refreshed-token");
        assert_eq!(client.access_token, "refreshed-token");
        assert_eq!(client.base_url, "http://localhost:8080");
    }

    #[test]
    fn debug_redacts_access_token() {
        let client = ZBillingClient::new("http://localhost:8080", TEST_TOKEN).unwrap();
        let debug = format!("{client:?}");
        assert!(
            !debug.contains(TEST_TOKEN),
            "token leaked in Debug: {debug}"
        );
        assert!(debug.contains("<redacted>"));
        assert!(debug.contains("http://localhost:8080"));
    }

    #[tokio::test]
    async fn service_requests_send_bearer_token_without_api_key() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/v1/usage"))
            .and(header("authorization", format!("Bearer {TEST_TOKEN}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "success": true,
                "balance_cents": 900,
                "cost_cents": 100,
                "transaction_id": "txn_1",
            })))
            .expect(1)
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/v1/usage/check"))
            .and(header("authorization", format!("Bearer {TEST_TOKEN}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sufficient": true,
                "balance_cents": 900,
                "required_cents": 50,
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = ZBillingClient::new(server.uri(), TEST_TOKEN).unwrap();

        let usage = client
            .report_llm_usage(LlmUsageEvent {
                event_id: "evt_1".to_string(),
                user_id: "user-1".to_string(),
                agent_id: None,
                provider: "anthropic".to_string(),
                model: "claude-3-5-sonnet".to_string(),
                input_tokens: 10,
                output_tokens: 5,
                metadata: None,
            })
            .await
            .unwrap();
        assert_eq!(usage.transaction_id, "txn_1");

        let check = client.check_balance("user-1", 50).await.unwrap();
        assert!(check.sufficient);

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert!(request.headers.get("x-api-key").is_none());
            assert!(request.headers.get("x-service-name").is_none());
        }
    }

    #[tokio::test]
    async fn refreshed_token_is_used_for_requests() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/v1/usage/check"))
            .and(header("authorization", "Bearer refreshed-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sufficient": false,
                "balance_cents": 0,
                "required_cents": 50,
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = ZBillingClient::new(server.uri(), TEST_TOKEN)
            .unwrap()
            .with_access_token("refreshed-token");

        let check = client.check_balance("user-1", 50).await.unwrap();
        assert!(!check.sufficient);
    }
}
