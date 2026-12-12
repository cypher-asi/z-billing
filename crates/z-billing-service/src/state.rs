//! Application state.

use std::sync::Arc;

use z_billing_store::Store;

use crate::config::ServiceConfig;
use crate::lago::LagoClient;
use crate::stripe::plans::{CatalogError, PlanCatalog, PlanMap};
use crate::stripe::StripeClient;

/// Application state shared across handlers.
#[derive(Clone)]
pub struct AppState {
    /// The storage backend (PostgreSQL; an in-memory double in tests).
    pub store: Arc<dyn Store>,

    /// Service configuration.
    pub config: ServiceConfig,

    /// Issuer-scoped key cache for the separate payments token contract.
    pub(crate) payments_auth: Arc<crate::compat::auth::PaymentsAuth>,

    /// zero sign in token verifier used for operator sessions.
    pub(crate) zero_sign_in: Arc<crate::zero_sign_in::ZeroSignIn>,

    /// zero sign in redirect flow for the operator console; `None` when off.
    pub(crate) sign_in_redirect: Option<Arc<crate::sign_in_redirect::RedirectSignIn>>,

    /// Lago client for usage reporting (optional).
    pub lago: Option<Arc<LagoClient>>,

    /// Stripe client for payments (optional).
    pub stripe: Option<Arc<StripeClient>>,

    /// Optional separate Stripe test account for the operator console. Live
    /// billing never uses it; see docs/operator-stripe-modes.md.
    pub stripe_test: Option<Arc<StripeClient>>,

    /// Each plan's product and price in the live Stripe account, looked up
    /// through [`Self::stripe`] when needed and cached.
    pub plans: Arc<PlanCatalog>,

    /// The same for the separate test account, through [`Self::stripe_test`].
    pub test_plans: Arc<PlanCatalog>,

    /// Broadcast channel for real-time balance updates.
    pub balance_tx: tokio::sync::broadcast::Sender<String>,
}

impl AppState {
    /// Create a new application state.
    #[must_use]
    pub fn new(store: Arc<dyn Store>, config: ServiceConfig) -> Self {
        // Create Lago client if configured
        let lago = config
            .lago_api_url
            .as_ref()
            .zip(config.lago_api_key.as_ref())
            .and_then(|(url, key)| match LagoClient::new(url, key) {
                Ok(client) => {
                    tracing::info!(lago_url = %url, "Lago integration enabled");
                    Some(Arc::new(client))
                }
                Err(e) => {
                    tracing::error!(error = %e, "Failed to create Lago client");
                    None
                }
            });

        if lago.is_none() {
            tracing::warn!("Lago not configured - usage events will not be forwarded");
        }

        // Create Stripe client if configured
        let stripe = config.stripe_api_key.as_ref().and_then(|key| {
            match StripeClient::new(key, config.stripe_webhook_secret.clone()) {
                Ok(client) => {
                    tracing::info!("Stripe integration enabled");
                    Some(Arc::new(client))
                }
                Err(e) => {
                    tracing::error!(error = %e, "Failed to create Stripe client");
                    None
                }
            }
        });

        if stripe.is_none() {
            tracing::warn!("Stripe not configured - payments will not be available");
        }

        let stripe_test = match stripe_test_client(&config) {
            Ok(Some(client)) => {
                tracing::info!(
                    webhook = client.has_webhook_secret(),
                    "Stripe test account enabled for the operator console"
                );
                Some(Arc::new(client))
            }
            Ok(None) => None,
            Err(reason) => {
                tracing::error!("{reason}");
                None
            }
        };

        let (balance_tx, _) = tokio::sync::broadcast::channel::<String>(256);

        Self {
            store,
            plans: Arc::new(PlanCatalog::new(config.stripe_plans, "live")),
            test_plans: Arc::new(PlanCatalog::new(config.stripe_plans, "test")),
            payments_auth: Arc::new(crate::compat::auth::PaymentsAuth::new(&config)),
            zero_sign_in: Arc::new(crate::zero_sign_in::ZeroSignIn::new(&config)),
            sign_in_redirect: sign_in_redirect(&config),
            config,
            lago,
            stripe,
            stripe_test,
            balance_tx,
        }
    }

    /// Check if Lago is configured.
    #[must_use]
    pub fn has_lago(&self) -> bool {
        self.lago.is_some()
    }

    /// Check if Stripe is configured.
    #[must_use]
    pub fn has_stripe(&self) -> bool {
        self.stripe.is_some()
    }

