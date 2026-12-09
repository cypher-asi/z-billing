//! A local OAuth provider for tests, answering in the shapes the real
//! providers use.
//!
//! Each provider lives under its own path prefix (`/x/...`,
//! `/epic_games/...`), matching `apply_test_oauth_endpoints`:
//! - X: `/x/token` returns a bearer token, `/x/userinfo` wraps the user in
//!   `{"data": {...}}`.
//! - Epic Games: `/epic_games/token` requires HTTP Basic client auth and
//!   `grant_type=authorization_code`, and answers like Epic's v2 token
//!   endpoint, naming the account in `account_id`. `/epic_games/userinfo`
//!   stands for `GET /epic/id/v2/accounts`: it requires a bearer token and
//!   at least one `accountId` query parameter, and answers with an array of
//!   accounts. Missing parameters get Epic's error body and status 400.

use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// One HTTP request the mock provider received.
#[derive(Debug, Clone)]
pub(super) struct RecordedRequest {
    pub path: String,
    /// Decoded query parameters, in order.
    pub query: Vec<(String, String)>,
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

    /// Values of query parameter `name`.
    pub fn query_values(&self, name: &str) -> Vec<&str> {
        self.query
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .collect()
    }

    /// The body read as an `application/x-www-form-urlencoded` form.
    pub fn form(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(self.body.as_bytes())
            .into_owned()
            .collect()
    }
}

/// A local provider serving the current `user_id` as the signed-in account.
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

    /// The provider account the next sign-in returns.
    pub fn set_user(&self, user_id: &str) {
        *self.user_id.lock().unwrap() = user_id.to_string();
    }

    /// Requests to any provider's token endpoint.
    pub fn token_requests(&self) -> Vec<RecordedRequest> {
        self.requests_to("/token")
    }

    /// Requests whose path ends with `suffix`.
    pub fn requests_to(&self, suffix: &str) -> Vec<RecordedRequest> {
        let requests = self.requests.lock().unwrap();
        requests
            .iter()
            .filter(|r| r.path.ends_with(suffix))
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
    let user_id = user.lock().unwrap().clone();
    let (status, body) = match request.path.as_str() {
        "/epic_games/token" => epic_token(&request, &user_id),
        "/epic_games/userinfo" => epic_accounts(&request),
        path if path.ends_with("/token") => (
            200,
            r#"{"access_token":"mock-access","token_type":"bearer"}"#.to_string(),
        ),
        _ => (
            200,
            format!(r#"{{"data":{{"id":"{user_id}","name":"Mock User","username":"mock"}}}}"#),
        ),
    };
    log.lock().unwrap().push(request);
    let reason = if status == 200 { "OK" } else { "Bad Request" };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
}

/// Epic's error body for a request missing what it requires.
fn epic_error(code: &str, message: &str) -> (u16, String) {
    let body = serde_json::json!({
        "errorCode": code,
        "errorMessage": message,
        "numericErrorCode": 1001,
        "originatingService": "com.epicgames.account.public",
        "intent": "prod",
    });
    (400, body.to_string())
}

/// `POST /epic/oauth/v2/token` with the authorization code grant.
fn epic_token(request: &RecordedRequest, account_id: &str) -> (u16, String) {
    let basic = request.header("authorization").unwrap_or_default();
    if !basic.starts_with("Basic ") {
        return epic_error(
            "errors.com.epicgames.account.invalid_client_credentials",
            "Sorry the client credentials you are using are invalid",
        );
    }
    let form = request.form();
    let field = |name: &str| {
        form.iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    if field("grant_type") != Some("authorization_code") || field("code").is_none() {
        return epic_error(
            "errors.com.epicgames.common.oauth.invalid_request",
            "Sorry the request is missing grant_type or code",
        );
    }
    let body = serde_json::json!({
        "scope": "basic_profile",
        "token_type": "bearer",
        "access_token": format!("eg1~access-for-{account_id}"),
        "expires_in": 7200,
        "expires_at": "2030-01-01T02:00:00.000Z",
        "refresh_token": "eg1~refresh",
        "refresh_expires_in": 28800,
        "refresh_expires_at": "2030-01-01T08:00:00.000Z",
        "account_id": account_id,
        "client_id": "epic-client",
        "application_id": "mock-application",
        "acr": "AAL1",
        "auth_time": "2030-01-01T00:00:00.000Z",
    });
    (200, body.to_string())
}

/// `GET /epic/id/v2/accounts?accountId=...`.
fn epic_accounts(request: &RecordedRequest) -> (u16, String) {
    let bearer = request.header("authorization").unwrap_or_default();
    if !bearer.starts_with("Bearer eg1~") {
        return epic_error(
            "errors.com.epicgames.common.authentication.authentication_failed",
            "Authentication failed",
        );
    }
    let ids = request.query_values("accountId");
    if ids.is_empty() {
        return epic_error(
            "errors.com.epicgames.common.missing_parameter",
            "Required parameter accountId is missing",
        );
    }
    let accounts: Vec<serde_json::Value> = ids
        .iter()
        .map(|id| {
            serde_json::json!({
                "accountId": id,
                "displayName": format!("Epic {id}"),
                "preferredLanguage": "en",
                "linkedAccounts": [],
            })
        })
        .collect();
    (200, serde_json::Value::Array(accounts).to_string())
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
    let target = lines.next().unwrap().split(' ').nth(1).unwrap();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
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
        path: path.to_string(),
        query: url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect(),
        headers,
        body,
    }
}
