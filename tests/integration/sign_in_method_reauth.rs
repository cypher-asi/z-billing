//! Security review M4 over HTTP on Postgres: a stolen access token cannot
//! plant a sign-in method that outlives a password reset.
//!
//! - Adding an email, OAuth link or wallet needs a session signed in within
//!   `REAUTH_MAX_AGE_SECS` (401 `REAUTH_REQUIRED` otherwise).
//! - A password reset voids attach-email links requested before it.

#[path = "../common/email_api.rs"]
mod email_api;

use email_api::*;
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;
use zid_server::email::{CapturedEmails, EmailConfig, EmailProvider};
use zid_sessions::Session;
use zid_storage::{EncryptedStorage, Storage, StorageCipher, CF_SESSIONS};

const WAIT: Duration = Duration::from_secs(10);
const VICTIM: &str = "victim@example.com";
const ATTACKER: &str = "attacker@example.com";
const ATTACK_PASSWORD: &str = "attacker password 9";
const ADD_EMAIL: &str = "/v1/credentials/email/register";

/// A server, direct access to its database, and its outbox.
struct Env {
    api: Api,
    storage: EncryptedStorage,
    captured: CapturedEmails,
}

async fn start() -> TestResult<Env> {
    let url = zid_storage::testing::fresh_database_url().await?;
    let captured = CapturedEmails::default();
    let email = EmailConfig::with_provider(EmailProvider::Capture(captured.clone()));
    let api = Api::start_on_database(&url, email).await?;
    let cipher = StorageCipher::from_master_key(&MASTER_KEY)?;
    let config = zid_storage::testing::test_config(&url);
    let storage = EncryptedStorage::postgres(&config, cipher).await?;
    Ok(Env {
        api,
        storage,
        captured,
    })
}

fn error_code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

/// Token of the `nth` (0-based) email sent to `to`.
async fn emailed_token(env: &Env, to: &str, nth: usize) -> TestResult<String> {
    let sent = env.captured.wait_for(to, nth + 1, WAIT).await;
    link_token(&sent.get(nth).ok_or("email not sent")?.text)
}

/// Email sign-up with its link opened; returns the creation response.
async fn verified_sign_up(env: &Env, email: &str, password: &str) -> TestResult<Value> {
    let created = sign_up(&env.api, email, password).await?;
    let body = json!({ "token": emailed_token(env, email, 0).await? });
    env.api.ok("/v1/auth/email/verify", &body, None).await?;
    Ok(created)
}

/// Pretend the session behind `created` signed in an hour ago.
async fn age_session(env: &Env, created: &Value) -> TestResult {
    let session_id: Uuid = field(created, "session_id")?.parse()?;
    let key = session_id.as_bytes();
    let mut session: Session = env
        .storage
        .get(CF_SESSIONS, key)
        .await?
        .ok_or("session missing")?;
    session.created_at -= 3600;
    env.storage.put(CF_SESSIONS, key, &session).await?;
    Ok(())
}

/// Reset `email`'s password through the `nth` email sent to it.
async fn reset_password(env: &Env, email: &str, nth: usize, password: &str) -> TestResult {
    let body = json!({ "email": email });
    let (code, _) = env
        .api
        .post("/v1/auth/password/reset/request", &body, None)
        .await;
    assert_eq!(code, StatusCode::ACCEPTED);
    let token = emailed_token(env, email, nth).await?;
    let start = start_registration(password);
    let body = json!({ "token": token, "registration_request": b64(&start.message.serialize()) });
    let init = env
        .api
        .ok("/v1/auth/password/reset/init", &body, None)
        .await?;
    let upload = finish_registration(start, password, &init)?;
    let body = json!({ "token": token, "registration_upload": b64(&upload) });
    env.api
        .ok("/v1/auth/password/reset/finish", &body, None)
        .await?;
    Ok(())
}

/// Every route that adds a sign-in method, with a well-formed body.
fn add_method_requests() -> Vec<(&'static str, Value)> {
    let registration = b64(&start_registration(ATTACK_PASSWORD).message.serialize());
    let wallet = "0x0000000000000000000000000000000000000001";
    let callback = json!({ "code": "code", "state": "state", "code_verifier": "v".repeat(43) });
    vec![
        (
            "/v1/credentials/email/register/init",
            json!({ "email": ATTACKER, "registration_request": registration }),
        ),
        (
            "/v1/credentials/email/register/finish",
            json!({ "email": ATTACKER, "registration_upload": b64(b"upload") }),
        ),
        (
            "/v1/credentials/wallet/nonce",
            json!({ "address": wallet, "chain_id": 1 }),
        ),
        (
            "/v1/credentials/wallet",
            json!({ "message": "message", "signature": "0x00" }),
        ),
        ("/v1/credentials/oauth/google", json!({})),
        ("/v1/credentials/oauth/google/callback", callback),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn adding_a_sign_in_method_needs_a_recent_sign_in() -> TestResult {
    let env = start().await?;
    let created = verified_sign_up(&env, VICTIM, "victim password 1").await?;
    let stale = field(&created, "access_token")?;
    age_session(&env, &created).await?;

    for (path, body) in add_method_requests() {
        let (code, reply) = env.api.post(path, &body, Some(stale)).await;
        assert_eq!(
            (code, error_code(&reply)),
            (StatusCode::UNAUTHORIZED, "REAUTH_REQUIRED"),
            "{path}"
        );
    }
    // The old session itself still works for everything else.
    let (code, _) = env.api.get("/v1/credentials", Some(stale)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(env.captured.all().iter().all(|m| m.to != ATTACKER));

    // Signing in again re-authenticates.
    let fresh = login(&env.api, VICTIM, "victim password 1").await?;
    register(
        &env.api,
        ADD_EMAIL,
        "mine@example.com",
        "my password 2",
        Some(&fresh),
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn email_planted_with_a_stolen_token_does_not_survive_a_reset() -> TestResult {
    let env = start().await?;
    verified_sign_up(&env, VICTIM, "victim password 1").await?;
    // The attacker holds a token of a session the victim just signed in to.
    let stolen = login(&env.api, VICTIM, "victim password 1").await?;
    register(
        &env.api,
        ADD_EMAIL,
        ATTACKER,
        ATTACK_PASSWORD,
        Some(&stolen),
    )
    .await?;
    let attach_link = emailed_token(&env, ATTACKER, 0).await?;

    reset_password(&env, VICTIM, 1, "victim password 2").await?;

    let body = json!({ "token": attach_link });
    let (code, reply) = env.api.post("/v1/auth/email/verify", &body, None).await;
    assert_eq!(
        (code, error_code(&reply)),
        (StatusCode::BAD_REQUEST, "INVALID_TOKEN")
    );
    assert!(login(&env.api, ATTACKER, ATTACK_PASSWORD).await.is_err());
    let (code, _) = env.api.get("/v1/credentials", Some(&stolen)).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED, "the stolen session ended");

    let owner = login(&env.api, VICTIM, "victim password 2").await?;
    let (_, listed) = env.api.get("/v1/credentials", Some(&owner)).await;
    let methods = listed["credentials"].as_array().ok_or("no credentials")?;
    assert_eq!(methods.len(), 1, "only the victim's own email: {listed}");
    Ok(())
}
