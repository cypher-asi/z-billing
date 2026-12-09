//! Email login attempt limits and per-IP endpoint limits, over HTTP and on
//! Postgres (REV91 #7).
//!
//! Limited answers must not reveal whether an account exists, and the
//! counters must be shared through the database, not process memory.

#[path = "../common/email_api.rs"]
mod email_api;

use email_api::*;
use opaque_ke::ClientLoginFinishParameters;
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::time::Duration;
use zid_crypto::current_timestamp;
use zid_policy::{Admission, LoginLimitConfig, LoginLimiter, LoginSubject};

/// Client bucket of requests sent without `X-Forwarded-For`.
const CLIENT: &str = "127.0.0.1";
/// A client on another network, named through the trusted proxy header.
const STRANGER: &str = "198.51.100.23";
use zid_server::email::{CapturedEmails, EmailConfig, EmailProvider};
use zid_storage::{EncryptedStorage, StorageCipher};

const MASTER_KEY: [u8; 32] = [7u8; 32];
const PASSWORD: &str = "correct horse battery staple 42";
const WAIT: Duration = Duration::from_secs(10);

/// A server on a fresh database, its outbox, and a second storage handle
/// on the same database (what another serverless instance would see).
struct Server {
    api: Api,
    captured: CapturedEmails,
    storage: EncryptedStorage,
}

async fn start() -> TestResult<Server> {
    let url = zid_storage::testing::fresh_database_url().await?;
    let captured = CapturedEmails::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let pg = zid_storage::testing::test_config(&url);
    let storage_config = zid_server::config::StorageConfig::Postgres(pg.clone());
    let mut config = zid_server::embedded_config(address, MASTER_KEY, storage_config);
    config.trusted_proxies = vec![CLIENT.parse()?];
    config.email = EmailConfig::with_provider(EmailProvider::Capture(captured.clone()));
    config.email.min_reply = FAST_REPLY;
    tokio::spawn(zid_server::serve(listener, config));
    let cipher = StorageCipher::from_master_key(&MASTER_KEY)?;
    let storage = EncryptedStorage::postgres(&pg, cipher).await?;
    let api = Api {
        http: reqwest::Client::new(),
        base: format!("http://{address}"),
        outbox: captured.clone(),
        database_url: url.clone(),
    };
    Ok(Server {
        api,
        captured,
        storage,
    })
}

/// Sign up `email` (link opened, one sign-in); returns the identity id.
async fn verified_account(server: &Server, email: &str) -> TestResult<String> {
    let created = sign_up(&server.api, email, PASSWORD).await?;
    Ok(field(&created, "identity_id")?.to_string())
}

/// A login start (one password guess); status, `Retry-After` and body.
async fn guess(api: &Api, email: &str) -> TestResult<(StatusCode, Option<u64>, Value)> {
    guess_from(api, email, None).await
}

/// [`guess`] from `client_ip` (through the trusted proxy header) if given.
async fn guess_from(
    api: &Api,
    email: &str,
    client_ip: Option<&str>,
) -> TestResult<(StatusCode, Option<u64>, Value)> {
    let start = opaque_ke::ClientLogin::<zid_crypto::ZeroAuthOpaque>::start(
        &mut rand::rngs::OsRng,
        b"a wrong guess",
    )?;
    let body = json!({ "email": email, "credential_request": b64(&start.message.serialize()) });
    let mut request = api
        .http
        .post(format!("{}/v1/auth/login/email/init", api.base))
        .json(&body);
    if let Some(client_ip) = client_ip {
        request = request.header("X-Forwarded-For", client_ip);
    }
    let response = request.send().await?;
    let status = response.status();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok());
    Ok((
        status,
        retry_after,
        response.json().await.unwrap_or(Value::Null),
    ))
}

async fn email_attempts(server: &Server, email: &str) -> TestResult<u32> {
    let config = LoginLimitConfig::default();
    let limiter = LoginLimiter::new(&server.storage, &config);
    let state = limiter
        .attempts(LoginSubject::Email(email).from_client(CLIENT))
        .await?;
    Ok(state.map_or(0, |s| s.attempts))
}

