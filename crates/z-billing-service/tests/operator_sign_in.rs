//! Redirect sign in (`/operator/api/sign-in*`) against a stand-in zauth.
//!
//! wiremock serves zauth's keys, introspection and `/v1/oauth/token`. No
//! database is touched: the flow needs no account.

use std::sync::Arc;

use axum::http::{header, HeaderValue, StatusCode};
use axum_test::{TestResponse, TestServer};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use reqwest::Url;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use z_billing_service::operator_access::OperatorGrants;
use z_billing_service::sign_in_redirect::{RawRedirectSignIn, RedirectSignInConfig};
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::PgStore;

#[path = "support/zauth.rs"]
mod zauth;
use zauth::{token, AUDIENCE, MEMBER, OPERATOR, REVOKED, UNREACHABLE};

const AUTHORIZE: &str = "https://zauth.example.test/oauth/authorize";
const REDIRECT_URI: &str = "https://zpay.zero.tech/operator/api/sign-in/callback";
const CLIENT_ID: &str = "zpay-operator";
const OPTIONS: &str = "/operator/api/sign-in";
const START: &str = "/operator/api/sign-in/start";
const CALLBACK: &str = "/operator/api/sign-in/callback";
const TOKEN_PATH: &str = "/v1/oauth/token";
const CLEARED: &str = "__Host-zpay-sign-in=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax";

fn flow(auth_base_url: &str, token_url: Option<&str>) -> RedirectSignInConfig {
    let raw = RawRedirectSignIn {
        authorize_url: Some(AUTHORIZE),
        client_id: Some(CLIENT_ID),
        redirect_uri: Some(REDIRECT_URI),
        token_url,
    };
    RedirectSignInConfig::from_values(&raw, auth_base_url)
        .unwrap()
        .unwrap()
}

fn app(auth_base_url: &str, redirect: Option<RedirectSignInConfig>) -> TestServer {
    let config = ServiceConfig {
        auth_base_url: auth_base_url.into(),
        auth_audience: AUDIENCE.into(),
        operator_grants: OperatorGrants::from_env_value(Some(OPERATOR)),
        zero_sign_in_redirect: redirect,
        ..ServiceConfig::default()
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost/unused")
        .unwrap();
    let state = AppState::new(Arc::new(PgStore::new(pool)), config);
    TestServer::new(create_router(state)).unwrap()
}

/// An app whose flow is enabled and whose token endpoint is the stand-in's.
fn enabled_app(zauth: &MockServer) -> TestServer {
    app(&zauth.uri(), Some(flow(&zauth.uri(), None)))
}

async fn token_endpoint(zauth: &MockServer, response: ResponseTemplate, calls: u64) {
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(response)
        .expect(calls)
        .mount(zauth)
        .await;
}

fn token_response(access_token: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "access_token": access_token,
        "token_type": "Bearer",
        "expires_in": 900,
    }))
}

fn set_cookies(response: &TestResponse) -> Vec<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap().to_owned())
        .collect()
}

fn location(response: &TestResponse) -> String {
    response
        .header(header::LOCATION)
        .to_str()
        .unwrap()
        .to_owned()
}

/// state, verifier and the `name=value` pair of one started attempt.
struct Started {
    state: String,
    verifier: String,
    cookie: String,
    location: Url,
}

async fn start(server: &TestServer) -> Started {
    let response = server.get(START).await;
    assert_eq!(response.status_code(), StatusCode::SEE_OTHER);
    let cookies = set_cookies(&response);
    assert_eq!(cookies.len(), 1, "{cookies:?}");
    let (cookie, _) = cookies[0].split_once(';').unwrap();
    let (_, value) = cookie.split_once('=').unwrap();
    let (state, verifier) = value.split_once('.').unwrap();
    Started {
        state: state.to_owned(),
        verifier: verifier.to_owned(),
        cookie: cookie.to_owned(),
        location: Url::parse(&location(&response)).unwrap(),
    }
}

async fn callback(server: &TestServer, cookies: &[&str], query: &[(&str, &str)]) -> TestResponse {
    let mut request = server.get(CALLBACK);
    for cookie in cookies {
        request = request.add_header(header::COOKIE, HeaderValue::from_str(cookie).unwrap());
    }
    for (name, value) in query {
        request = request.add_query_param(name, value);
    }
    request.await
}

/// A refusal: `303 /operator?sign_in=<reason>`, no console cookie, state cookie cleared.
fn assert_refused(response: &TestResponse, reason: &str) {
    assert_eq!(response.status_code(), StatusCode::SEE_OTHER);
    assert_eq!(location(response), format!("/operator?sign_in={reason}"));
    assert_eq!(response.header(header::CACHE_CONTROL), "no-store");
    let cookies = set_cookies(response);
    assert!(
        cookies
            .iter()
            .all(|cookie| !cookie.starts_with("access_token=")),
        "{cookies:?}"
    );
    assert!(
        cookies.iter().any(|cookie| cookie == CLEARED),
        "{cookies:?}"
    );
}

