//! Common test utilities for zpay integration tests.

#![allow(dead_code)] // Some utilities are used by different test files

use std::sync::Arc;

use axum::Router;
use axum_test::TestServer;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};

use wiremock::MockServer;
use z_billing_core::UserId;
use z_billing_service::service_access::{ServiceCaller, ServiceCallers};
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::MemoryStore;

#[path = "support/zauth.rs"]
pub mod zauth;

// Exercise the zOS JWT path with a signing secret used only by the test server.
pub const TEST_SECRET: &str = "integration-test-signing-secret-only";
const ZOS_KID: &str = "jFNXMnFjGrSoDafnLQBohoCNalWcFcTjnKEbkRzWFBHyYJFikdLMHP";

pub fn signed_user_header(user_id: &UserId) -> String {
    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some(ZOS_KID.into());
    let claims = serde_json::json!({"id": user_id.to_string()});
    let token = encode(
        &header,
        &claims,
        &EncodingKey::from_secret(TEST_SECRET.as_bytes()),
    )
    .expect("failed to sign test user JWT");
    format!("Bearer {token}")
}

/// Test harness containing everything needed for integration tests.
pub struct TestHarness {
    /// The test server for making HTTP requests.
    pub server: TestServer,
    /// The backing store for direct setup and assertions.
    pub store: Arc<MemoryStore>,
    /// A test user ID for authenticated requests.
    pub test_user_id: UserId,
    /// The admin API key for admin-only requests.
    pub admin_api_key: String,
    /// The stand-in zauth, when service endpoints are reachable.
    pub zauth: Option<MockServer>,
}

impl TestHarness {
    /// Create a new test harness with a fresh database. No service may call
    /// the service endpoints.
    pub fn new() -> Self {
        Self::build("http://localhost", ServiceCallers::default(), None)
    }

    /// A harness whose service endpoints let in aura-gateway's zauth token
    /// ([`Self::service_auth_header`]), checked against a stand-in zauth.
    ///
    /// # Panics
    ///
    /// If the stand-in zauth cannot start.
    pub async fn with_zauth() -> Self {
        let zauth = zauth::zauth().await;
        let callers = ServiceCallers::parse(&[ServiceCaller {
            name: "aura-gateway",
            identity_id: Some(zauth::GATEWAY),
        }])
        .expect("valid service caller");
        Self::build(&zauth.uri(), callers, Some(zauth))
    }

    fn build(
        auth_base_url: &str,
        service_callers: ServiceCallers,
        zauth: Option<MockServer>,
    ) -> Self {
        let store = Arc::new(MemoryStore::new());

        let admin_api_key = "test-admin-key".to_string();

        let config = ServiceConfig {
            listen_addr: "127.0.0.1:0".into(),
            database_url: None,
            auth_base_url: auth_base_url.into(),
            auth_audience: "z-billing".into(),
            auth_issuer: None,
            operator_grants: Default::default(),
            zero_sign_in_redirect: None,
            auth_cookie_secret: Some(TEST_SECRET.into()),
            service_callers,
            payments_internal_token: None,
            admin_api_key: Some("test-admin-key".to_string()),
            lago_api_url: None,
            lago_api_key: None,
            lago_webhook_secret: None,
            lago_organization_id: None,
            stripe_api_key: None,
            stripe_webhook_secret: None,
            stripe_test_api_key: None,
            stripe_test_webhook_secret: None,
            frontend_url: Some("http://localhost:3000".into()),
            cors_origins: Vec::new(),
            stripe_prices: Default::default(),
            stripe_test_price_pro: None,
            billing_check_origin: None,
            max_body_bytes: 1024 * 1024,
            request_timeout_seconds: 30,
            pricing: z_billing_core::PricingConfig::default(),
            zos_api_url: None,
            zos_api_internal_token: None,
            mixpanel_token: None,
            anthropic_admin_api_key: None,
        };

        let state = AppState::new(store.clone(), config);
        let router: Router = create_router(state);

        let server = TestServer::new(router).expect("Failed to create test server");
        let test_user_id = UserId::generate();

        Self {
            server,
            store,
            test_user_id,
            admin_api_key,
            zauth,
        }
    }

    /// Get the authorization header for user authentication.
    pub fn user_auth_header(&self) -> String {
        signed_user_header(&self.test_user_id)
    }

    /// `Authorization` value with aura-gateway's zauth token.
    ///
    /// # Panics
    ///
    /// If the harness was not built [`Self::with_zauth`].
    #[must_use]
    pub fn service_auth_header(&self) -> String {
        let zauth = self.zauth.as_ref().expect("harness built with_zauth");
        format!("Bearer {}", zauth::token(&zauth.uri(), zauth::GATEWAY))
    }

    /// Get the admin API key header value.
    pub fn admin_key_header(&self) -> String {
        self.admin_api_key.clone()
    }

    /// Get a different user's auth header (for testing isolation).
    pub fn other_user_auth_header() -> String {
        signed_user_header(&UserId::generate())
    }
}

impl Default for TestHarness {
    fn default() -> Self {
        Self::new()
    }
}
