//! Client-IP buckets of the rate limits, over HTTP on RocksDB behind a
//! trusted proxy: IPv6 clients are counted per /64 by the global limit, and
//! sign-up routes share a per-IP window of 20 requests an hour.

use reqwest::{Client, StatusCode};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A server on RocksDB that trusts `X-Forwarded-For` from 127.0.0.1.
async fn start_behind_proxy() -> Result<(String, tempfile::TempDir), Box<dyn std::error::Error>> {
    let data_dir = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let storage = zid_server::config::StorageConfig::RocksDb(data_dir.path().join("zid.db"));
    let mut config = zid_server::embedded_config(address, [9u8; 32], storage);
    config.trusted_proxies = vec!["127.0.0.1".parse()?];
    let server = zid_server::start(listener, config).await?;
    tokio::spawn(server.run());
    Ok((format!("http://{address}"), data_dir))
}

async fn health(http: &Client, base: &str, client_ip: &str) -> reqwest::Result<reqwest::Response> {
    http.get(format!("{base}/health"))
        .header("X-Forwarded-For", client_ip)
        .send()
        .await
}

async fn post_from(http: &Client, base: &str, path: &str, body: &Value, ip: &str) -> StatusCode {
    let response = http
        .post(format!("{base}{path}"))
        .header("X-Forwarded-For", ip)
        .json(body)
        .send()
        .await
        .expect("request");
    response.status()
}

/// A valid email sign-up init body (OPAQUE registration request).
fn sign_up_init(i: u32) -> Value {
    use base64::prelude::*;
    let start = opaque_ke::ClientRegistration::<zid_crypto::ZeroAuthOpaque>::start(
        &mut rand::rngs::OsRng,
        b"limit password 1",
    )
    .expect("registration start");
    json!({
        "email": format!("limit{i}@example.com"),
        "registration_request": BASE64_STANDARD.encode(start.message.serialize()),
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn global_limit_counts_an_ipv6_64_as_one_client() -> TestResult {
    let (base, _dir) = start_behind_proxy().await?;
    let http = Client::new();
    for i in 1..=100u32 {
        let response = health(&http, &base, &format!("2001:db8:1:2::{i:x}")).await?;
        assert_eq!(response.status(), StatusCode::OK, "request {i}");
        if let Some(limit) = response.headers().get("x-ratelimit-limit") {
            assert_eq!(limit.to_str()?, "100");
        }
    }
    let rotated = health(&http, &base, "2001:db8:1:2:ffff::1").await?;
    assert_eq!(rotated.status(), StatusCode::TOO_MANY_REQUESTS);
    let other = health(&http, &base, "2001:db8:1:3::1").await?;
    assert_eq!(other.status(), StatusCode::OK);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_up_routes_share_a_per_ip_window() -> TestResult {
    let (base, _dir) = start_behind_proxy().await?;
    let http = Client::new();
    let ip = "2001:db8:5:6::1";
    let init = "/v1/identity/email/register/init";
    for i in 0..19 {
        let status = post_from(&http, &base, init, &sign_up_init(i), ip).await;
        assert_eq!(status, StatusCode::OK, "init {i}");
    }
    // Self-custody creation is in the same window, even when refused.
    let status = post_from(&http, &base, "/v1/identity", &json!({}), ip).await;
    assert_ne!(status, StatusCode::TOO_MANY_REQUESTS);

    let status = post_from(&http, &base, init, &sign_up_init(20), ip).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let finish = json!({ "email": "limit0@example.com", "registration_upload": "AA==" });
    let same_64 = "2001:db8:5:6::2";
    let path = "/v1/identity/email/register/finish";
    let status = post_from(&http, &base, path, &finish, same_64).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    let status = post_from(&http, &base, init, &sign_up_init(21), "203.0.113.9").await;
    assert_eq!(status, StatusCode::OK, "another client keeps its window");
    Ok(())
}
