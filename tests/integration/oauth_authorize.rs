//! zauth as an authorization server for zpay's operator console, over HTTP:
//! the whole hand-off exactly as zpay calls it, then every refusal.
//!
//! Each test runs the real HTTP server in-process on an ephemeral port with
//! its own fresh Postgres database (see `zid_storage::testing`).

use base64::Engine;
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;
use zid_crypto::{
    canonicalize_challenge, canonicalize_identity_creation_message,
    derive_identity_signing_keypair, derive_machine_keypair, generate_neural_key, sign_as_identity,
    sign_as_machine, Challenge, MachineKeyCapabilities, MachineKeyPair, SignaturePurpose,
};
use zid_server::config::StorageConfig;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CLIENT: &str = "zpay-operator";
const REDIRECT: &str = "https://zpay.zero.tech/operator/api/sign-in/callback";
/// RFC 7636 Appendix B.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const STATE: &str = "zpay-state-123";

const CAPABILITIES: MachineKeyCapabilities =
    MachineKeyCapabilities::AUTHENTICATE.union(MachineKeyCapabilities::SIGN);

struct Server {
    base: String,
    http: Client,
}

/// A signed-in zauth user: access token and session.
struct SignedIn {
    identity_id: Uuid,
    token: String,
    session_id: String,
}

impl Server {
    async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let url = zid_storage::testing::fresh_database_url().await?;
        let storage = StorageConfig::Postgres(zid_storage::testing::test_config(&url));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let config = zid_server::embedded_config(address, [7u8; 32], storage);
        let server = zid_server::start(listener, config).await?;
        tokio::spawn(server.run());
        Ok(Self {
            base: format!("http://{address}"),
            http: Client::new(),
        })
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        token: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut request = self.http.request(method, format!("{}{path}", self.base));
        if let Some(body) = body {
            request = request.json(body);
        }
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.expect("request");
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    /// `POST /v1/oauth/token` as zpay's server sends it.
    async fn token(&self, form: &[(&str, &str)]) -> (StatusCode, String, Value) {
        let response = self
            .http
            .post(format!("{}/v1/oauth/token", self.base))
            .form(form)
            .send()
            .await
            .expect("token request");
        let status = response.status();
        let cache = response
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        (status, cache, response.json().await.unwrap_or(Value::Null))
    }

    /// zpay's session check: the token as bearer and in the body.
    async fn introspect_as_zpay(&self, token: &str) -> (StatusCode, Value) {
        let body = json!({ "token": token });
        self.send(
            Method::POST,
            "/v1/auth/introspect",
            Some(&body),
            Some(token),
        )
        .await
    }

    async fn check(&self, query: &str) -> (StatusCode, Value) {
        let path = format!("/v1/oauth/authorize/check?{query}");
        self.send(Method::GET, &path, None, None).await
    }

    /// Approve as `user`; returns the code from the redirect.
    async fn approve(&self, user: &SignedIn) -> String {
        let (status, body) = self
            .send(
                Method::POST,
                "/v1/oauth/authorize",
                Some(&authorize_body()),
                Some(&user.token),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "approve: {body}");
        let target = body["redirect_to"].as_str().expect("redirect_to");
        let query = target
            .strip_prefix(&format!("{REDIRECT}?"))
            .unwrap_or_else(|| panic!("redirect to an unregistered URI: {target}"));
        let pairs: Vec<(&str, &str)> = query.split('&').filter_map(|p| p.split_once('=')).collect();
        assert_eq!(pairs.len(), 2, "{target}");
        assert_eq!(pairs[1], ("state", STATE));
        assert_eq!(pairs[0].0, "code");
        pairs[0].1.to_string()
    }

