//! Stripe API client implementation.

mod live;
pub(crate) use live::LiveCheckout;

use reqwest::Client;
use std::collections::HashMap;
use std::time::Duration;

use super::types::{
    CheckoutLineItem, CheckoutSession, Customer, PaymentIntent, PriceData, ProductData,
    StripeErrorResponse, StripeList,
};

/// Error type for Stripe operations.
#[derive(Debug, thiserror::Error)]
pub enum StripeError {
    /// HTTP request failed.
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),

    /// Stripe API returned an error.
    #[error("Stripe API error: {error_type} - {message}")]
    Api {
        /// Error type.
        error_type: String,
        /// Error message.
        message: String,
        /// Error code.
        code: Option<String>,
    },

    /// Serialization error.
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    /// Invalid webhook signature.
    #[error("Invalid webhook signature")]
    InvalidSignature,

    /// Configuration error.
    #[error("Configuration error: {0}")]
    Configuration(String),
}

/// Stripe API client.
#[derive(Debug, Clone)]
pub struct StripeClient {
    client: Client,
    api_key: String,
    webhook_secret: Option<String>,
    base_url: String,
}

impl StripeClient {
    /// Stripe API base URL.
    const BASE_URL: &'static str = "https://api.stripe.com/v1";

    /// Point this client at a stand-in Stripe API (tests only). Production
    /// code never calls this; no setting or request can change the base URL.
    #[doc(hidden)]
    #[must_use]
    pub fn with_base_url_for_tests(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// Whether this client holds a live-mode key (`sk_live_`/`rk_live_`).
    #[must_use]
    pub fn is_live(&self) -> bool {
        crate::config::is_live_stripe_key(&self.api_key)
    }

    /// Create a new Stripe client.
    ///
    /// # Arguments
    ///
    /// * `api_key` - Stripe secret API key (`sk_test_...` or `sk_live_...`)
    /// * `webhook_secret` - Optional webhook signing secret (whsec_...)
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP client cannot be built.
    pub fn new(
        api_key: impl Into<String>,
        webhook_secret: Option<String>,
    ) -> Result<Self, StripeError> {
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| StripeError::Configuration(format!("Failed to build HTTP client: {e}")))?;

        Ok(Self {
            client,
            api_key: api_key.into(),
            webhook_secret,
            base_url: Self::BASE_URL.to_owned(),
        })
    }

    /// Whether a webhook signing secret is configured.
    #[must_use]
    pub(crate) fn has_webhook_secret(&self) -> bool {
        self.webhook_secret.as_deref().is_some_and(|s| !s.trim().is_empty())
    }

    /// Create a new Stripe customer.
    ///
    /// # Arguments
    ///
    /// * `user_id` - Our internal user ID (stored as metadata)
    /// * `email` - Optional customer email
    /// * `name` - Optional customer name
    pub async fn create_customer(
        &self,
        user_id: &str,
        email: Option<&str>,
        name: Option<&str>,
    ) -> Result<Customer, StripeError> {
        let mut params = HashMap::new();
        params.insert("metadata[user_id]", user_id.to_string());

        if let Some(email) = email {
            params.insert("email", email.to_string());
        }
        if let Some(name) = name {
            params.insert("name", name.to_string());
        }

        let response = self
            .client
            .post(format!("{}/customers", self.base_url))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .form(&params)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Retrieve a Stripe Price by its configured ID.
    pub(crate) async fn get_price(&self, price_id: &str) -> Result<serde_json::Value, StripeError> {
        if price_id.is_empty() || !price_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(StripeError::Configuration("Invalid Stripe price ID".into()));
        }
        let response = self
            .client
            .get(format!("{}/prices/{}", self.base_url, price_id))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .send()
            .await?;
        self.handle_response(response).await
    }

