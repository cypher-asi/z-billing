//! Common test utilities for zpay integration tests.

#![allow(dead_code)] // Some utilities are used by different test files

use std::sync::Arc;

use axum::Router;
use axum_test::TestServer;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use tempfile::TempDir;

use z_billing_core::UserId;
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::RocksStore;

// Exercise the zOS JWT path with a signing secret used only by the test server.
const TEST_SECRET: &str = "integration-test-signing-secret-only";
const ZOS_KID: &str = "jFNXMnFjGrSoDafnLQBohoCNalWcFcTjnKEbkRzWFBHyYJFikdLMHP";

fn signed_user_header(user_id: &UserId) -> String {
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
    pub store: Arc<RocksStore>,
    /// Temporary directory for the database (kept alive for test duration).
    pub _temp_dir: TempDir,
    /// A test user ID for authenticated requests.
    pub test_user_id: UserId,
    /// The service API key for service-to-service requests.
    pub service_api_key: String,
    /// The admin API key for admin-only requests.
    pub admin_api_key: String,
}

impl TestHarness {
    /// Create a new test harness with a fresh database.
    pub fn new() -> Self {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let store = Arc::new(RocksStore::open(temp_dir.path()).expect("Failed to open store"));

        let service_api_key = "test-service-key".to_string();
        let admin_api_key = "test-admin-key".to_string();

        let config = ServiceConfig {
            listen_addr: "127.0.0.1:0".into(),
            database_url: None,
            data_dir: temp_dir.path().to_string_lossy().to_string(),
            auth_base_url: "http://localhost".into(),
            auth_audience: "z-billing".into(),
            auth_issuer: None,
            operator_grants: Default::default(),
            zero_sign_in_redirect: None,
            auth_cookie_secret: Some(TEST_SECRET.into()),
            service_api_key: Some(service_api_key.clone()),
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
            _temp_dir: temp_dir,
            test_user_id,
            service_api_key,
            admin_api_key,
        }
    }

    /// Get the authorization header for user authentication.
    pub fn user_auth_header(&self) -> String {
        signed_user_header(&self.test_user_id)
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