    async fn sign_in(&self) -> Result<SignedIn, Box<dyn std::error::Error>> {
        let (identity_id, machine_id, key) = self.create_identity().await?;
        let path = format!("/v1/auth/challenge?machine_id={machine_id}");
        let (status, body) = self.send(Method::GET, &path, None, None).await;
        assert!(status.is_success(), "challenge: {status} {body}");
        let challenge_json = base64::engine::general_purpose::STANDARD
            .decode(body["challenge"].as_str().unwrap_or_default())?;
        let challenge: Challenge = serde_json::from_slice(&challenge_json)?;
        let signature = sign_as_machine(
            &key,
            SignaturePurpose::MachineChallenge,
            &canonicalize_challenge(&challenge),
        )?;
        let login = json!({
            "machine_id": machine_id,
            "challenge_id": body["challenge_id"],
            "signature": hex::encode(signature),
        });
        let (status, body) = self
            .send(Method::POST, "/v1/auth/login/machine", Some(&login), None)
            .await;
        assert!(status.is_success(), "login: {status} {body}");
        Ok(SignedIn {
            identity_id,
            token: body["access_token"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            session_id: body["session_id"].as_str().unwrap_or_default().to_string(),
        })
    }

    async fn create_identity(
        &self,
    ) -> Result<(Uuid, Uuid, MachineKeyPair), Box<dyn std::error::Error>> {
        let neural_key = generate_neural_key()?;
        let identity_id = Uuid::new_v4();
        let (verifying_key, identity_key) =
            derive_identity_signing_keypair(&neural_key, &identity_id)?;
        let machine_id = Uuid::new_v4();
        let root = generate_neural_key()?;
        let key = derive_machine_keypair(&root, &identity_id, &machine_id, 0, CAPABILITIES)?;
        let created_at = chrono::Utc::now().timestamp() as u64;
        let message = canonicalize_identity_creation_message(
            &identity_id,
            &verifying_key,
            &machine_id,
            &key.public_key().to_bytes(),
            created_at,
        );
        let signature =
            sign_as_identity(&identity_key, SignaturePurpose::IdentityCreation, &message)?;
        let body = json!({
            "identity_id": identity_id,
            "identity_signing_public_key": hex::encode(&verifying_key),
            "authorization_signature": hex::encode(signature),
            "machine_key": {
                "machine_id": machine_id,
                "public_key": hex::encode(key.public_key().to_bytes()),
                "capabilities": CAPABILITIES.to_string_vec(),
                "device_name": "laptop",
                "device_platform": "test",
            },
            "namespace_name": "Personal",
            "created_at": created_at,
        });
        let (status, response) = self
            .send(Method::POST, "/v1/identity", Some(&body), None)
            .await;
        assert!(status.is_success(), "create identity: {status} {response}");
        Ok((identity_id, machine_id, key))
    }

    async fn revoke(&self, user: &SignedIn) {
        let body = json!({ "session_id": user.session_id });
        let (status, body) = self
            .send(
                Method::POST,
                "/v1/session/revoke",
                Some(&body),
                Some(&user.token),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "revoke: {body}");
    }
}

fn authorize_body() -> Value {
    json!({
        "response_type": "code",
        "client_id": CLIENT,
        "redirect_uri": REDIRECT,
        "state": STATE,
        "code_challenge": CHALLENGE,
        "code_challenge_method": "S256",
    })
}

fn authorize_query(redirect_uri: &str, client_id: &str, method: &str) -> String {
    format!(
        "response_type=code&client_id={client_id}&redirect_uri={}&state={STATE}\
         &code_challenge={CHALLENGE}&code_challenge_method={method}",
        redirect_uri.replace(':', "%3A").replace('/', "%2F")
    )
}

fn exchange_form<'a>(
    code: &'a str,
    redirect_uri: &'a str,
    verifier: &'a str,
) -> Vec<(&'a str, &'a str)> {
    vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", CLIENT),
        ("code_verifier", verifier),
    ]
}