    /// Every active product of the account, each with its `default_price`
    /// expanded, following Stripe's pagination.
    pub(crate) async fn list_active_products(&self) -> Result<Vec<serde_json::Value>, StripeError> {
        // 20 pages of 100 is far beyond any plan catalog; stop rather than loop.
        const MAX_PAGES: usize = 20;
        let mut products = Vec::new();
        let mut starting_after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut query = vec![
                ("active", "true".to_owned()),
                ("limit", "100".to_owned()),
                ("expand[]", "data.default_price".to_owned()),
            ];
            if let Some(after) = starting_after.take() {
                query.push(("starting_after", after));
            }
            let response = self
                .client
                .get(format!("{}/products", self.base_url))
                .basic_auth(&self.api_key, Option::<&str>::None)
                .query(&query)
                .send()
                .await?;
            let page: StripeList<serde_json::Value> = self.handle_response(response).await?;
            starting_after = page
                .data
                .last()
                .and_then(|product| product["id"].as_str())
                .map(str::to_owned);
            products.extend(page.data);
            if !page.has_more {
                return Ok(products);
            }
            if starting_after.is_none() {
                break;
            }
        }
        Err(StripeError::Configuration(
            "Stripe kept answering more product pages than expected".into(),
        ))
    }

    /// Get a customer by ID.
    pub async fn get_customer(&self, customer_id: &str) -> Result<Option<Customer>, StripeError> {
        let response = self
            .client
            .get(format!("{}/customers/{}", self.base_url, customer_id))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .send()
            .await?;

        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }

        self.handle_response(response).await.map(Some)
    }

    /// Create a Checkout session for purchasing credits.
    ///
    /// # Arguments
    ///
    /// * `customer_id` - Optional Stripe customer ID
    /// * `user_id` - Our internal user ID (`client_reference_id`)
    /// * `amount_cents` - Amount to charge in cents
    /// * `credits_amount` - Number of credits being purchased (for display)
    /// * `success_url` - URL to redirect on success
    /// * `cancel_url` - URL to redirect on cancel
    #[allow(clippy::too_many_arguments)] // Required for Stripe checkout parameters
    pub async fn create_checkout_session(
        &self,
        customer_id: Option<&str>,
        user_id: &str,
        amount_cents: i64,
        credits_amount: i64,
        success_url: &str,
        cancel_url: &str,
    ) -> Result<CheckoutSession, StripeError> {
        let line_item = CheckoutLineItem {
            price_data: PriceData {
                currency: "usd".to_string(),
                product_data: ProductData {
                    name: "Z Credits".to_string(),
                    description: Some(format!("{credits_amount} Z Credits for Aura Swarm")),
                },
                unit_amount: amount_cents,
            },
            quantity: 1,
        };

        let line_items_json = serde_json::to_string(&[line_item])?;

        let mut params = vec![
            ("mode", "payment".to_string()),
            ("success_url", success_url.to_string()),
            ("cancel_url", cancel_url.to_string()),
            ("client_reference_id", user_id.to_string()),
            ("line_items[0][price_data][currency]", "usd".to_string()),
            (
                "line_items[0][price_data][product_data][name]",
                "Z Credits".to_string(),
            ),
            (
                "line_items[0][price_data][product_data][description]",
                format!("{credits_amount} Z Credits for Aura Swarm"),
            ),
            (
                "line_items[0][price_data][unit_amount]",
                amount_cents.to_string(),
            ),
            ("line_items[0][quantity]", "1".to_string()),
            ("metadata[user_id]", user_id.to_string()),
            ("metadata[credits_amount]", credits_amount.to_string()),
        ];

        if let Some(cid) = customer_id {
            params.push(("customer", cid.to_string()));
        }

        // Log for debugging (redacted in production)
        tracing::debug!(
            user_id = %user_id,
            amount_cents = %amount_cents,
            line_items = %line_items_json,
            "Creating Stripe checkout session"
        );

        let response = self
            .client
            .post(format!("{}/checkout/sessions", self.base_url))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .form(&params)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Retrieve a Checkout session by ID.
    pub async fn get_checkout_session(
        &self,
        session_id: &str,
    ) -> Result<CheckoutSession, StripeError> {
        let response = self
            .client
            .get(format!(
                "{}/checkout/sessions/{}",
                self.base_url,
                session_id
            ))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// List payment intents for a customer.
    ///
    /// # Arguments
    ///
    /// * `customer_id` - Stripe customer ID
    /// * `limit` - Maximum number of results (1-100)
    pub async fn list_payment_intents(
        &self,
        customer_id: &str,
        limit: Option<u32>,
    ) -> Result<StripeList<PaymentIntent>, StripeError> {
        let limit = limit.unwrap_or(10).min(100);

        let response = self
            .client
            .get(format!("{}/payment_intents", self.base_url))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .query(&[("customer", customer_id), ("limit", &limit.to_string())])
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Get a single payment intent by ID.
    pub async fn get_payment_intent(
        &self,
        payment_intent_id: &str,
    ) -> Result<PaymentIntent, StripeError> {
        let response = self
            .client
            .get(format!(
                "{}/payment_intents/{}",
                self.base_url,
                payment_intent_id
            ))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Create a payment intent for auto-refill using the customer's default payment method.
    ///
    /// # Arguments
    ///
    /// * `customer_id` - Stripe customer ID (must have a default payment method)
    /// * `amount_cents` - Amount to charge in cents
    ///
    /// # Returns
    ///
    /// The payment intent with its status. If `status` is "succeeded", the payment
    /// completed immediately. Other statuses (like `requires_action`) indicate
    /// additional customer action is needed.
    pub async fn create_auto_refill_payment(
        &self,
        customer_id: &str,
        amount_cents: i64,
    ) -> Result<PaymentIntent, StripeError> {
        let params = [
            ("amount", amount_cents.to_string()),
            ("currency", "usd".to_string()),
            ("customer", customer_id.to_string()),
            ("confirm", "true".to_string()), // Immediately attempt to confirm
            ("off_session", "true".to_string()), // Customer not present
            ("description", "Z Credits auto-refill".to_string()),
            ("metadata[type]", "auto_refill".to_string()),
        ];

        tracing::debug!(
            customer_id = %customer_id,
            amount_cents = %amount_cents,
            "Creating auto-refill payment intent"
        );

        let response = self
            .client
            .post(format!("{}/payment_intents", self.base_url))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .form(&params)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Create a Checkout session for subscribing to a tier plan.
    ///
    /// # Arguments
    ///
    /// * `customer_id` - Optional Stripe customer ID
    /// * `user_id` - Our internal user ID (`client_reference_id`)
    /// * `price_id` - Stripe Price ID for the recurring subscription
    /// * `success_url` - URL to redirect on success
    /// * `cancel_url` - URL to redirect on cancel
    pub async fn create_subscription_checkout(
        &self,
        customer_id: Option<&str>,
        user_id: &str,
        price_id: &str,
        success_url: &str,
        cancel_url: &str,
    ) -> Result<CheckoutSession, StripeError> {
        let mut params = vec![
            ("mode", "subscription".to_string()),
            ("success_url", success_url.to_string()),
            ("cancel_url", cancel_url.to_string()),
            ("client_reference_id", user_id.to_string()),
            ("line_items[0][price]", price_id.to_string()),
            ("line_items[0][quantity]", "1".to_string()),
            ("metadata[user_id]", user_id.to_string()),
            ("subscription_data[metadata][user_id]", user_id.to_string()),
        ];

        if let Some(cid) = customer_id {
            params.push(("customer", cid.to_string()));
        }
        // In subscription mode, Stripe automatically creates a customer
        // if none is provided — `customer_creation` is only valid in
        // `payment` mode.

        tracing::debug!(
            user_id = %user_id,
            price_id = %price_id,
            "Creating Stripe subscription checkout session"
        );

        let response = self
            .client
            .post(format!("{}/checkout/sessions", self.base_url))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .form(&params)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Create a Stripe Customer Portal session for managing subscriptions.
    ///
    /// # Arguments
    ///
    /// * `customer_id` - Stripe customer ID
    /// * `return_url` - URL to return to after portal session
    pub async fn create_portal_session(
        &self,
        customer_id: &str,
        return_url: &str,
    ) -> Result<serde_json::Value, StripeError> {
        let params = [
            ("customer", customer_id.to_string()),
            ("return_url", return_url.to_string()),
        ];

        let response = self
            .client
            .post(format!("{}/billing_portal/sessions", self.base_url))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .form(&params)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Attach a payment method to a customer and set as default.
    pub async fn attach_payment_method(
        &self,
        payment_method_id: &str,
        customer_id: &str,
    ) -> Result<serde_json::Value, StripeError> {
        // Attach payment method to customer
        let params = [("customer", customer_id.to_string())];
        let attach_resp = self.client
            .post(format!("{}/payment_methods/{}/attach", self.base_url, payment_method_id))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .form(&params)
            .send()
            .await?;
        let _: serde_json::Value = self.handle_response(attach_resp).await?;

        // Set as default payment method
        let params = [(
            "invoice_settings[default_payment_method]",
            payment_method_id.to_string(),
        )];
        let response = self
            .client
            .post(format!("{}/customers/{}", self.base_url, customer_id))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .form(&params)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Create a subscription with an inline payment method (for zos card form flow).
    ///
    /// Uses `expand[]=latest_invoice.payment_intent` to get the client_secret
    /// directly from the response without polling.
    pub async fn create_inline_subscription(
        &self,
        customer_id: &str,
        price_id: &str,
        payment_method_id: &str,
        user_id: &str,
    ) -> Result<serde_json::Value, StripeError> {
        let params = vec![
            ("customer", customer_id.to_string()),
            ("items[0][price]", price_id.to_string()),
            ("default_payment_method", payment_method_id.to_string()),
            ("payment_behavior", "default_incomplete".to_string()),
            ("payment_settings[payment_method_types][]", "card".to_string()),
            ("payment_settings[save_default_payment_method]", "on_subscription".to_string()),
            ("metadata[user_id]", user_id.to_string()),
            ("expand[]", "latest_invoice.payment_intent".to_string()),
        ];

        tracing::debug!(
            user_id = %user_id,
            price_id = %price_id,
            "Creating inline subscription"
        );

        let response = self
            .client
            .post(format!("{}/subscriptions", self.base_url))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .form(&params)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Cancel a subscription at the end of the billing period.
    pub async fn cancel_subscription_at_period_end(
        &self,
        subscription_id: &str,
    ) -> Result<serde_json::Value, StripeError> {
        let params = [("cancel_at_period_end", "true".to_string())];

        let response = self
            .client
            .post(format!("{}/subscriptions/{}", self.base_url, subscription_id))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .form(&params)
            .send()
            .await?;

        self.handle_response(response).await
    }

    /// Verify a webhook signature with a five-minute tolerance for clock skew.
    ///
    /// # Arguments
    ///
    /// * `payload` - Raw request body
    /// * `signature` - Value of the `Stripe-Signature` header
    ///
    /// # Returns
    ///
    /// `Ok(())` if the signature is valid and the timestamp is within tolerance.
    pub fn verify_webhook_signature(
        &self,
        payload: &str,
        signature: &str,
    ) -> Result<(), StripeError> {
        self.verify_webhook_signature_at(payload, signature, chrono::Utc::now().timestamp())
    }

    fn verify_webhook_signature_at(
        &self,
        payload: &str,
        signature: &str,
        now: i64,
    ) -> Result<(), StripeError> {
        const TOLERANCE_SECONDS: u64 = 300;
        let secret = self
            .webhook_secret
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| StripeError::Configuration("Webhook secret not configured".into()))?;

        let mut timestamp = None;
        let mut signatures = Vec::new();
        for part in signature.split(',') {
            let (key, value) = part.trim_matches([' ', '\t']).split_once('=')
                .ok_or(StripeError::InvalidSignature)?;
            if key.is_empty() || value.is_empty() {
                return Err(StripeError::InvalidSignature);
            }
            match key {
                "t" => {
                    if timestamp.is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(StripeError::InvalidSignature);
                    }
                    let seconds: i64 = value.parse().map_err(|_| StripeError::InvalidSignature)?;
                    if now.abs_diff(seconds) > TOLERANCE_SECONDS {
                        return Err(StripeError::InvalidSignature);
                    }
                    timestamp = Some(value);
                }
                "v1" => {
                    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err(StripeError::InvalidSignature);
                    }
                    signatures.push(value);
                }
                _ => {} // Ignore other signature versions.
            }
        }
        let timestamp = timestamp.ok_or(StripeError::InvalidSignature)?;

        // Compute expected signature
        let signed_payload = format!("{timestamp}.{payload}");
        let expected = compute_hmac_sha256(secret, &signed_payload);

        // Check if any signature matches (constant-time comparison)
        let valid = signatures
            .iter()
            .any(|sig| constant_time_eq(&expected, sig));

        if valid {
            Ok(())
        } else {
            Err(StripeError::InvalidSignature)
        }
    }

    /// Handle API response and convert errors.
    async fn handle_response<T: serde::de::DeserializeOwned>(
        &self,
        response: reqwest::Response,
    ) -> Result<T, StripeError> {
        let status = response.status();

        if status.is_success() {
            return Ok(response.json().await?);
        }

        // Try to parse error response
        let error_body: Result<StripeErrorResponse, _> = response.json().await;

        match error_body {
            Ok(stripe_error) => Err(StripeError::Api {
                error_type: stripe_error.error.error_type,
                message: stripe_error.error.message,
                code: stripe_error.error.code,
            }),
            Err(_) => Err(StripeError::Api {
                error_type: "unknown".to_string(),
                message: format!("HTTP {status}"),
                code: None,
            }),
        }
    }
}

// Re-export crypto functions from shared module
use crate::crypto::{constant_time_eq, hmac_sha256_hex as compute_hmac_sha256};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_creation() {
        let client = StripeClient::new("sk_test_xxx", None).unwrap();
        assert!(client.webhook_secret.is_none());
    }

    #[test]
    fn client_with_webhook_secret() {
        let client = StripeClient::new("sk_test_xxx", Some("whsec_xxx".to_string())).unwrap();
        assert!(client.webhook_secret.is_some());
    }

    const NOW: i64 = 1_700_000_000;
    const BODY: &str = r#"{"id":"evt_test"}"#;
    // Independently computed HMAC-SHA256 of `1700000000.{"id":"evt_test"}`.
    const TAG: &str = "14c4f43763339dcb1c15f41a1ff31a94f2f09f8de278f8b4392ca0d7cbcd257e";

    #[test]
    fn webhook_verifies_raw_body_and_rotated_signatures() {
        let client = StripeClient::new("test", Some("whsec_test".into())).unwrap();
        let header = format!("v0=ignored,v1={}, t={NOW},v1={TAG}", "0".repeat(64));
        assert!(client.verify_webhook_signature_at(BODY, &header, NOW).is_ok());
        assert!(matches!(
            client.verify_webhook_signature_at(&format!("{BODY}\n"), &header, NOW),
            Err(StripeError::InvalidSignature)
        ));
    }

    #[test]
    fn webhook_timestamp_window_is_inclusive_in_both_directions() {
        let client = StripeClient::new("test", Some("whsec_test".into())).unwrap();
        let header = format!("t={NOW},v1={TAG}");
        for skew in [-300, 300] {
            assert!(client.verify_webhook_signature_at(BODY, &header, NOW + skew).is_ok());
        }
        for skew in [-301, 301] {
            assert!(matches!(
                client.verify_webhook_signature_at(BODY, &header, NOW + skew),
                Err(StripeError::InvalidSignature)
            ));
        }
    }

    #[test]
    fn webhook_rejects_malformed_headers() {
        let client = StripeClient::new("test", Some("whsec_test".into())).unwrap();
        for ts in ["", "not-a-time", "-1", "+1700000000", "18446744073709551616"] {
            let tag = compute_hmac_sha256("whsec_test", &format!("{ts}.{BODY}"));
            assert!(matches!(
                client.verify_webhook_signature_at(BODY, &format!("t={ts},v1={tag}"), NOW),
                Err(StripeError::InvalidSignature)
            ));
        }
        for header in [
            format!("v1={TAG}"),
            format!("t={NOW},v0={TAG}"),
            format!("t={NOW},t={NOW},v1={TAG}"),
            format!("t={NOW},v1={TAG},broken"),
            format!("t={NOW},v1={TAG},v1="),
            format!("t={NOW},v1={TAG},v1=00"),
            format!("t={NOW},v1={TAG},v1={}", "z".repeat(64)),
        ] {
            assert!(matches!(
                client.verify_webhook_signature_at(BODY, &header, NOW),
                Err(StripeError::InvalidSignature)
            ), "{header}");
        }
    }

    #[test]
    fn webhook_requires_configured_secret() {
        for secret in [None, Some(String::new())] {
            let client = StripeClient::new("test", secret).unwrap();
            assert!(matches!(
                client.verify_webhook_signature(BODY, ""),
                Err(StripeError::Configuration(_))
            ));
        }
    }

    #[test]
    fn hmac_sha256_works() {
        // Test vector from RFC 4231
        let result = compute_hmac_sha256("key", "The quick brown fox jumps over the lazy dog");
        assert!(!result.is_empty());
        assert_eq!(result.len(), 64); // SHA256 = 32 bytes = 64 hex chars
    }

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "ab"));
        assert!(!constant_time_eq("ab", "abc"));
    }
}
