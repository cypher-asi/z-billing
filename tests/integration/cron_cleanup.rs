//! `GET /cron/cleanup`, the endpoint Vercel Cron calls in place of the
//! in-process cleanup loop.
//!
//! One test per binary: it sets `CRON_SECRET`, which is process-global.

use reqwest::{Client, StatusCode};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "test-cron-secret";

async fn start_server() -> Result<(String, tempfile::TempDir), Box<dyn std::error::Error>> {
    let data_dir = tempfile::tempdir()?;
    // Binding before spawning means requests queue until the server is up.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let path = data_dir.path().to_path_buf();
    tokio::spawn(async move { zid_server::serve_embedded(listener, path).await });
    Ok((base, data_dir))
}

async fn get_cleanup(http: &Client, base: &str, token: Option<&str>) -> (StatusCode, Value) {
    let mut request = http.get(format!("{base}/cron/cleanup"));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.expect("request");
    let status = response.status();
    (status, response.json().await.unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread")]
async fn cron_cleanup_requires_configured_secret() -> TestResult {
    let (base, _data_dir) = start_server().await?;
    let http = Client::new();

    std::env::remove_var(zid_server::CRON_SECRET_ENV);
    let (status, _) = get_cleanup(&http, &base, Some(SECRET)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "unset secret must refuse");

    std::env::set_var(zid_server::CRON_SECRET_ENV, SECRET);
    let (status, _) = get_cleanup(&http, &base, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "missing header");
    let (status, _) = get_cleanup(&http, &base, Some("wrong")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "wrong secret");

    // Only authorization is asserted here: the run itself depends on the
    // storage backend, which registers OPAQUE login state separately.
    let (status, _) = get_cleanup(&http, &base, Some(SECRET)).await;
    assert_ne!(status, StatusCode::UNAUTHORIZED, "correct secret");
    Ok(())
}