/// The form fields of every request the token endpoint received.
async fn token_requests(zauth: &MockServer) -> Vec<Vec<(String, String)>> {
    let requests = zauth.received_requests().await.unwrap();
    requests
        .iter()
        .filter(|request| request.url.path() == TOKEN_PATH)
        .map(|request| {
            assert_eq!(
                request.headers.get("content-type").unwrap(),
                "application/x-www-form-urlencoded"
            );
            assert_eq!(request.headers.get("accept").unwrap(), "application/json");
            let body = String::from_utf8(request.body.clone()).unwrap();
            let url = Url::parse(&format!("http://form.invalid/?{body}")).unwrap();
            url.query_pairs()
                .map(|(name, value)| (name.into_owned(), value.into_owned()))
                .collect()
        })
        .collect()
}

#[tokio::test]
async fn options_report_whether_the_redirect_flow_is_enabled() {
    let zauth = zauth::zauth().await;
    for (redirect, expected) in [(None, false), (Some(flow(&zauth.uri(), None)), true)] {
        let server = app(&zauth.uri(), redirect);
        let response = server.get(OPTIONS).await;
        assert_eq!(response.status_code(), StatusCode::OK);
        assert_eq!(response.json::<Value>(), json!({ "redirect": expected }));
        assert_eq!(response.header(header::CACHE_CONTROL), "no-store");
        assert!(set_cookies(&response).is_empty());
    }
}

