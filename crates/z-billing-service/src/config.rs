//! Service configuration: the non-secret settings in code
//! ([`crate::settings`]) plus secrets from the environment.
//!
//! Only secrets are environment variables: `DATABASE_URL`, `ZPAY_API_KEY`
//! (deprecated `SERVICE_API_KEY`), `STRIPE_API_KEY`, `STRIPE_WEBHOOK_SECRET`,
//! `STRIPE_TEST_API_KEY`, `STRIPE_TEST_WEBHOOK_SECRET`,
//! `PAYMENTS_INTERNAL_TOKEN`, `INTERNAL_SERVICE_TOKEN`,
//! `ZOS_API_INTERNAL_TOKEN`, `ADMIN_API_KEY`, `AUTH_COOKIE_SECRET`,
//! `MIXPANEL_PROJECT_TOKEN`, `ANTHROPIC_ADMIN_API_KEY` and the Lago
//! credentials.

use serde::Deserialize;
use std::path::Path;
use z_billing_core::{Plan, PricingConfig};

use crate::operator_access::OperatorGrants;
use crate::settings::{Settings, StripePriceIds};
use crate::sign_in_redirect::RedirectSignInConfig;

/// Service configuration: settings from code, secrets from the environment.
#[derive(Debug, Clone)]
pub struct ServiceConfig {
    /// Address to listen on (default: "0.0.0.0:8080").
    pub listen_addr: String,

    /// PostgreSQL connection string, from `DATABASE_URL`. Required by the
    /// service binary; `None` only in tests that supply their own store.
    pub database_url: Option<String>,

    /// Auth0 / ZID domain for JWKS RS256 validation.
    pub auth_base_url: String,

    /// Expected JWT audience (default: "z-billing").
    pub auth_audience: String,

    /// Expected zero sign in token issuer, from `AUTH_ISSUER` (default: `auth_base_url`).
    pub auth_issuer: Option<String>,

    /// zero sign in identities granted operator access, from `OPERATOR_IDENTITY_IDS`.
    pub operator_grants: OperatorGrants,
    /// zero sign in redirect flow from `ZERO_SIGN_IN_*`; `None` leaves it off.
    pub zero_sign_in_redirect: Option<RedirectSignInConfig>,

    /// Shared secret for HS256 token validation (same as aura-network/zOS).
    pub auth_cookie_secret: Option<String>,

    /// Service API key for service-to-service auth, read from `ZPAY_API_KEY`
    /// (or the deprecated `SERVICE_API_KEY` when that is unset or empty).
    pub service_api_key: Option<String>,

    /// Dedicated credential for the payments internal API; not the usage service key.
    pub payments_internal_token: Option<String>,

    /// Admin API key for admin-only endpoints (e.g., adding credits).
    pub admin_api_key: Option<String>,

    /// Lago API URL (optional).
    pub lago_api_url: Option<String>,

    /// Lago API key (optional).
    pub lago_api_key: Option<String>,

    /// Lago webhook signature secret (optional).
    pub lago_webhook_secret: Option<String>,

    /// Stripe API key (optional).
    pub stripe_api_key: Option<String>,

    /// Stripe webhook secret (optional).
    pub stripe_webhook_secret: Option<String>,

    /// Optional separate Stripe test account for the operator console
    /// (`STRIPE_TEST_API_KEY`). Never used by live billing; see
    /// docs/operator-stripe-modes.md.
    pub stripe_test_api_key: Option<String>,

    /// Webhook signing secret of the test account's endpoint
    /// (`STRIPE_TEST_WEBHOOK_SECRET`), separate from the live one.
    pub stripe_test_webhook_secret: Option<String>,

    /// Base URL Stripe Checkout and the Customer Portal return to, from
    /// `FRONTEND_URL`. `None` when unset or invalid: every checkout and portal
    /// route then answers 503 instead of returning to a guessed address.
    pub frontend_url: Option<String>,

    /// Exact origins allowed cross-origin access, from `CORS_ORIGINS`. Empty
    /// (the default) allows no cross-origin access.
    pub cors_origins: Vec<String>,

    /// Live Stripe price ids of the subscription plans (`STRIPE_PRICE_*`).
    pub stripe_prices: StripePrices,

