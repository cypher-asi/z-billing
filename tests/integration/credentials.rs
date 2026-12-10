//! `GET /v1/credentials`, `DELETE /v1/credentials/:type/:id` and
//! `PUT /v1/credentials/:type/:id/primary` over HTTP on Postgres, with the
//! verification emails captured in memory so added emails take effect.

#[path = "../common/email_api.rs"]
mod email_api;

use email_api::*;
use k256::ecdsa::SigningKey;
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::time::Duration;
use zid_methods::wallet::{build_eip191_message, keccak256};
use zid_server::email::CapturedEmails;

const WAIT: Duration = Duration::from_secs(10);

/// Token of the `nth` (0-based) email sent to `to`.
async fn emailed_token(captured: &CapturedEmails, to: &str, nth: usize) -> TestResult<String> {
    let sent = captured.wait_for(to, nth + 1, WAIT).await;
    let message = sent.get(nth).ok_or("email not sent")?;
    link_token(&message.text)
}

async fn open_link(api: &Api, captured: &CapturedEmails, to: &str, nth: usize) -> TestResult {
    let token = emailed_token(captured, to, nth).await?;
    api.ok("/v1/auth/email/verify", &json!({ "token": token }), None)
        .await?;
    Ok(())
}

/// Email sign-up (link opened by [`sign_up`]); returns a session token.
async fn verified_account(api: &Api, email: &str) -> TestResult<String> {
    let session = sign_up(api, email, "account password 1").await?;
    Ok(field(&session, "access_token")?.to_string())
}

/// Add `email` from settings and open the link sent to it.
async fn attach_email(
    api: &Api,
    captured: &CapturedEmails,
    session: &str,
    email: &str,
) -> TestResult {
    let prefix = "/v1/credentials/email/register";
    register(api, prefix, email, "added password 2", Some(session)).await?;
    open_link(api, captured, email, 0).await
}

struct TestWallet {
    key: SigningKey,
    address: String,
}

impl TestWallet {
    fn new(seed: u8) -> Self {
        let key = SigningKey::from_slice(&[seed; 32]).expect("key");
        let point = key.verifying_key().to_encoded_point(false);
        let hash = keccak256(&point.as_bytes()[1..]);
        let address = format!("0x{}", hex::encode(&hash[12..]));
        Self { key, address }
    }

    /// Sign the message of a nonce response from `nonce_path`, post it to
    /// `path`.
    async fn prove(
        &self,
        api: &Api,
        nonce_path: &str,
        path: &str,
        session: Option<&str>,
    ) -> TestResult<Value> {
        let nonce = json!({ "address": self.address });
        let challenge = api.ok(nonce_path, &nonce, session).await?;
        let message = field(&challenge, "message")?;
        let hash = keccak256(build_eip191_message(message).as_bytes());
        let (signature, recovery_id) = self.key.sign_prehash_recoverable(&hash)?;
        let mut bytes = signature.to_bytes().to_vec();
        bytes.push(27 + recovery_id.to_byte());
        let body = json!({ "message": message, "signature": hex::encode(bytes) });
        api.ok(path, &body, session).await
    }
}

/// (method_type, method_id, primary) of every listed method.
async fn listed(api: &Api, session: &str) -> TestResult<Vec<(String, String, bool)>> {
    let (status, body) = api.get("/v1/credentials", Some(session)).await;
    if status != StatusCode::OK {
        return Err(format!("GET /v1/credentials returned {status}: {body}").into());
    }
    let credentials = body["credentials"]
        .as_array()
        .ok_or("no credentials array")?;
    Ok(credentials
        .iter()
        .map(|c| {
            let text = |name: &str| c[name].as_str().unwrap_or_default().to_string();
            (
                text("method_type"),
                text("method_id"),
                c["primary"] == json!(true),
            )
        })
        .collect())
}

fn entry(kind: &str, id: &str, primary: bool) -> (String, String, bool) {
    (kind.to_string(), id.to_string(), primary)
}

/// (method_id, verification_method, verification_provider) of every listed
/// method, after checking each `verified_at` is an RFC 3339 time.
async fn verifications(api: &Api, session: &str) -> TestResult<Vec<(String, Value, Value)>> {
    let (status, body) = api.get("/v1/credentials", Some(session)).await;
    if status != StatusCode::OK {
        return Err(format!("GET /v1/credentials returned {status}: {body}").into());
    }
    let mut found = Vec::new();
    for c in body["credentials"]
        .as_array()
        .ok_or("no credentials array")?
    {
        let at = c["verified_at"].as_str().ok_or("verified_at missing")?;
        chrono::DateTime::parse_from_rfc3339(at)?;
        let id = c["method_id"].as_str().unwrap_or_default().to_string();
        found.push((
            id,
            c["verification_method"].clone(),
            c["verification_provider"].clone(),
        ));
    }
    Ok(found)
}

fn verified_by(id: &str, how: &str) -> (String, Value, Value) {
    (id.to_string(), json!(how), Value::Null)
}

async fn delete(api: &Api, session: &str, kind: &str, id: &str) -> (StatusCode, Value) {
    let url = format!("{}/v1/credentials/{kind}/{id}", api.base);
    let response = api
        .http
        .delete(url)
        .bearer_auth(session)
        .send()
        .await
        .expect("request");
    let status = response.status();
    (status, response.json().await.unwrap_or(Value::Null))
}

