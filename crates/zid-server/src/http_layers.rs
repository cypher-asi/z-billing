//! Response hardening for the API router: CORS and security headers.
//!
//! Invariants:
//! - CORS allows exactly the configured origins, all of them (one list), with
//!   credentials. `*`, `null` and values that are not origins are dropped
//!   with a warning: tower-http panics on `*` with credentials, and `null`
//!   would let sandboxed pages in. No configured origin means no CORS
//!   headers at all, which is right for the hosted deployment where the web
//!   app is served from the API's own origin.
//! - Every API answer carries the security headers below. A header the
//!   handler already set (e.g. its own `Cache-Control`) is kept.

use axum::{
    extract::Request,
    http::{
        header::{self, HeaderName, AUTHORIZATION, CONTENT_TYPE},
        HeaderValue, Method,
    },
    middleware::Next,
    response::Response,
};
use std::time::Duration;
use tower_http::cors::{AllowOrigin, CorsLayer};

/// HSTS for one year. No `includeSubDomains`: sibling hosts of the
/// deployment are not ours to pin.
pub const STRICT_TRANSPORT_SECURITY: &str = "max-age=31536000";

/// API answers are JSON: nothing in them may load, run or be framed.
const API_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; frame-ancestors 'none'";

/// API answers hold tokens and account data; never store them.
const API_CACHE_CONTROL: &str = "no-store";

/// How long a browser may reuse a preflight answer.
const PREFLIGHT_MAX_AGE: Duration = Duration::from_secs(600);

/// Headers every API answer carries unless the handler set them.
const SECURITY_HEADERS: [(HeaderName, &str); 6] = [
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    (header::X_FRAME_OPTIONS, "DENY"),
    (header::REFERRER_POLICY, "no-referrer"),
    (header::CONTENT_SECURITY_POLICY, API_CONTENT_SECURITY_POLICY),
    (header::STRICT_TRANSPORT_SECURITY, STRICT_TRANSPORT_SECURITY),
    (header::CACHE_CONTROL, API_CACHE_CONTROL),
];

/// CORS for the configured browser origins (`CORS_ALLOWED_ORIGINS`).
pub fn build_cors_layer(allowed_origins: &[String]) -> CorsLayer {
    let cors = CorsLayer::new()
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            AUTHORIZATION,
            CONTENT_TYPE,
            HeaderName::from_static("x-request-id"),
        ])
        .allow_credentials(true)
        .max_age(PREFLIGHT_MAX_AGE);

    let origins = parse_origins(allowed_origins);
    if origins.is_empty() {
        return cors;
    }
    cors.allow_origin(AllowOrigin::list(origins))
}

/// The usable origins of `configured`, in order, without duplicates.
fn parse_origins(configured: &[String]) -> Vec<HeaderValue> {
    let mut origins: Vec<HeaderValue> = Vec::with_capacity(configured.len());
    for raw in configured {
        match parse_origin(raw) {
            Some(origin) if !origins.contains(&origin) => origins.push(origin),
            Some(_) => {}
            None => tracing::warn!(origin = %raw, "Ignoring invalid CORS origin"),
        }
    }
    origins
}

/// `scheme://host[:port]` as browsers send it in `Origin`. A trailing slash
/// is dropped, since a configured `https://app.example/` would otherwise
/// never match.
fn parse_origin(raw: &str) -> Option<HeaderValue> {
    let origin = raw.trim().trim_end_matches('/');
    let (scheme, host) = origin.split_once("://")?;
    let scheme_ok = matches!(scheme, "http" | "https");
    let host_ok = !host.is_empty() && !host.contains(['/', '?', '#', '*', ' ']);
    if !scheme_ok || !host_ok {
        return None;
    }
    HeaderValue::from_str(origin).ok()
}