    /// Pro price of the separate Stripe test account (`STRIPE_TEST_PRICE_PRO`).
    pub stripe_test_price_pro: Option<String>,

    /// Canonical HTTPS origin of `/operator/billing-check`; `None` leaves the
    /// page unmounted (`BILLING_CHECK_ENABLED` / `BILLING_CHECK_ORIGIN`).
    pub billing_check_origin: Option<String>,

    /// Maximum request body size in bytes.
    pub max_body_bytes: usize,

    /// Request timeout in seconds.
    pub request_timeout_seconds: u64,

    /// Pricing configuration.
    pub pricing: PricingConfig,

    /// Lago organization ID (for reference).
    pub lago_organization_id: Option<String>,

    /// zOS API URL for syncing pro status (optional).
    pub zos_api_url: Option<String>,

    /// zOS API internal service token (optional).
    pub zos_api_internal_token: Option<String>,

    /// Mixpanel project token for server-side analytics (optional).
    pub mixpanel_token: Option<String>,

    /// Anthropic Admin API key used for authoritative daily cost sync.
    pub anthropic_admin_api_key: Option<String>,
}

/// Lago secrets file structure.
#[derive(Debug, Deserialize)]
struct LagoSecrets {
    api_url: String,
    api_key: String,
    #[serde(default)]
    organization_id: Option<String>,
    #[serde(default)]
    webhook_secret: Option<String>,
}

/// Stripe secrets file structure.
#[derive(Debug, Deserialize)]
struct StripeSecrets {
    api_key: String,
    #[serde(default)]
    webhook_secret: Option<String>,
}

impl ServiceConfig {
    /// The settings of this build ([`crate::settings::active`]) plus secrets
    /// from the environment and secrets files.
    #[must_use]
    pub fn from_env() -> Self {
        // Try to load Lago secrets from file first, then fall back to env vars
        let (lago_api_url, lago_api_key, lago_organization_id, lago_webhook_secret) =
            load_lago_secrets();

        // Try to load Stripe secrets from file first, then fall back to env vars
        let (stripe_api_key, stripe_webhook_secret) = load_stripe_secrets();
        let live_stripe = stripe_api_key.as_deref().is_some_and(is_live_stripe_key);

        Self {
            database_url: secret("DATABASE_URL"),
            auth_cookie_secret: secret("AUTH_COOKIE_SECRET"),
            service_api_key: first_non_empty(
                std::env::var("ZPAY_API_KEY").ok(),
                std::env::var("SERVICE_API_KEY").ok(),
            ),
            payments_internal_token: secret("PAYMENTS_INTERNAL_TOKEN")
                .or_else(|| secret("INTERNAL_SERVICE_TOKEN")),
            admin_api_key: secret("ADMIN_API_KEY"),
            lago_api_url,
            lago_api_key,
            lago_webhook_secret,
            lago_organization_id,
            stripe_api_key,
            stripe_webhook_secret,
            stripe_test_api_key: secret("STRIPE_TEST_API_KEY").filter(|s| !s.trim().is_empty()),
            stripe_test_webhook_secret: secret("STRIPE_TEST_WEBHOOK_SECRET")
                .filter(|s| !s.trim().is_empty()),
            zos_api_internal_token: secret("ZOS_API_INTERNAL_TOKEN")
                .or_else(|| secret("INTERNAL_SERVICE_TOKEN")),
            mixpanel_token: secret("MIXPANEL_PROJECT_TOKEN"),
            anthropic_admin_api_key: secret("ANTHROPIC_ADMIN_API_KEY"),
            ..Self::from_settings(crate::settings::active(), live_stripe)
        }
    }

    /// A configuration with `settings` and no secrets. `live_stripe` says
    /// whether the Stripe key will be live, which refuses a loopback
    /// `FRONTEND_URL`. Invalid settings are logged by name and switch their
    /// feature off.
    #[must_use]
    pub fn from_settings(settings: &Settings, live_stripe: bool) -> Self {
        Self {
            listen_addr: settings.listen_addr.to_owned(),
            auth_base_url: settings.auth_base_url.to_owned(),
            auth_audience: settings.auth_audience.to_owned(),
            auth_issuer: settings.auth_issuer.map(str::to_owned),
            operator_grants: OperatorGrants::from_ids(settings.operator_identity_ids),
            zero_sign_in_redirect: RedirectSignInConfig::configured(
                &settings.zero_sign_in_redirect,
                settings.auth_base_url,
            ),
            frontend_url: validate_frontend_url(settings.frontend_url, live_stripe),
            cors_origins: cors_origins_from_list(settings.cors_origins),
            stripe_prices: StripePrices::from(&settings.stripe_prices),
            stripe_test_price_pro: settings.stripe_test_price_pro.map(str::to_owned),
            billing_check_origin: settings.billing_check_origin.map(str::to_owned),
            max_body_bytes: settings.max_body_bytes,
            request_timeout_seconds: settings.request_timeout_seconds,
            zos_api_url: settings.zos_api_url.map(str::to_owned),
            ..Self::default()
        }
    }
}