async fn set_primary(api: &Api, session: &str, kind: &str, id: &str) -> (StatusCode, Value) {
    let url = format!("{}/v1/credentials/{kind}/{id}/primary", api.base);
    let response = api
        .http
        .put(url)
        .bearer_auth(session)
        .send()
        .await
        .expect("request");
    let status = response.status();
    (status, response.json().await.unwrap_or(Value::Null))
}

fn error_code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn email_account_lists_removes_and_sets_primary() -> TestResult {
    let (api, captured) = Api::start_capturing().await?;
    let session = verified_account(&api, "owner@example.com").await?;
    assert_eq!(
        listed(&api, &session).await?,
        vec![entry("email", "owner@example.com", true)]
    );
    let (status, body) = delete(&api, &session, "email", "owner@example.com").await;
    assert_eq!(
        (status, error_code(&body)),
        (StatusCode::CONFLICT, "CONFLICT")
    );

    attach_email(&api, &captured, &session, "second@example.com").await?;
    let wallet = TestWallet::new(41);
    let link = ("/v1/credentials/wallet/nonce", "/v1/credentials/wallet");
    wallet.prove(&api, link.0, link.1, Some(&session)).await?;
    assert_eq!(
        listed(&api, &session).await?,
        vec![
            entry("email", "owner@example.com", true),
            entry("email", "second@example.com", false),
            entry("wallet", &wallet.address, false),
        ]
    );

    let checksummed = wallet.address.to_uppercase().replacen("0X", "0x", 1);
    let (status, body) = set_primary(&api, &session, "wallet", &checksummed).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["primary"],
        json!({ "method_type": "wallet", "method_id": wallet.address })
    );
    assert!(listed(&api, &session)
        .await?
        .contains(&entry("wallet", &wallet.address, true)));

    let (status, _) = delete(&api, &session, "email", "second@example.com").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(login(&api, "second@example.com", "added password 2")
        .await
        .is_err());
    let (status, _) = delete(&api, &session, "wallet", &checksummed).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        listed(&api, &session).await?,
        vec![entry("email", "owner@example.com", true)]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_methods_are_refused() -> TestResult {
    let api = Api::start().await?;
    let session = verified_account(&api, "who@example.com").await?;
    for (kind, id, expected) in [
        ("oauth", "myspace", StatusCode::BAD_REQUEST),
        ("passkey", "x", StatusCode::BAD_REQUEST),
        ("oauth", "epic", StatusCode::NOT_FOUND),
        ("email", "nobody@example.com", StatusCode::NOT_FOUND),
        (
            "wallet",
            "0x0000000000000000000000000000000000000001",
            StatusCode::NOT_FOUND,
        ),
    ] {
        assert_eq!(
            delete(&api, &session, kind, id).await.0,
            expected,
            "DELETE {kind}/{id}"
        );
        assert_eq!(
            set_primary(&api, &session, kind, id).await.0,
            expected,
            "PUT {kind}/{id}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn wallet_account_keeps_its_last_wallet() -> TestResult {
    let api = Api::start().await?;
    let wallet = TestWallet::new(42);
    let sign_up = (
        "/v1/identity/wallet/challenge",
        "/v1/identity/wallet/verify",
    );
    let created = wallet.prove(&api, sign_up.0, sign_up.1, None).await?;
    let session = field(&created, "access_token")?;
    assert_eq!(
        listed(&api, session).await?,
        vec![entry("wallet", &wallet.address, true)]
    );
    let (status, _) = delete(&api, session, "wallet", &wallet.address).await;
    assert_eq!(status, StatusCode::CONFLICT);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn self_custody_identity_may_remove_its_only_email() -> TestResult {
    let (api, captured) = Api::start_capturing().await?;
    let (_, session) = create_self_custody_identity(&api).await?;
    assert!(listed(&api, &session).await?.is_empty());
    attach_email(&api, &captured, &session, "keys@example.com").await?;
    assert_eq!(
        listed(&api, &session).await?,
        vec![entry("email", "keys@example.com", true)]
    );
    let (status, _) = delete(&api, &session, "email", "keys@example.com").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(listed(&api, &session).await?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn each_method_lists_how_and_when_it_was_verified() -> TestResult {
    let (api, captured) = Api::start_capturing().await?;
    let session = verified_account(&api, "proof@example.com").await?;
    attach_email(&api, &captured, &session, "added@example.com").await?;
    let wallet = TestWallet::new(43);
    let link = ("/v1/credentials/wallet/nonce", "/v1/credentials/wallet");
    wallet.prove(&api, link.0, link.1, Some(&session)).await?;
    assert_eq!(
        verifications(&api, &session).await?,
        vec![
            verified_by("proof@example.com", "email_link"),
            verified_by("added@example.com", "email_link"),
            verified_by(&wallet.address, "wallet_signature"),
        ]
    );

    let signer = TestWallet::new(44);
    let sign_up = (
        "/v1/identity/wallet/challenge",
        "/v1/identity/wallet/verify",
    );
    let created = signer.prove(&api, sign_up.0, sign_up.1, None).await?;
    let session = field(&created, "access_token")?;
    assert_eq!(
        verifications(&api, session).await?,
        vec![verified_by(&signer.address, "wallet_signature")]
    );
    Ok(())
}