/// Add the security headers to every answer that does not set them itself.
pub async fn security_headers(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    for (name, value) in SECURITY_HEADERS {
        if !headers.contains_key(&name) {
            headers.insert(name, HeaderValue::from_static(value));
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::StatusCode, routing::get, Router};
    use tower::ServiceExt;

    fn app(origins: &[&str]) -> Router {
        let origins: Vec<String> = origins.iter().map(|o| o.to_string()).collect();
        Router::new()
            .route("/v1/ping", get(|| async { "pong" }))
            .route(
                "/cached",
                get(|| async { ([(header::CACHE_CONTROL, "max-age=60")], "x") }),
            )
            .layer(build_cors_layer(&origins))
            .layer(axum::middleware::from_fn(security_headers))
    }

    async fn send(router: Router, req: Request) -> Response {
        router.oneshot(req).await.unwrap()
    }

    fn get_from(path: &str, origin: &str) -> Request {
        Request::builder()
            .uri(path)
            .header(header::ORIGIN, origin)
            .body(Body::empty())
            .unwrap()
    }

    fn preflight(origin: &str) -> Request {
        Request::builder()
            .method(Method::OPTIONS)
            .uri("/v1/ping")
            .header(header::ORIGIN, origin)
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "PATCH")
            .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "authorization")
            .body(Body::empty())
            .unwrap()
    }

    fn allowed_origin(response: &Response) -> Option<&str> {
        response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .map(|v| v.to_str().unwrap())
    }

    /// Every configured origin is allowed, not only the last one.
    #[tokio::test]
    async fn every_configured_origin_is_allowed() {
        let configured = [
            "https://zauth.zero.tech",
            "http://localhost:3000/",
            "https://app.example.com",
        ];
        let expected = [
            "https://zauth.zero.tech",
            "http://localhost:3000",
            "https://app.example.com",
        ];
        for origin in expected {
            let res = send(app(&configured), get_from("/v1/ping", origin)).await;
            assert_eq!(allowed_origin(&res), Some(origin), "{origin}");
            let res = send(app(&configured), preflight(origin)).await;
            assert_eq!(res.status(), StatusCode::OK, "{origin}");
            assert_eq!(allowed_origin(&res), Some(origin), "{origin}");
            let methods = res.headers()[header::ACCESS_CONTROL_ALLOW_METHODS]
                .to_str()
                .unwrap();
            assert!(methods.contains("PATCH"), "{methods}");
        }
    }

    #[tokio::test]
    async fn unlisted_origins_get_no_cors_headers() {
        let configured = ["https://zauth.zero.tech", "https://app.example.com"];
        for origin in [
            "https://evil.example",
            "null",
            "https://zauth.zero.tech.evil",
        ] {
            let res = send(app(&configured), get_from("/v1/ping", origin)).await;
            assert_eq!(allowed_origin(&res), None, "{origin}");
        }
    }

    #[test]
    fn invalid_and_wildcard_origins_are_dropped() {
        let configured: Vec<String> = [
            "*",
            "null",
            "zauth.zero.tech",
            "ftp://files.example",
            "https://a.example/path",
            "https://a.example",
            "https://a.example/",
        ]
        .iter()
        .map(|o| o.to_string())
        .collect();
        let parsed = parse_origins(&configured);
        assert_eq!(parsed, [HeaderValue::from_static("https://a.example")]);
    }

    #[tokio::test]
    async fn no_configured_origin_means_no_cors() {
        let res = send(app(&[]), get_from("/v1/ping", "https://a.example")).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(allowed_origin(&res), None);
    }

    #[tokio::test]
    async fn api_answers_carry_security_headers() {
        let res = send(app(&[]), get_from("/v1/ping", "https://a.example")).await;
        for (name, value) in SECURITY_HEADERS {
            assert_eq!(res.headers()[&name], value, "{name}");
        }
        let missing = send(app(&[]), get_from("/nope", "https://a.example")).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(missing.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }

    #[tokio::test]
    async fn handler_headers_are_kept() {
        let res = send(app(&[]), get_from("/cached", "https://a.example")).await;
        assert_eq!(res.headers()[header::CACHE_CONTROL], "max-age=60");
        assert_eq!(res.headers()[header::X_FRAME_OPTIONS], "DENY");
    }
}