/// A secret from the environment; empty counts as unset.
fn secret(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Live Stripe price ids of the subscription plans. `None` is "not
/// configured".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StripePrices {
    /// `STRIPE_PRICE_PRO`.
    pub pro: Option<String>,
    /// `STRIPE_PRICE_PRO_LEGACY`.
    pub pro_legacy: Option<String>,
    /// `STRIPE_PRICE_CRUSADER`.
    pub crusader: Option<String>,
    /// `STRIPE_PRICE_SAGE`.
    pub sage: Option<String>,
}

impl From<&StripePriceIds> for StripePrices {
    fn from(ids: &StripePriceIds) -> Self {
        let owned = |id: Option<&str>| id.map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned);
        Self {
            pro: owned(ids.pro),
            pro_legacy: owned(ids.pro_legacy),
            crusader: owned(ids.crusader),
            sage: owned(ids.sage),
        }
    }
}

impl StripePrices {
    /// The plan a subscription on `price_id` is for. An unknown price is
    /// `Mortal`. `None` when no plan price is configured at all: then no
    /// price can be told apart, and callers must not change anyone's plan.
    #[must_use]
    pub fn plan_for(&self, price_id: &str) -> Option<Plan> {
        let configured = [&self.pro, &self.pro_legacy, &self.crusader, &self.sage];
        if configured.iter().all(|price| price.is_none()) {
            return None;
        }
        let is = |price: &Option<String>| price.as_deref() == Some(price_id);
        Some(if is(&self.pro) || is(&self.pro_legacy) {
            Plan::Pro
        } else if is(&self.crusader) {
            Plan::Crusader
        } else if is(&self.sage) {
            Plan::Sage
        } else {
            tracing::warn!(price_id = %price_id, "Unknown Stripe price ID, defaulting to Mortal");
            Plan::Mortal
        })
    }
}

impl ServiceConfig {
    /// The checkout and portal return base, or `None` after logging that
    /// `FRONTEND_URL` is missing. Callers answer 503 on `None`.
    #[must_use]
    pub fn return_base(&self) -> Option<&str> {
        let base = self.frontend_url.as_deref();
        if base.is_none() {
            tracing::error!("FRONTEND_URL is not set or invalid; refusing to create a Stripe Checkout or Portal session");
        }
        base
    }
}

/// Whether a Stripe secret or restricted key is a live-mode key.
#[must_use]
pub fn is_live_stripe_key(key: &str) -> bool {
    key.starts_with("sk_live_") || key.starts_with("rk_live_")
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

/// Validate `FRONTEND_URL`. It must be an absolute `https` URL (plain `http`
/// only for a loopback host), with no user info, query or fragment. A
/// loopback URL is refused when the Stripe key is live, so production never
/// returns customers to localhost. Problems are logged by setting name;
/// there is no fallback address.
#[must_use]
pub fn validate_frontend_url(raw: Option<&str>, live_stripe: bool) -> Option<String> {
    let Some(raw) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        tracing::warn!("FRONTEND_URL is not set; checkout and portal routes answer 503 until it is");
        return None;
    };
    let refuse = |reason: &str| {
        tracing::error!("FRONTEND_URL is invalid ({reason}); checkout and portal routes answer 503");
        None
    };
    let Ok(url) = reqwest::Url::parse(raw) else {
        return refuse("not an absolute URL");
    };
    let Some(host) = url.host_str() else {
        return refuse("no host");
    };
    let loopback = is_loopback_host(host);
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return refuse("must be https"),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return refuse("must not contain user info");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return refuse("must not contain a query or fragment");
    }
    if loopback && live_stripe {
        return refuse("points at localhost while STRIPE_API_KEY is a live key");
    }
    Some(url.as_str().trim_end_matches('/').to_owned())
}