#[tokio::test(flavor = "multi_thread")]
async fn lockout_answers_alike_for_known_and_unknown_addresses() -> TestResult {
    let server = start().await?;
    let known = "known.account@example.com";
    verified_account(&server, known).await?;

    let mut locked_bodies = Vec::new();
    for email in [known, "no.such.account@example.com"] {
        for _ in 0..5 {
            let (status, _, _) = guess(&server.api, email).await?;
            assert_eq!(status, StatusCode::OK, "{email}");
        }
        let (status, retry_after, body) = guess(&server.api, email).await?;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{email}");
        let retry_after = retry_after.ok_or("no Retry-After")?;
        assert!((1..=30).contains(&retry_after), "{retry_after}");
        locked_bodies.push(body);
        assert_eq!(
            email_attempts(&server, email).await?,
            5,
            "locked adds nothing"
        );
    }
    assert_eq!(locked_bodies[0], locked_bodies[1]);
    assert_eq!(locked_bodies[0]["error"]["code"], "RATE_LIMITED");

    // Even the right password waits out the lock.
    assert!(login(&server.api, known, PASSWORD).await.is_err());
    Ok(())
}

/// Guesses from one network lock only that network (REV94 low finding 1):
/// the owner signs in from another one meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_strangers_guesses_do_not_lock_the_owner_out() -> TestResult {
    let server = start().await?;
    let email = "targeted.account@example.com";
    verified_account(&server, email).await?;
    for _ in 0..5 {
        let (status, _, _) = guess_from(&server.api, email, Some(STRANGER)).await?;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, _, _) = guess_from(&server.api, email, Some(STRANGER)).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    login(&server.api, email, PASSWORD).await?;
    let (status, _, _) = guess_from(&server.api, email, Some(STRANGER)).await?;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "the stranger stays locked"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn successful_login_clears_the_attempts() -> TestResult {
    let server = start().await?;
    let email = "clears.on.success@example.com";
    verified_account(&server, email).await?;

    for _ in 0..2 {
        guess(&server.api, email).await?;
    }
    // A finish that fails the password check is recorded; both logins
    // were counted at their start.
    let (_, _, state_a) = login_init(&server.api, email, PASSWORD).await?;
    let (client, response, _) = login_init(&server.api, email, PASSWORD).await?;
    let foreign = client.finish(
        &mut rand::rngs::OsRng,
        PASSWORD.as_bytes(),
        response,
        ClientLoginFinishParameters::default(),
    )?;
    let (status, _) = login_finish(&server.api, &state_a, &foreign.message.serialize()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(email_attempts(&server, email).await?, 4);

    // The 5th start locks the address after it; proving the password at
    // finish clears that lock and the count.
    login(&server.api, email, PASSWORD).await?;
    assert_eq!(email_attempts(&server, email).await?, 0);
    for _ in 0..5 {
        let (status, _, _) = guess(&server.api, email).await?;
        assert_eq!(status, StatusCode::OK);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn locked_account_is_answered_like_an_unknown_address() -> TestResult {
    let server = start().await?;
    let email = "locked.account@example.com";
    let identity_id: uuid::Uuid = verified_account(&server, email).await?.parse()?;

    // Another instance saw ten failed starts on the account (say, through
    // another address of it).
    let config = LoginLimitConfig::default();
    let limiter = LoginLimiter::new(&server.storage, &config);
    let now = current_timestamp();
    for _ in 0..config.per_account.free_attempts {
        limiter
            .admit(LoginSubject::Account(identity_id).from_client(CLIENT), now)
            .await?;
    }

    // No 429, but the right password cannot finish: the server answered
    // without the account's password file.
    let (client, response, _) = login_init(&server.api, email, PASSWORD).await?;
    let finished = client.finish(
        &mut rand::rngs::OsRng,
        PASSWORD.as_bytes(),
        response,
        ClientLoginFinishParameters::default(),
    );
    assert!(finished.is_err(), "a locked account must not open");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn password_reset_clears_the_lock() -> TestResult {
    let server = start().await?;
    let email = "reset.unlocks@example.com";
    verified_account(&server, email).await?;
    for _ in 0..6 {
        guess(&server.api, email).await?;
    }
    assert!(login(&server.api, email, PASSWORD).await.is_err());

    let body = json!({ "email": email });
    server
        .api
        .ok("/v1/auth/password/reset/request", &body, None)
        .await?;
    let sent = server.captured.wait_for(email, 2, WAIT).await;
    let token = link_token(&sent.get(1).ok_or("no reset email")?.text)?;
    let start = start_registration("a new password 2");
    let body = json!({ "token": token, "registration_request": b64(&start.message.serialize()) });
    let init = server
        .api
        .ok("/v1/auth/password/reset/init", &body, None)
        .await?;
    let upload = finish_registration(start, "a new password 2", &init)?;
    let body = json!({ "token": token, "registration_upload": b64(&upload) });
    server
        .api
        .ok("/v1/auth/password/reset/finish", &body, None)
        .await?;

    login(&server.api, email, "a new password 2").await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn backoff_doubles_on_postgres_with_a_fixed_clock() -> TestResult {
    let storage = zid_storage::testing::postgres_test_storage().await?;
    let config = LoginLimitConfig::default();
    let limiter = LoginLimiter::new(&storage, &config);
    let subject = LoginSubject::Email("backoff@example.com").from_client(CLIENT);
    let mut now = 1_000;
    for _ in 0..5 {
        assert_eq!(limiter.admit(subject, now).await?, Admission::Allowed);
    }
    let mut locks = Vec::new();
    for _ in 0..4 {
        let Admission::Locked { retry_after_secs } = limiter.admit(subject, now).await? else {
            return Err("expected a lock".into());
        };
        locks.push(retry_after_secs);
        now += retry_after_secs;
        assert_eq!(limiter.admit(subject, now).await?, Admission::Allowed);
    }
    assert_eq!(locks, [30, 60, 120, 240]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_attempts_are_all_counted() -> TestResult {
    let storage = std::sync::Arc::new(zid_storage::testing::postgres_test_storage().await?);
    let mut config = LoginLimitConfig::default();
    config.per_email.free_attempts = 1_000;
    let subject = LoginSubject::Email("racing@example.com").from_client(CLIENT);
    let tasks: Vec<_> = (0..12)
        .map(|_| {
            let storage = storage.clone();
            tokio::spawn(async move {
                LoginLimiter::new(storage.as_ref(), &config)
                    .admit(subject, 1_000)
                    .await
            })
        })
        .collect();
    for task in tasks {
        assert_eq!(task.await??, Admission::Allowed);
    }
    let state = LoginLimiter::new(storage.as_ref(), &config)
        .attempts(subject)
        .await?
        .ok_or("no row")?;
    assert_eq!(state.attempts, 12, "no update may be lost");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn anonymous_writers_are_limited_per_ip() -> TestResult {
    let server = start().await?;
    let body = json!({ "email": "someone@example.com" });
    for _ in 0..5 {
        let (status, _) = server
            .api
            .post("/v1/auth/password/reset/request", &body, None)
            .await;
        assert_eq!(status, StatusCode::ACCEPTED);
    }
    // Resend shares the email-sending window.
    let (status, answer) = server
        .api
        .post("/v1/auth/email/verify/resend", &body, None)
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(answer["error"]["code"], "RATE_LIMITED");

    for _ in 0..20 {
        let (status, _) = server.api.get("/v1/auth/oauth/not-a-provider", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let response = server
        .api
        .http
        .get(format!("{}/v1/auth/oauth/not-a-provider", server.api.base))
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(response.headers().contains_key("retry-after"));

    // Other classes keep their own windows.
    let (status, _, _) = guess(&server.api, "someone@example.com").await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn cleanup_removes_only_idle_rows_on_postgres() -> TestResult {
    let storage = zid_storage::testing::postgres_test_storage().await?;
    let config = LoginLimitConfig::default();
    let limiter = LoginLimiter::new(&storage, &config);
    let (idle, recent) = (
        LoginSubject::Email("idle@example.com").from_client(CLIENT),
        LoginSubject::Email("recent@example.com").from_client(CLIENT),
    );
    limiter.admit(idle, 1_000).await?;
    limiter.admit(recent, 50_000).await?;
    assert_eq!(
        limiter.remove_idle(1_000 + config.idle_reset_secs).await?,
        1
    );
    assert!(limiter.attempts(idle).await?.is_none());
    assert!(limiter.attempts(recent).await?.is_some());
    Ok(())
}
