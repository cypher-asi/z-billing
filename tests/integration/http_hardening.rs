//! HTTP hardening of the full router: CORS for several origins, security
//! headers on every answer, fixed error messages and input caps.

use reqwest::{header, Client, Method, StatusCode};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ORIGINS: [&str; 2] = ["https://zauth.zero.tech", "http://localhost:3000"];

/// A server on RocksDB that allows both [`ORIGINS`].
async fn start() -> Result<(String, tempfile::TempDir), Box<dyn std::error::Error>> {
    let data_dir = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let storage = zid_server::config::StorageConfig::RocksDb(data_dir.path().join("zid.db"));
    let mut config = zid_server::embedded_config(address, [9u8; 32], storage);
    config.cors_allowed_origins = ORIGINS.iter().map(|o| format!("{o}/")).collect();
    let server = zid_server::start(listener, config).await?;
    tokio::spawn(server.run());
    Ok((format!("http://{address}"), data_dir))
}

async fn preflight(http: &Client, base: &str, origin: &str) -> reqwest::Response {
    http.request(Method::OPTIONS, format!("{base}/v1/namespaces/x"))
        .header(header::ORIGIN, origin)
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "PATCH")
        .header(
            header::ACCESS_CONTROL_REQUEST_HEADERS,
            "authorization,content-type",
        )
        .send()
        .await
        .expect("preflight")
}

fn allowed_origin(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .map(|v| v.to_str().unwrap_or_default().to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn every_configured_origin_passes_cors() -> TestResult {
    let (base, _dir) = start().await?;
    let http = Client::new();
    for origin in ORIGINS {
        let response = preflight(&http, &base, origin).await;
        assert!(response.status().is_success(), "{origin}");
        assert_eq!(allowed_origin(&response).as_deref(), Some(origin));
        let response = http
            .get(format!("{base}/health"))
            .header(header::ORIGIN, origin)
            .send()
            .await?;
        assert_eq!(allowed_origin(&response).as_deref(), Some(origin));
    }
    let foreign = preflight(&http, &base, "https://evil.example").await;
    assert_eq!(allowed_origin(&foreign), None);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn answers_carry_security_headers() -> TestResult {
    let (base, _dir) = start().await?;
    let http = Client::new();
    let ok = http.get(format!("{base}/health")).send().await?;
    let refused = http.get(format!("{base}/v1/identity")).send().await?;
    let preflighted = preflight(&http, &base, ORIGINS[0]).await;
    for response in [ok, refused, preflighted] {
        let headers = response.headers();
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(headers["x-frame-options"], "DENY");
        assert_eq!(headers["referrer-policy"], "no-referrer");
        assert_eq!(headers["cache-control"], "no-store");
        assert!(headers.contains_key("strict-transport-security"));
        assert!(headers["content-security-policy"]
            .to_str()?
            .contains("default-src 'none'"));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_answer_fixed_messages() -> TestResult {
    let (base, _dir) = start().await?;
    let http = Client::new();
    let unknown = uuid::Uuid::new_v4();
    let response = http
        .get(format!("{base}/v1/identity/{unknown}"))
        .send()
        .await?;
    let status = response.status();
    let body: Value = response.json().await?;
    assert_ne!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(!message.contains(&unknown.to_string()), "{body}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_input_is_refused() -> TestResult {
    let (base, _dir) = start().await?;
    let http = Client::new();
    let login = format!("{base}/v1/auth/login/email/init");
    let long_email = format!("{}@example.com", "a".repeat(300));
    let body = json!({ "email": long_email, "credential_request": "" });
    let response = http.post(&login).json(&body).send().await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = response.json().await?;
    assert_eq!(body["error"]["code"], "INVALID_REQUEST");
    assert!(!body.to_string().contains("aaaaaaaa"), "{body}");

    let huge = json!({ "email": "a@example.com", "credential_request": "A".repeat(100_000) });
    let response = http.post(&login).json(&huge).send().await?;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    Ok(())
}