/// Check the `CORS_ORIGINS` setting: exact origins (`https://host[:port]`).
/// Empty allows no cross-origin access. `*` and anything that is not an
/// exact origin are dropped and logged.
#[must_use]
pub fn cors_origins_from_list(origins: &[&str]) -> Vec<String> {
    origins
        .iter()
        .map(|entry| entry.trim())
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| {
            if is_exact_origin(entry) {
                Some(entry.to_owned())
            } else {
                tracing::error!(entry, "CORS_ORIGINS entry ignored: only exact origins such as https://app.example.com are allowed");
                None
            }
        })
        .collect()
}

/// Whether `value` is exactly one serialized `http(s)` origin.
#[must_use]
pub fn is_exact_origin(value: &str) -> bool {
    reqwest::Url::parse(value).is_ok_and(|url| {
        matches!(url.scheme(), "https" | "http")
            && url.origin().ascii_serialization() == value
    })
}

/// Return the preferred value, or the fallback when the preferred one is
/// unset or empty. An empty value counts as unset for both.
fn first_non_empty(preferred: Option<String>, fallback: Option<String>) -> Option<String> {
    preferred
        .filter(|value| !value.is_empty())
        .or_else(|| fallback.filter(|value| !value.is_empty()))
}

/// Load Lago secrets from file or environment.
fn load_lago_secrets() -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    // Try multiple paths for the secrets file
    let secret_paths = [
        ".secrets/lago.json",
        "z-billing/.secrets/lago.json",
        "z-billing/service/.secrets/lago.json",
        "../.secrets/lago.json",
    ];

    for path in &secret_paths {
        if let Ok(secrets) = load_secrets_file::<LagoSecrets>(path) {
            tracing::info!(path = %path, "Loaded Lago secrets from file");
            return (
                Some(secrets.api_url),
                Some(secrets.api_key),
                secrets.organization_id,
                secrets.webhook_secret,
            );
        }
    }

    // Fall back to environment variables
    tracing::debug!("Lago secrets file not found, using environment variables");
    (
        std::env::var("LAGO_API_URL").ok(),
        std::env::var("LAGO_API_KEY").ok(),
        std::env::var("LAGO_ORGANIZATION_ID").ok(),
        std::env::var("LAGO_WEBHOOK_SECRET").ok(),
    )
}

/// Load Stripe secrets from file or environment.
fn load_stripe_secrets() -> (Option<String>, Option<String>) {
    let secret_paths = [
        ".secrets/stripe.json",
        "z-billing/.secrets/stripe.json",
        "z-billing/service/.secrets/stripe.json",
        "../.secrets/stripe.json",
    ];

    for path in &secret_paths {
        if let Ok(secrets) = load_secrets_file::<StripeSecrets>(path) {
            tracing::info!(path = %path, "Loaded Stripe secrets from file");
            return (Some(secrets.api_key), secrets.webhook_secret);
        }
    }

    // Fall back to environment variables
    tracing::debug!("Stripe secrets file not found, using environment variables");
    (
        std::env::var("STRIPE_API_KEY").ok(),
        std::env::var("STRIPE_WEBHOOK_SECRET").ok(),
    )
}