    /// The live account's plan products and prices, refreshed when stale.
    ///
    /// # Errors
    /// When live Stripe is not configured or cannot be reached.
    pub async fn live_plans(&self) -> Result<Arc<PlanMap>, CatalogError> {
        self.plans.current(self.stripe.as_deref()).await
    }

    /// The separate test account's plan products and prices.
    ///
    /// # Errors
    /// When the test account is not configured or cannot be reached.
    pub async fn test_account_plans(&self) -> Result<Arc<PlanMap>, CatalogError> {
        self.test_plans.current(self.stripe_test.as_deref()).await
    }
}

/// The redirect sign in flow, when configured and its HTTP client could be built.
fn sign_in_redirect(
    config: &ServiceConfig,
) -> Option<Arc<crate::sign_in_redirect::RedirectSignIn>> {
    let settings = config.zero_sign_in_redirect.clone()?;
    match crate::sign_in_redirect::RedirectSignIn::new(settings) {
        Ok(flow) => Some(Arc::new(flow)),
        Err(error) => {
            tracing::error!(%error, "zero sign in redirect is off: the token exchange client could not be built");
            None
        }
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// Build the optional separate Stripe test account from `STRIPE_TEST_API_KEY`
/// and `STRIPE_TEST_WEBHOOK_SECRET`.
///
/// `Ok(None)` when no test key is set: test mode does not appear. A key that is
/// not a test-mode key, or a test webhook secret equal to the live one, turns
/// test mode off with a reason that names variables, never values.
pub(crate) fn stripe_test_client(config: &ServiceConfig) -> Result<Option<StripeClient>, &'static str> {
    let Some(key) = non_empty(config.stripe_test_api_key.as_deref()) else {
        return Ok(None);
    };
    if !(key.starts_with("sk_test_") || key.starts_with("rk_test_")) {
        return Err("STRIPE_TEST_API_KEY is not a Stripe test-mode key (sk_test_ or rk_test_); Stripe test mode is off");
    }
    let secret = non_empty(config.stripe_test_webhook_secret.as_deref());
    if secret.is_some() && secret == non_empty(config.stripe_webhook_secret.as_deref()) {
        return Err("STRIPE_TEST_WEBHOOK_SECRET equals STRIPE_WEBHOOK_SECRET; Stripe test mode is off");
    }
    StripeClient::new(key, secret.map(String::from))
        .map(Some)
        .map_err(|_| "could not build the Stripe test-mode client; Stripe test mode is off")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(key: Option<&str>, secret: Option<&str>, live_secret: Option<&str>) -> ServiceConfig {
        ServiceConfig {
            stripe_api_key: Some("sk_live_fixture".into()),
            stripe_webhook_secret: live_secret.map(Into::into),
            stripe_test_api_key: key.map(Into::into),
            stripe_test_webhook_secret: secret.map(Into::into),
            ..Default::default()
        }
    }

    #[test]
    fn test_account_is_absent_without_a_test_key() {
        for key in [None, Some(""), Some("   ")] {
            assert!(stripe_test_client(&config(key, Some("whsec_test"), None)).unwrap().is_none());
        }
    }

    #[test]
    fn test_account_refuses_keys_that_are_not_test_mode() {
        for key in ["sk_live_fixture", "rk_live_fixture", "pk_test_fixture", "fixture"] {
            let err = stripe_test_client(&config(Some(key), None, None)).unwrap_err();
            assert!(err.contains("STRIPE_TEST_API_KEY") && !err.contains(key));
        }
    }

    #[test]
    fn test_account_refuses_the_live_webhook_secret() {
        let err = stripe_test_client(&config(Some("sk_test_fixture"), Some("whsec_same"), Some("whsec_same")))
            .unwrap_err();
        assert!(err.contains("STRIPE_TEST_WEBHOOK_SECRET") && !err.contains("whsec_same"));
    }

    #[test]
    fn test_account_accepts_test_keys_with_or_without_a_webhook_secret() {
        let client = stripe_test_client(&config(Some("sk_test_fixture"), Some("whsec_test"), Some("whsec_live")))
            .unwrap()
            .unwrap();
        assert!(client.has_webhook_secret());
        let client = stripe_test_client(&config(Some("rk_test_fixture"), None, Some("whsec_live")))
            .unwrap()
            .unwrap();
        assert!(!client.has_webhook_secret());
    }
}
