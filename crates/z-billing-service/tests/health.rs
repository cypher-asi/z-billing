//! Health endpoint integration tests.

mod common;

use common::TestHarness;

#[tokio::test]
async fn health_check_returns_ok() {
    let harness = TestHarness::new();

    let response = harness.server.get("/health").await;

    response.assert_status_ok();
}

#[tokio::test]
async fn health_check_returns_json() {
    let harness = TestHarness::new();

    let response = harness.server.get("/health").await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["status"], "ok");
}

/// Existing fields keep their values; `commit` is always present and is
/// either `null` or the full SHA this binary was built from.
#[tokio::test]
async fn health_check_reports_build_commit() {
    let harness = TestHarness::new();

    let response = harness.server.get("/health").await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["service"], "z-billing");
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
    let object = body.as_object().expect("health body is a JSON object");
    let mut keys = object.keys().map(String::as_str).collect::<Vec<_>>();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["commit", "service", "status", "version"],
        "unexpected /health fields: {body}"
    );
    let expected = z_billing_service::handlers::health::build_commit();
    match &body["commit"] {
        serde_json::Value::Null => assert_eq!(expected, None),
        serde_json::Value::String(commit) => {
            assert_eq!(Some(commit.as_str()), expected);
            assert_eq!(commit.len(), 40);
            assert!(commit
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        }
        other => panic!("commit must be null or a string, got {other}"),
    }
    if let Some(commit) = option_env!("ZPAY_GIT_COMMIT") {
        assert_eq!(body["commit"], commit.trim().to_ascii_lowercase());
    }
}
