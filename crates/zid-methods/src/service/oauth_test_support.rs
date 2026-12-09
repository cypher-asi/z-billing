//! Test support for OAuth: a service over in-memory storage and a local
//! mock provider standing in for X's authorize, token and user endpoints.

use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use zid_identity_core::IdentityCoreService;
use zid_policy::PolicyEngineImpl;
use zid_storage::EncryptedStorage;

use super::{AuthMethodsService, OAuthConfigs, OAuthProviderConfig};
use crate::oauth::OAuthConfig;

pub(super) type TestPolicy = PolicyEngineImpl<EncryptedStorage>;
pub(super) type TestIdentityCore = IdentityCoreService<TestPolicy, NoEvents, EncryptedStorage>;
pub(super) type TestService = AuthMethodsService<TestIdentityCore, TestPolicy, EncryptedStorage>;

/// Event publisher that drops events.
pub(super) struct NoEvents;

#[async_trait::async_trait]
impl zid_identity_core::EventPublisher for NoEvents {
    async fn publish(
        &self,
        _event: zid_identity_core::RevocationEvent,
    ) -> zid_identity_core::Result<()> {
        Ok(())
    }
}

/// One HTTP request the mock provider received.
#[derive(Debug, Clone)]
pub(super) struct RecordedRequest {
    pub path: String,
    /// Header names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl RecordedRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// A local provider: answers `/token` with an access token and `/userinfo`
/// with X's `{"data": {...}}` shape for the current `user_id`.
pub(super) struct MockProvider {
    pub base_url: String,
    pub requests: Arc<Mutex<Vec<RecordedRequest>>>,
    user_id: Arc<Mutex<String>>,
}

impl MockProvider {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let user_id = Arc::new(Mutex::new("x-user".to_string()));
        let (log, user) = (Arc::clone(&requests), Arc::clone(&user_id));
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (log, user) = (Arc::clone(&log), Arc::clone(&user));
                tokio::spawn(serve(stream, log, user));
            }
        });
        Self {
            base_url,
            requests,
            user_id,
        }
    }

    /// The provider account the next user-info call returns.
    pub fn set_user(&self, user_id: &str) {
        *self.user_id.lock().unwrap() = user_id.to_string();
    }

    pub fn token_requests(&self) -> Vec<RecordedRequest> {
        let requests = self.requests.lock().unwrap();
        requests
            .iter()
            .filter(|r| r.path == "/token")
            .cloned()
            .collect()
    }
}

async fn serve(
    mut stream: TcpStream,
    log: Arc<Mutex<Vec<RecordedRequest>>>,
    user: Arc<Mutex<String>>,
) {
    let request = read_request(&mut stream).await;
    let body = match request.path.as_str() {
        "/token" => r#"{"access_token":"mock-access","token_type":"bearer"}"#.to_string(),
        _ => {
            let id = user.lock().unwrap().clone();
            format!(r#"{{"data":{{"id":"{id}","name":"Mock User","username":"mock"}}}}"#)
        }
    };
    log.lock().unwrap().push(request);
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
}

async fn read_request(stream: &mut TcpStream) -> RecordedRequest {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut buf).await.unwrap();
        data.extend_from_slice(&buf[..n]);
        if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        assert!(n > 0, "connection closed before headers ended");
    };
    let head = String::from_utf8_lossy(&data[..header_end]).to_string();
    let mut lines = head.lines();
    let path = lines.next().unwrap().split(' ').nth(1).unwrap();
    let path = path.split('?').next().unwrap().to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
        .collect();
    let length: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .map(|(_, v)| v.parse().unwrap())
        .unwrap_or(0);
    while data.len() < header_end + length {
        let n = stream.read(&mut buf).await.unwrap();
        assert!(n > 0, "connection closed before body ended");
        data.extend_from_slice(&buf[..n]);
    }
    let body = String::from_utf8_lossy(&data[header_end..header_end + length]).to_string();
    RecordedRequest {
        path,
        headers,
        body,
    }
}

fn provider_config(client_id: &str) -> OAuthProviderConfig {
    OAuthProviderConfig {
        client_id: client_id.to_string(),
        client_secret: "test-secret".to_string(),
        redirect_uri: "https://app.test/oauth/callback".to_string(),
    }
}

/// A service with X and Google configured, Epic Games unconfigured, and
/// provider endpoints pointing at `mock`.
pub(super) fn test_service(mock: &MockProvider) -> TestService {
    let storage = Arc::new(EncryptedStorage::open_test().unwrap());
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    let identity_core = Arc::new(IdentityCoreService::new(
        Arc::clone(&policy),
        Arc::new(NoEvents),
        Arc::clone(&storage),
    ));
    let configs = OAuthConfigs {
        google: Some(provider_config("google-client")),
        x: Some(provider_config("x-client")),
        epic_games: None,
    };
    let mut service = AuthMethodsService::with_oauth_configs(
        identity_core,
        policy,
        storage,
        [7u8; 32],
        configs,
        Arc::new(zid_crypto::generate_server_setup()),
    );
    service.test_oauth_endpoint_base = Some(mock.base_url.clone());
    service
}

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: zid_identity_core::IdentityCore,
    P: zid_policy::PolicyEngine,
    S: zid_storage::Storage,
{
    /// Point provider endpoints at the mock provider, when one is set.
    pub(super) fn apply_test_oauth_endpoints(&self, config: &mut OAuthConfig) {
        if let Some(base) = &self.test_oauth_endpoint_base {
            config.auth_url = format!("{base}/authorize");
            config.token_url = format!("{base}/token");
            config.user_info_url = format!("{base}/userinfo");
        }
    }
}