/// Load secrets from a JSON file.
///
/// **Note**: This uses blocking I/O (`std::fs::read_to_string`) and should only
/// be called during startup, before entering the async runtime. This is safe
/// because `ServiceConfig::from_env()` is called synchronously in `main()`
/// before `tokio::main` starts.
fn load_secrets_file<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, std::io::Error> {
    let path_obj = Path::new(path);
    if !path_obj.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Secrets file not found: {path}"),
        ));
    }
    let contents = std::fs::read_to_string(path_obj)
        .map_err(|e| std::io::Error::new(e.kind(), format!("reading {path}: {e}")))?;
    serde_json::from_str(&contents).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("parsing {path}: {e}"),
        )
    })
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            listen_addr: "0.0.0.0:8080".into(),
            database_url: None,
            auth_base_url: "https://zid.zero.tech".into(),
            auth_audience: "z-billing".into(),
            auth_issuer: None,
            operator_grants: OperatorGrants::default(),
            zero_sign_in_redirect: None,
            auth_cookie_secret: None,
            service_api_key: None,
            payments_internal_token: None,
            admin_api_key: None,
            lago_api_url: None,
            lago_api_key: None,
            lago_webhook_secret: None,
            lago_organization_id: None,
            stripe_api_key: None,
            stripe_webhook_secret: None,
            stripe_test_api_key: None,
            stripe_test_webhook_secret: None,
            frontend_url: None,
            cors_origins: Vec::new(),
            stripe_prices: StripePrices::default(),
            stripe_test_price_pro: None,
            billing_check_origin: None,
            max_body_bytes: 1024 * 1024,
            request_timeout_seconds: 30,
            pricing: PricingConfig::default(),
            zos_api_url: None,
            zos_api_internal_token: None,
            mixpanel_token: None,
            anthropic_admin_api_key: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{cors_origins_from_list, first_non_empty, validate_frontend_url, StripePrices};
    use z_billing_core::Plan;

    #[test]
    fn frontend_url_has_no_fallback_and_never_localhost_with_a_live_key() {
        assert_eq!(validate_frontend_url(None, false), None);
        assert_eq!(validate_frontend_url(Some("  "), true), None);
        assert_eq!(
            validate_frontend_url(Some("https://app.zero.tech/"), true).as_deref(),
            Some("https://app.zero.tech")
        );
        assert_eq!(
            validate_frontend_url(Some("https://zero.tech/billing"), true).as_deref(),
            Some("https://zero.tech/billing")
        );
        assert_eq!(
            validate_frontend_url(Some("http://localhost:3000"), false).as_deref(),
            Some("http://localhost:3000")
        );
        for (raw, live) in [
            ("http://localhost:3000", true),
            ("https://127.0.0.1", true),
            ("http://app.zero.tech", false),
            ("app.zero.tech", false),
            ("https://user:pw@app.zero.tech", false),
            ("https://app.zero.tech/?a=1", false),
            ("https://app.zero.tech/#x", false),
            ("javascript:alert(1)", false),
        ] {
            assert_eq!(validate_frontend_url(Some(raw), live), None, "{raw}");
        }
    }

    #[test]
    fn cors_origins_are_exact_and_closed_by_default() {
        assert!(cors_origins_from_list(&[]).is_empty());
        assert!(cors_origins_from_list(&[""]).is_empty());
        assert!(cors_origins_from_list(&["*"]).is_empty());
        assert_eq!(
            cors_origins_from_list(&[" https://a.zero.tech", "*", "https://b.zero.tech/", "http://localhost:3000 ", "bad"]),
            vec!["https://a.zero.tech".to_owned(), "http://localhost:3000".to_owned()]
        );
    }

    #[test]
    fn first_non_empty_prefers_the_first_value_and_treats_empty_as_unset() {
        let cases = [
            (Some("new"), Some("old"), Some("new")),
            (Some("new"), None, Some("new")),
            (Some("new"), Some(""), Some("new")),
            (None, Some("old"), Some("old")),
            (Some(""), Some("old"), Some("old")),
            (None, None, None),
            (Some(""), Some(""), None),
            (None, Some(""), None),
        ];

        for (preferred, fallback, expected) in cases {
            let chosen = first_non_empty(preferred.map(String::from), fallback.map(String::from));
            assert_eq!(
                chosen.as_deref(),
                expected,
                "preferred {preferred:?}, fallback {fallback:?}"
            );
        }
    }

    #[test]
    fn plan_prices_resolve_and_unconfigured_prices_change_no_plan() {
        let none = StripePrices::default();
        assert_eq!(none.plan_for("price_pro"), None);
        assert_eq!(none.plan_for(""), None);

        let prices = StripePrices {
            pro: Some("price_pro".into()),
            pro_legacy: Some("price_old".into()),
            crusader: Some("price_crusader".into()),
            sage: None,
        };
        let cases = [
            ("price_pro", Plan::Pro),
            ("price_old", Plan::Pro),
            ("price_crusader", Plan::Crusader),
            ("price_other", Plan::Mortal),
            ("", Plan::Mortal),
        ];
        for (price, plan) in cases {
            assert_eq!(prices.plan_for(price), Some(plan), "{price}");
        }
    }
}
