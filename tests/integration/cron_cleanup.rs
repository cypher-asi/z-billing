//! `GET /cron/cleanup` and `GET /cron/rotate-signing-key`, the endpoints
//! Vercel Cron calls in place of the in-process maintenance loop.
//!
//! One test per binary: it sets `CRON_SECRET`, which is process-global.

use reqwest::{Client, StatusCode};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "test-cron-secret";

/// A server on memory storage: the cron routes behave the same on every
/// backend, and the default build has no RocksDB.
async fn start_server() -> Result<String, Box<dyn std::error::Error>> {
    // Binding before spawning means requests queue until the server is up.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let storage = zid_server::config::StorageConfig::Memory;
    let config = zid_server::embedded_config(address, [9u8; 32], storage);
    tokio::spawn(zid_server::serve(listener, config));
    Ok(format!("http://{address}"))
}

async fn get_cron(
    http: &Client,
    base: &str,
    route: &str,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = http.get(format!("{base}/cron/{route}"));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.expect("request");
    let status = response.status();
    (status, response.json().await.unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread")]
async fn cron_routes_require_the_configured_secret_and_run() -> TestResult {
    let base = start_server().await?;
    let http = Client::new();

    std::env::remove_var(zid_server::CRON_SECRET_ENV);
    for route in ["cleanup", "rotate-signing-key", "webhooks"] {
        let (status, _) = get_cron(&http, &base, route, Some(SECRET)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{route}: unset secret");
    }

    std::env::set_var(zid_server::CRON_SECRET_ENV, SECRET);
    for route in ["cleanup", "rotate-signing-key", "webhooks"] {
        let (status, _) = get_cron(&http, &base, route, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{route}: missing header");
        let (status, _) = get_cron(&http, &base, route, Some("wrong")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{route}: wrong secret");
    }

    let (status, body) = get_cron(&http, &base, "cleanup", Some(SECRET)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["complete"], Value::Bool(true), "{body}");
    for family in [
        "nonces_removed",
        "sessions_removed",
        "refresh_tokens_removed",
        "signing_keys_removed",
        "webhook_logs_removed",
        "events_removed",
    ] {
        assert!(body[family].is_u64(), "{family} missing: {body}");
    }

    let (status, body) = get_cron(&http, &base, "webhooks", Some(SECRET)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["complete"], Value::Bool(true), "{body}");

    // A fresh signing key is not due, so the daily trigger is a no-op.
    let (status, body) = get_cron(&http, &base, "rotate-signing-key", Some(SECRET)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["rotated"], Value::Bool(false), "{body}");
    Ok(())
}
