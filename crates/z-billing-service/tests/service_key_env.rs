//! The environment variable names the service key is read from.
//!
//! This file holds a single test on purpose: it changes the process
//! environment, and a test binary of its own keeps that away from other tests.

use z_billing_service::config::ServiceConfig;

const PRIMARY: &str = "ZPAY_API_KEY";
const DEPRECATED: &str = "SERVICE_API_KEY";

fn service_key_with(primary: Option<&str>, deprecated: Option<&str>) -> Option<String> {
    for (name, value) in [(PRIMARY, primary), (DEPRECATED, deprecated)] {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }
    ServiceConfig::from_env().service_api_key
}

#[test]
fn service_key_reads_zpay_api_key_then_service_api_key() {
    let cases = [
        (Some("new-key"), Some("old-key"), Some("new-key")),
        (Some("new-key"), None, Some("new-key")),
        (None, Some("old-key"), Some("old-key")),
        (Some(""), Some("old-key"), Some("old-key")),
        (Some("new-key"), Some(""), Some("new-key")),
        (Some(""), Some(""), None),
        (None, None, None),
    ];

    for (primary, deprecated, expected) in cases {
        assert_eq!(
            service_key_with(primary, deprecated).as_deref(),
            expected,
            "{PRIMARY}={primary:?}, {DEPRECATED}={deprecated:?}"
        );
    }
}
