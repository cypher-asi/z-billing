//! Service configuration.

use serde::Deserialize;
use std::path::Path;
use z_billing_core::PricingConfig;

use crate::operator_access::OperatorGrants;
use crate::sign_in_redirect::RedirectSignInConfig;

/// Service configuration loaded from environment variables.
#[derive(Debug, Clone)]
pub struct ServiceConfig {
    /// Address to listen on (default: "0.0.0.0:8080").
    pub listen_addr: String,

    /// PostgreSQL connection string (preferred over RocksDB).
    pub database_url: Option<String>,

    /// Path to `RocksDB` data directory (fallback if DATABASE_URL not set).
    pub data_dir: String,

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
    /// Load configuration from environment variables and secrets files.
    #[must_use]
    pub fn from_env() -> Self {
        // Try to load Lago secrets from file first, then fall back to env vars
        let (lago_api_url, lago_api_key, lago_organization_id, lago_webhook_secret) =
            load_lago_secrets();

        // Try to load Stripe secrets from file first, then fall back to env vars
        let (stripe_api_key, stripe_webhook_secret) = load_stripe_secrets();
        let live_stripe = stripe_api_key.as_deref().is_some_and(is_live_stripe_key);

        Self {
            listen_addr: std::env::var("LISTEN_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".into()),
            database_url: std::env::var("DATABASE_URL").ok().filter(|s| !s.is_empty()),
            data_dir: std::env::var("DATA_DIR").unwrap_or_else(|_| "/data/z-billing".into()),
            auth_base_url: std::env::var("AUTH_BASE_URL")
                .unwrap_or_else(|_| "https://zid.zero.tech".into()),
            auth_audience: std::env::var("AUTH_AUDIENCE").unwrap_or_else(|_| "z-billing".into()),
            auth_issuer: std::env::var("AUTH_ISSUER").ok().filter(|s| !s.is_empty()),
            operator_grants: OperatorGrants::from_env_value(
                std::env::var("OPERATOR_IDENTITY_IDS").ok().as_deref(),
            ),
            zero_sign_in_redirect: RedirectSignInConfig::from_env(&auth_base_url_from_env()),
            auth_cookie_secret: std::env::var("AUTH_COOKIE_SECRET")
                .ok()
                .filter(|s| !s.is_empty()),
            service_api_key: first_non_empty(
                std::env::var("ZPAY_API_KEY").ok(),
                std::env::var("SERVICE_API_KEY").ok(),
            ),
            payments_internal_token: std::env::var("PAYMENTS_INTERNAL_TOKEN").ok().filter(|s| !s.is_empty()).or_else(|| std::env::var("INTERNAL_SERVICE_TOKEN").ok().filter(|s| !s.is_empty())),
            admin_api_key: std::env::var("ADMIN_API_KEY").ok().filter(|s| !s.is_empty()),
            lago_api_url,
            lago_api_key,
            lago_webhook_secret,
            lago_organization_id,
            stripe_api_key,
            stripe_webhook_secret,
            stripe_test_api_key: std::env::var("STRIPE_TEST_API_KEY")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            stripe_test_webhook_secret: std::env::var("STRIPE_TEST_WEBHOOK_SECRET")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            frontend_url: frontend_url_from_env(
                std::env::var("FRONTEND_URL").ok().as_deref(),
                live_stripe,
            ),
            cors_origins: cors_origins_from_env(std::env::var("CORS_ORIGINS").ok().as_deref()),
            max_body_bytes: std::env::var("MAX_BODY_BYTES")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(1024 * 1024), // 1MB
            request_timeout_seconds: std::env::var("REQUEST_TIMEOUT_SECONDS")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(30),
            pricing: PricingConfig::default(),
            zos_api_url: std::env::var("ZOS_API_URL").ok().filter(|s| !s.is_empty()),
            zos_api_internal_token: std::env::var("ZOS_API_INTERNAL_TOKEN")
                .ok()
                .filter(|s| !s.is_empty())
                .or_else(|| std::env::var("INTERNAL_SERVICE_TOKEN").ok().filter(|s| !s.is_empty())),
            mixpanel_token: std::env::var("MIXPANEL_PROJECT_TOKEN")
                .ok()
                .filter(|s| !s.is_empty()),
            anthropic_admin_api_key: std::env::var("ANTHROPIC_ADMIN_API_KEY")
                .ok()
                .filter(|s| !s.is_empty()),
        }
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
/// returns customers to localhost. Problems are logged by variable name;
/// there is no fallback address.
#[must_use]
pub fn frontend_url_from_env(raw: Option<&str>, live_stripe: bool) -> Option<String> {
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

/// Parse `CORS_ORIGINS`: a comma-separated list of exact origins
/// (`https://host[:port]`). Unset or empty allows no cross-origin access.
/// `*` and anything that is not an exact origin are dropped and logged.
#[must_use]
pub fn cors_origins_from_env(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw.filter(|v| !v.trim().is_empty()) else {
        tracing::warn!("CORS_ORIGINS is not set; no cross-origin access is allowed");
        return Vec::new();
    };
    raw.split(',')
        .map(str::trim)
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

/// `AUTH_BASE_URL`, or zauth's default issuer when unset.
fn auth_base_url_from_env() -> String {
    std::env::var("AUTH_BASE_URL").unwrap_or_else(|_| "https://zid.zero.tech".into())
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
            data_dir: "/data/z-billing".into(),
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
    use super::{cors_origins_from_env, first_non_empty, frontend_url_from_env};

    #[test]
    fn frontend_url_has_no_fallback_and_never_localhost_with_a_live_key() {
        assert_eq!(frontend_url_from_env(None, false), None);
        assert_eq!(frontend_url_from_env(Some("  "), true), None);
        assert_eq!(
            frontend_url_from_env(Some("https://app.zero.tech/"), true).as_deref(),
            Some("https://app.zero.tech")
        );
        assert_eq!(
            frontend_url_from_env(Some("https://zero.tech/billing"), true).as_deref(),
            Some("https://zero.tech/billing")
        );
        assert_eq!(
            frontend_url_from_env(Some("http://localhost:3000"), false).as_deref(),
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
            assert_eq!(frontend_url_from_env(Some(raw), live), None, "{raw}");
        }
    }

    #[test]
    fn cors_origins_are_exact_and_closed_by_default() {
        assert!(cors_origins_from_env(None).is_empty());
        assert!(cors_origins_from_env(Some("")).is_empty());
        assert!(cors_origins_from_env(Some("*")).is_empty());
        assert_eq!(
            cors_origins_from_env(Some(" https://a.zero.tech, *, https://b.zero.tech/, http://localhost:3000 ,bad")),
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
}