#[tokio::test]
async fn start_without_the_flow_sends_the_console_back_unavailable() {
    let server = app(UNREACHABLE, None);
    let response = server.get(START).await;
    assert_eq!(response.status_code(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/operator?sign_in=unavailable");
    assert_eq!(response.header(header::CACHE_CONTROL), "no-store");
    assert!(set_cookies(&response).is_empty());
}

#[tokio::test]
async fn start_redirects_to_zauth_with_pkce_and_stores_the_attempt() {
    let server = app(UNREACHABLE, Some(flow(UNREACHABLE, None)));
    let response = server.get(START).await;
    assert_eq!(response.status_code(), StatusCode::SEE_OTHER);
    assert_eq!(response.header(header::CACHE_CONTROL), "no-store");

    let cookies = set_cookies(&response);
    assert_eq!(cookies.len(), 1);
    let flags = cookies[0].split("; ").skip(1).collect::<Vec<_>>();
    assert_eq!(
        flags,
        [
            "Path=/",
            "Max-Age=600",
            "HttpOnly",
            "Secure",
            "SameSite=Lax"
        ]
    );
    assert!(cookies[0].starts_with("__Host-zpay-sign-in="));

    let started = start(&server).await;
    assert_eq!(started.state.len(), 43);
    assert_eq!(started.verifier.len(), 43);
    let url = &started.location;
    assert_eq!(
        format!(
            "{}://{}{}",
            url.scheme(),
            url.host_str().unwrap(),
            url.path()
        ),
        AUTHORIZE
    );
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(started.verifier.as_bytes()));
    let expected = [
        ("response_type", "code"),
        ("client_id", CLIENT_ID),
        ("redirect_uri", REDIRECT_URI),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
        ("state", started.state.as_str()),
    ];
    assert_eq!(
        pairs
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect::<Vec<_>>(),
        expected
    );
    // The redirect URI is form-encoded, not passed through.
    assert!(url
        .as_str()
        .contains("redirect_uri=https%3A%2F%2Fzpay.zero.tech%2Foperator"));
}

#[tokio::test]
async fn every_start_draws_a_new_state_and_verifier() {
    let server = app(UNREACHABLE, Some(flow(UNREACHABLE, None)));
    let (first, second) = (start(&server).await, start(&server).await);
    assert_ne!(first.state, second.state);
    assert_ne!(first.verifier, second.verifier);
    assert_ne!(first.state, first.verifier);
}

#[tokio::test]
async fn callback_with_a_good_state_signs_the_operator_in() {
    let zauth = zauth::zauth().await;
    let operator = token(&zauth.uri(), OPERATOR);
    token_endpoint(&zauth, token_response(&operator), 1).await;
    let server = enabled_app(&zauth);
    let started = start(&server).await;

    let response = callback(
        &server,
        &[&format!("other=1; {}", started.cookie)],
        &[
            ("code", "the-code"),
            ("state", &started.state),
            ("error_description", "ignored"),
        ],
    )
    .await;
    assert_eq!(response.status_code(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/operator");
    assert_eq!(response.header(header::CACHE_CONTROL), "no-store");

    let cookies = set_cookies(&response);
    assert_eq!(cookies.len(), 2, "{cookies:?}");
    let console = cookies
        .iter()
        .find(|c| c.starts_with("access_token="))
        .unwrap();
    let (pair, flags) = console.split_once("; ").unwrap();
    assert_eq!(pair, format!("access_token={operator}"));
    let flags: Vec<&str> = flags.split("; ").collect();
    assert_eq!(
        &flags[1..],
        ["Path=/operator", "HttpOnly", "Secure", "SameSite=Strict"]
    );
    let max_age: u64 = flags[0].strip_prefix("Max-Age=").unwrap().parse().unwrap();
    assert!((1..=900).contains(&max_age), "{max_age}");
    assert!(cookies.iter().any(|cookie| cookie == CLEARED));

    let requests = token_requests(&zauth).await;
    let fields = [
        ("grant_type", "authorization_code"),
        ("code", "the-code"),
        ("redirect_uri", REDIRECT_URI),
        ("client_id", CLIENT_ID),
        ("code_verifier", started.verifier.as_str()),
    ];
    let expected: Vec<(String, String)> = fields
        .iter()
        .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
        .collect();
    assert_eq!(requests, [expected]);

    // The stored cookie is a working console session.
    let session = server
        .get("/operator/api/session")
        .add_header(header::COOKIE, HeaderValue::from_str(pair).unwrap())
        .await;
    assert_eq!(session.status_code(), StatusCode::OK);
}

#[tokio::test]
async fn a_callback_without_a_matching_state_never_reaches_zauth() {
    let zauth = zauth::zauth().await;
    token_endpoint(&zauth, token_response(&token(&zauth.uri(), OPERATOR)), 0).await;
    let server = enabled_app(&zauth);
    let started = start(&server).await;
    let other = start(&server).await;
    let twice = format!("{}; {}", started.cookie, other.cookie);

    let cases: Vec<(&str, Vec<&str>, Vec<(&str, &str)>)> = vec![
        (
            "mismatch",
            vec![&started.cookie],
            vec![("code", "c"), ("state", &other.state)],
        ),
        (
            "no cookie",
            vec![],
            vec![("code", "c"), ("state", &started.state)],
        ),
        ("no query state", vec![&started.cookie], vec![("code", "c")]),
        (
            "two cookies",
            vec![&started.cookie, &other.cookie],
            vec![("code", "c"), ("state", &started.state)],
        ),
        (
            "two in one header",
            vec![&twice],
            vec![("code", "c"), ("state", &started.state)],
        ),
        (
            "forged cookie",
            vec!["__Host-zpay-sign-in=a.b"],
            vec![("code", "c"), ("state", "a")],
        ),
        (
            "duplicate state",
            vec![&started.cookie],
            vec![
                ("state", &started.state),
                ("state", &started.state),
                ("code", "c"),
            ],
        ),
    ];
    for (name, cookies, query) in cases {
        println!("case: {name}");
        let response = callback(&server, &cookies, &query).await;
        assert_refused(&response, "invalid_request");
    }
    assert!(token_requests(&zauth).await.is_empty());
}

#[tokio::test]
async fn the_provider_error_is_read_only_after_the_state_matches() {
    let zauth = zauth::zauth().await;
    token_endpoint(&zauth, token_response(&token(&zauth.uri(), OPERATOR)), 0).await;
    let server = enabled_app(&zauth);
    let started = start(&server).await;
    let cookies = [started.cookie.as_str()];

    for (error, reason) in [
        ("access_denied", "cancelled"),
        ("server_error", "invalid_request"),
        ("", "invalid_request"),
    ] {
        let query = [("error", error), ("state", &started.state), ("code", "c")];
        assert_refused(&callback(&server, &cookies, &query).await, reason);
    }
    let forged = [("error", "access_denied"), ("state", "wrong")];
    assert_refused(
        &callback(&server, &cookies, &forged).await,
        "invalid_request",
    );
    assert!(token_requests(&zauth).await.is_empty());
}

#[tokio::test]
async fn a_missing_empty_or_oversized_code_is_an_invalid_request() {
    let zauth = zauth::zauth().await;
    token_endpoint(&zauth, token_response(&token(&zauth.uri(), OPERATOR)), 0).await;
    let server = enabled_app(&zauth);
    let started = start(&server).await;
    let cookies = [started.cookie.as_str()];
    let long = "c".repeat(2049);

    for code in [None, Some(""), Some(long.as_str())] {
        let mut query = vec![("state", started.state.as_str())];
        query.extend(code.map(|code| ("code", code)));
        assert_refused(
            &callback(&server, &cookies, &query).await,
            "invalid_request",
        );
    }
    assert!(token_requests(&zauth).await.is_empty());
}

#[tokio::test]
async fn a_failed_exchange_is_not_signed_in_or_unavailable() {
    let oversized = ResponseTemplate::new(200).set_body_string("x".repeat(70 * 1024));
    let cases: Vec<(&str, ResponseTemplate, &str)> = vec![
        (
            "400",
            ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"})),
            "not_signed_in",
        ),
        ("401", ResponseTemplate::new(401), "not_signed_in"),
        ("403", ResponseTemplate::new(403), "unavailable"),
        ("500", ResponseTemplate::new(500), "unavailable"),
        (
            "redirect",
            ResponseTemplate::new(302).insert_header("location", "http://127.0.0.1:1/x"),
            "unavailable",
        ),
        (
            "no access_token",
            ResponseTemplate::new(200).set_body_json(json!({"token_type": "Bearer"})),
            "unavailable",
        ),
        ("empty access_token", token_response(""), "unavailable"),
        (
            "not json",
            ResponseTemplate::new(200).set_body_string("<html>"),
            "unavailable",
        ),
        (
            "mac token",
            ResponseTemplate::new(200)
                .set_body_json(json!({"access_token": "t", "token_type": "mac"})),
            "unavailable",
        ),
        ("too large", oversized, "unavailable"),
    ];
    for (name, response, reason) in cases {
        let zauth = zauth::zauth().await;
        token_endpoint(&zauth, response, 1).await;
        let server = enabled_app(&zauth);
        let started = start(&server).await;
        let query = [("code", "c"), ("state", started.state.as_str())];
        println!("case: {name}");
        let response = callback(&server, &[&started.cookie], &query).await;
        assert_refused(&response, reason);
    }
}

#[tokio::test]
async fn an_unreachable_token_endpoint_is_unavailable() {
    let zauth = zauth::zauth().await;
    let token_url = format!("{UNREACHABLE}{TOKEN_PATH}");
    let server = app(&zauth.uri(), Some(flow(&zauth.uri(), Some(&token_url))));
    let started = start(&server).await;
    let query = [("code", "c"), ("state", started.state.as_str())];
    assert_refused(
        &callback(&server, &[&started.cookie], &query).await,
        "unavailable",
    );
}

#[tokio::test]
async fn a_token_that_does_not_verify_is_not_signed_in() {
    let wrong_issuer = token("https://zid.zero.tech", OPERATOR);
    for access_token in [wrong_issuer.as_str(), "not-a-jwt"] {
        let zauth = zauth::zauth().await;
        token_endpoint(&zauth, token_response(access_token), 1).await;
        let server = enabled_app(&zauth);
        let started = start(&server).await;
        let query = [("code", "c"), ("state", started.state.as_str())];
        assert_refused(
            &callback(&server, &[&started.cookie], &query).await,
            "not_signed_in",
        );
    }
}

#[tokio::test]
async fn a_revoked_session_is_not_signed_in() {
    let zauth = zauth::zauth().await;
    token_endpoint(&zauth, token_response(&token(&zauth.uri(), REVOKED)), 1).await;
    let server = enabled_app(&zauth);
    let started = start(&server).await;
    let query = [("code", "c"), ("state", started.state.as_str())];
    assert_refused(
        &callback(&server, &[&started.cookie], &query).await,
        "not_signed_in",
    );
}

#[tokio::test]
async fn a_signed_in_identity_without_the_grant_is_not_an_operator() {
    let zauth = zauth::zauth().await;
    token_endpoint(&zauth, token_response(&token(&zauth.uri(), MEMBER)), 1).await;
    let server = enabled_app(&zauth);
    let started = start(&server).await;
    let query = [("code", "c"), ("state", started.state.as_str())];
    assert_refused(
        &callback(&server, &[&started.cookie], &query).await,
        "not_an_operator",
    );
}

#[tokio::test]
async fn unreachable_verification_is_unavailable() {
    let zauth = zauth::zauth().await;
    token_endpoint(&zauth, token_response(&token(&zauth.uri(), OPERATOR)), 1).await;
    // Token endpoint works, but the verifier's zauth (keys, introspection) does not.
    let token_url = format!("{}{TOKEN_PATH}", zauth.uri());
    let server = app(UNREACHABLE, Some(flow(UNREACHABLE, Some(&token_url))));
    let started = start(&server).await;
    let query = [("code", "c"), ("state", started.state.as_str())];
    assert_refused(
        &callback(&server, &[&started.cookie], &query).await,
        "unavailable",
    );
}

#[tokio::test]
async fn callback_without_the_flow_is_unavailable() {
    let zauth = zauth::zauth().await;
    token_endpoint(&zauth, token_response(&token(&zauth.uri(), OPERATOR)), 0).await;
    let server = app(&zauth.uri(), None);
    let response = callback(&server, &[], &[("code", "c"), ("state", "s")]).await;
    assert_refused(&response, "unavailable");
}