#[tokio::test]
async fn signed_in_user_is_handed_to_zpay_with_a_z_billing_token() -> TestResult {
    let server = Server::start().await?;
    let user = server.sign_in().await?;

    let (status, check) = server
        .check(&authorize_query(REDIRECT, CLIENT, "S256"))
        .await;
    assert_eq!(status, StatusCode::OK, "{check}");
    assert_eq!(check["client_name"], "zpay operator console");
    let deny = check["deny_url"].as_str().unwrap_or_default();
    assert!(
        deny.starts_with(&format!("{REDIRECT}?error=access_denied&")),
        "{deny}"
    );
    assert!(deny.ends_with(&format!("&state={STATE}")), "{deny}");

    let code = server.approve(&user).await;
    let (status, cache, body) = server
        .token(&exchange_form(&code, REDIRECT, VERIFIER))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(cache, "no-store");
    assert_eq!(body["token_type"], "Bearer");
    assert!(body["expires_in"]
        .as_u64()
        .is_some_and(|s| s > 0 && s <= 900));
    assert!(body.get("refresh_token").is_none());
    let token = body["access_token"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let payload = token.split('.').nth(1).unwrap_or_default();
    let claims: Value =
        serde_json::from_slice(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload)?)?;
    assert_eq!(claims["aud"], json!(["z-billing"]));
    assert_eq!(claims["sub"], user.identity_id.to_string());
    assert_eq!(claims["session_id"], user.session_id);

    // zpay's check: active, for this identity.
    let (status, body) = server.introspect_as_zpay(&token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["active"], true);
    assert_eq!(body["identity_id"], user.identity_id.to_string());

    // The z-billing token is no zauth token: the account API refuses it,
    // and it cannot approve more codes.
    let (status, _) = server
        .send(Method::GET, "/v1/identity", None, Some(&token))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = server
        .send(
            Method::POST,
            "/v1/oauth/authorize",
            Some(&authorize_body()),
            Some(&token),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A code works once.
    let (status, _, body) = server
        .token(&exchange_form(&code, REDIRECT, VERIFIER))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_grant");

    // Signing out of zauth locks zpay at its next check.
    server.revoke(&user).await;
    let (status, _) = server.introspect_as_zpay(&token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn token_requests_get_rfc_6749_errors() -> TestResult {
    let server = Server::start().await?;
    let user = server.sign_in().await?;
    let other = "eBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let near_miss = "https://zpay.zero.tech/operator";

    for (redirect_uri, verifier) in [(REDIRECT, other), (near_miss, VERIFIER)] {
        let code = server.approve(&user).await;
        let (status, _, body) = server
            .token(&exchange_form(&code, redirect_uri, verifier))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "invalid_grant");
        // The failed attempt burned the code.
        let (_, _, body) = server
            .token(&exchange_form(&code, REDIRECT, VERIFIER))
            .await;
        assert_eq!(body["error"], "invalid_grant");
    }

    let code = server.approve(&user).await;
    let mut unknown_client = exchange_form(&code, REDIRECT, VERIFIER);
    unknown_client[3] = ("client_id", "someone-else");
    let (status, _, body) = server.token(&unknown_client).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], "invalid_client");

    let mut wrong_grant = exchange_form(&code, REDIRECT, VERIFIER);
    wrong_grant[0] = ("grant_type", "password");
    let (status, _, body) = server.token(&wrong_grant).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("unsupported_grant_type"))
    );

    let mut missing = exchange_form(&code, REDIRECT, VERIFIER);
    missing.pop();
    let (_, _, body) = server.token(&missing).await;
    assert_eq!(body["error"], "invalid_request");

    let mut repeated = exchange_form(&code, REDIRECT, VERIFIER);
    repeated.push(("code", "another"));
    let (_, _, body) = server.token(&repeated).await;
    assert_eq!(body["error"], "invalid_request");

    let json_body = json!({ "grant_type": "authorization_code", "code": code });
    let (status, body) = server
        .send(Method::POST, "/v1/oauth/token", Some(&json_body), None)
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_request"))
    );

    // None of these refusals used up the code.
    let (status, _, body) = server
        .token(&exchange_form(&code, REDIRECT, VERIFIER))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

#[tokio::test]
async fn authorize_never_redirects_to_an_unregistered_address() -> TestResult {
    let server = Server::start().await?;
    let user = server.sign_in().await?;

    for query in [
        authorize_query("https://zpay.zero.tech/operator", CLIENT, "S256"),
        authorize_query(&format!("{REDIRECT}/"), CLIENT, "S256"),
        authorize_query(
            "https://zpay.zero.tech.evil.com/operator/api/sign-in/callback",
            CLIENT,
            "S256",
        ),
        authorize_query(REDIRECT, "unknown-app", "S256"),
        format!(
            "{}&redirect_uri=https%3A%2F%2Fevil.com",
            authorize_query(REDIRECT, CLIENT, "S256")
        ),
    ] {
        let (status, body) = server.check(&query).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(body["error"], "invalid_request");
        assert!(body.get("error_url").is_none(), "{query}: {body}");
    }
    let mut near_miss = authorize_body();
    near_miss["redirect_uri"] = json!("https://zpay.zero.tech/operator");
    let (status, body) = server
        .send(
            Method::POST,
            "/v1/oauth/authorize",
            Some(&near_miss),
            Some(&user.token),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.get("redirect_to").is_none());

    // A registered client and URI with a bad parameter may be told so.
    let (status, body) = server
        .check(&authorize_query(REDIRECT, CLIENT, "plain"))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let error_url = body["error_url"].as_str().unwrap_or_default();
    assert!(
        error_url.starts_with(&format!("{REDIRECT}?error=invalid_request&")),
        "{body}"
    );

    // Approval needs a zauth session.
    let (status, _) = server
        .send(
            Method::POST,
            "/v1/oauth/authorize",
            Some(&authorize_body()),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A session ended between approval and exchange gets no token.
    let code = server.approve(&user).await;
    server.revoke(&user).await;
    let (status, _, body) = server
        .token(&exchange_form(&code, REDIRECT, VERIFIER))
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    Ok(())
}
