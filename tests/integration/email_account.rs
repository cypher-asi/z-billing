//! Email verification, unverified-account limits, settings-added emails,
//! password reset, change-password and the sign-up race, over HTTP on
//! Postgres with emails captured in memory.

#[path = "../common/email_api.rs"]
mod email_api;

use email_api::*;
use opaque_ke::{ClientLogin, ClientLoginFinishParameters, CredentialResponse};
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::time::Duration;
use zid_crypto::ZeroAuthOpaque;
use zid_server::email::{CapturedEmails, EmailConfig, EmailProvider};

const WAIT: Duration = Duration::from_secs(10);

/// Token of the `nth` (0-based) email sent to `to`.
async fn emailed_token(captured: &CapturedEmails, to: &str, nth: usize) -> TestResult<String> {
    let sent = captured.wait_for(to, nth + 1, WAIT).await;
    let message = sent.get(nth).ok_or("email not sent")?;
    link_token(&message.text)
}

fn error_code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_up_link_verifies_the_address_once() -> TestResult {
    let (api, captured) = Api::start_capturing().await?;
    let created = sign_up(&api, "verify.me@example.com", "first password 1").await?;
    assert_eq!(created["email_verified"], json!(false));
    let session = field(&created, "access_token")?;
    let (_, status) = api.get("/v1/auth/email/status", Some(session)).await;
    assert_eq!(status["email_verified"], json!(false));

    let token = emailed_token(&captured, "verify.me@example.com", 0).await?;
    assert_eq!(token.len(), 64, "256-bit token");
    let body = json!({ "token": token });
    let verified = api.ok("/v1/auth/email/verify", &body, None).await?;
    assert_eq!(verified["email"], "verify.me@example.com");
    let (_, status) = api.get("/v1/auth/email/status", Some(session)).await;
    assert_eq!(status["email_verified"], json!(true));

    let (code, again) = api.post("/v1/auth/email/verify", &body, None).await;
    assert_eq!(
        (code, error_code(&again)),
        (StatusCode::BAD_REQUEST, "INVALID_TOKEN")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn unverified_account_cannot_add_ways_in() -> TestResult {
    let (api, captured) = Api::start_capturing().await?;
    let created = sign_up(&api, "squat@example.com", "squat password 1").await?;
    let session = field(&created, "access_token")?;

    let attach = json!({ "email": "more@example.com", "registration_request": b64(b"x") });
    let (code, body) = api
        .post(
            "/v1/credentials/email/register/init",
            &attach,
            Some(session),
        )
        .await;
    assert_eq!(
        (code, error_code(&body)),
        (StatusCode::FORBIDDEN, "EMAIL_NOT_VERIFIED")
    );
    let nonce = json!({ "address": "0x0000000000000000000000000000000000000001", "chain_id": 1 });
    let (code, _) = api
        .post("/v1/credentials/wallet/nonce", &nonce, Some(session))
        .await;
    assert_eq!(code, StatusCode::FORBIDDEN);

    let token = emailed_token(&captured, "squat@example.com", 0).await?;
    api.ok("/v1/auth/email/verify", &json!({ "token": token }), None)
        .await?;
    let prefix = "/v1/credentials/email/register";
    register(
        &api,
        prefix,
        "more@example.com",
        "more password 2",
        Some(session),
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn added_email_needs_its_link_and_then_blocks_sign_up() -> TestResult {
    let (api, captured) = Api::start_capturing().await?;
    sign_up(&api, "owner@example.com", "owner password 1").await?;
    let token = emailed_token(&captured, "owner@example.com", 0).await?;
    api.ok("/v1/auth/email/verify", &json!({ "token": token }), None)
        .await?;
    let session = login(&api, "owner@example.com", "owner password 1").await?;
    let owner = api.current_identity(&session).await?;

    let prefix = "/v1/credentials/email/register";
    register(
        &api,
        prefix,
        "second@example.com",
        "second password 2",
        Some(&session),
    )
    .await?;
    assert!(login(&api, "second@example.com", "second password 2")
        .await
        .is_err());
    let token = emailed_token(&captured, "second@example.com", 0).await?;
    api.ok("/v1/auth/email/verify", &json!({ "token": token }), None)
        .await?;
    let second = login(&api, "second@example.com", "second password 2").await?;
    assert_eq!(api.current_identity(&second).await?, owner);

    let start = start_registration("takeover password 3");
    let body = json!({ "email": "second@example.com", "registration_request": b64(&start.message.serialize()) });
    let init = api
        .ok("/v1/identity/email/register/init", &body, None)
        .await?;
    let upload = finish_registration(start, "takeover password 3", &init)?;
    let finish = json!({ "email": "second@example.com", "registration_upload": b64(&upload) });
    let (code, _) = api
        .post("/v1/identity/email/register/finish", &finish, None)
        .await;
    assert_eq!(code, StatusCode::CONFLICT);
    let still = login(&api, "second@example.com", "second password 2").await?;
    assert_eq!(api.current_identity(&still).await?, owner);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_sign_ups_for_one_address_have_one_winner() -> TestResult {
    let api = std::sync::Arc::new(Api::start().await?);
    let mut finishes = Vec::new();
    for i in 0..5 {
        let password = format!("racer password {i}");
        let start = start_registration(&password);
        let body = json!({ "email": "race@example.com", "registration_request": b64(&start.message.serialize()) });
        let init = api
            .ok("/v1/identity/email/register/init", &body, None)
            .await?;
        let upload = finish_registration(start, &password, &init)?;
        finishes.push((
            password,
            json!({ "email": "race@example.com", "registration_upload": b64(&upload) }),
        ));
    }
    let mut tasks = tokio::task::JoinSet::new();
    for (password, body) in finishes {
        let api = std::sync::Arc::clone(&api);
        tasks.spawn(async move {
            let (code, _) = api
                .post("/v1/identity/email/register/finish", &body, None)
                .await;
            (code, password)
        });
    }
    let (mut winners, mut conflicts) = (Vec::new(), 0);
    while let Some(joined) = tasks.join_next().await {
        match joined? {
            (StatusCode::OK, password) => winners.push(password),
            (StatusCode::CONFLICT, _) => conflicts += 1,
            (code, _) => return Err(format!("unexpected sign-up status {code}").into()),
        }
    }
    assert_eq!((winners.len(), conflicts), (1, 4));
    login(&api, "race@example.com", &winners[0]).await?;
    Ok(())
}

async fn reset_password(api: &Api, token: &str, password: &str) -> (StatusCode, Value) {
    let start = start_registration(password);
    let body = json!({ "token": token, "registration_request": b64(&start.message.serialize()) });
    let (code, init) = api.post("/v1/auth/password/reset/init", &body, None).await;
    if code != StatusCode::OK {
        return (code, init);
    }
    let upload = finish_registration(start, password, &init).expect("registration finish");
    let body = json!({ "token": token, "registration_upload": b64(&upload) });
    api.post("/v1/auth/password/reset/finish", &body, None)
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn password_reset_is_enumeration_safe_single_use_and_signs_out() -> TestResult {
    let (api, captured) = Api::start_capturing().await?;
    let created = sign_up(&api, "forgot@example.com", "forgotten password 1").await?;
    let old_session = field(&created, "access_token")?.to_string();

    for email in ["nobody@example.com", "forgot@example.com"] {
        let body = json!({ "email": email });
        let (code, answer) = api
            .post("/v1/auth/password/reset/request", &body, None)
            .await;
        assert_eq!(
            (code, answer),
            (StatusCode::ACCEPTED, json!({ "status": "accepted" }))
        );
    }
    let resets: Vec<_> = captured.wait_for("forgot@example.com", 2, WAIT).await;
    let token = link_token(&resets[1].text)?;
    assert!(resets[1].text.contains("/reset-password?token="));
    assert!(captured.all().iter().all(|m| m.to != "nobody@example.com"));

    let (code, _) = reset_password(&api, &token, "brand new password 2").await;
    assert_eq!(code, StatusCode::OK);
    let (code, body) = reset_password(&api, &token, "third password 3").await;
    assert_eq!(
        (code, error_code(&body)),
        (StatusCode::BAD_REQUEST, "INVALID_TOKEN")
    );

    let (code, _) = api.get("/v1/identity", Some(&old_session)).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED, "sessions end on reset");
    assert!(login(&api, "forgot@example.com", "forgotten password 1")
        .await
        .is_err());
    let session = login(&api, "forgot@example.com", "brand new password 2").await?;
    let (_, status) = api.get("/v1/auth/email/status", Some(&session)).await;
    assert_eq!(
        status["email_verified"],
        json!(true),
        "reset proves the mailbox"
    );
    Ok(())
}

/// Change-password round trips; `current` is what the caller types as the
/// current password.
async fn change_password(
    api: &Api,
    session: &str,
    current: &str,
    new: &str,
) -> TestResult<StatusCode> {
    let mut rng = rand::rngs::OsRng;
    let login = ClientLogin::<ZeroAuthOpaque>::start(&mut rng, current.as_bytes())?;
    let registration = start_registration(new);
    let body = json!({
        "email": "change@example.com",
        "credential_request": b64(&login.message.serialize()),
        "registration_request": b64(&registration.message.serialize()),
    });
    let init = api
        .ok("/v1/auth/password/change/init", &body, Some(session))
        .await?;
    let response: CredentialResponse<ZeroAuthOpaque> =
        serde_json::from_slice(&decode_b64(&init, "credential_response")?)?;
    let params = ClientLoginFinishParameters::default();
    let finalization = match login
        .state
        .finish(&mut rng, current.as_bytes(), response, params)
    {
        Ok(finish) => finish.message.serialize().to_vec(),
        Err(_) => vec![0u8; 64], // wrong password: the client cannot finish
    };
    let upload = finish_registration(registration, new, &init)?;
    let body = json!({
        "login_state_id": field(&init, "login_state_id")?,
        "credential_finalization": b64(&finalization),
        "registration_upload": b64(&upload),
    });
    Ok(api
        .post("/v1/auth/password/change/finish", &body, Some(session))
        .await
        .0)
}

#[tokio::test(flavor = "multi_thread")]
async fn change_password_needs_the_current_one_and_signs_out() -> TestResult {
    let api = Api::start().await?;
    let created = sign_up(&api, "change@example.com", "current password 1").await?;
    let session = field(&created, "access_token")?.to_string();

    let wrong = change_password(&api, &session, "not my password", "next password 2").await?;
    assert!(wrong.is_client_error(), "{wrong}");
    login(&api, "change@example.com", "current password 1").await?;

    let session = login(&api, "change@example.com", "current password 1").await?;
    let code = change_password(&api, &session, "current password 1", "next password 2").await?;
    assert_eq!(code, StatusCode::OK);
    let (code, _) = api.get("/v1/identity", Some(&session)).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED, "sessions end on change");
    assert!(login(&api, "change@example.com", "current password 1")
        .await
        .is_err());
    login(&api, "change@example.com", "next password 2").await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_email_is_sent_before_the_equal_reply() -> TestResult {
    let captured = CapturedEmails::default();
    let mut email = EmailConfig::with_provider(EmailProvider::Capture(captured.clone()));
    let floor = Duration::from_millis(800);
    email.min_reply = floor;
    let api = Api::start_with_email(email).await?;
    sign_up(&api, "known@example.com", "known password 1").await?;
    let sign_up_mails = captured.wait_for("known@example.com", 1, WAIT).await.len();

    let mut replies = Vec::new();
    for address in ["known@example.com", "unknown@example.com"] {
        let started = std::time::Instant::now();
        let body = json!({ "email": address });
        let reply = api
            .post("/v1/auth/password/reset/request", &body, None)
            .await;
        replies.push((reply, started.elapsed()));
        // Checked without waiting: the email went out before the reply.
        let sent = captured.all().iter().filter(|m| m.to == address).count();
        let expected = if address == "known@example.com" {
            sign_up_mails + 1
        } else {
            0
        };
        assert_eq!(sent, expected, "{address}");
    }
    let [(known, known_time), (unknown, unknown_time)] = &replies[..] else {
        return Err("two replies expected".into());
    };
    assert_eq!(known, unknown, "same status and body");
    assert_eq!(known.0, StatusCode::ACCEPTED);
    assert!(*known_time >= floor && *unknown_time >= floor);
    let gap = known_time.abs_diff(*unknown_time);
    assert!(gap < Duration::from_millis(500), "times differ by {gap:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn server_without_email_key_starts_and_reports_it() -> TestResult {
    let api =
        Api::start_with_email(EmailConfig::with_provider(EmailProvider::NotConfigured)).await?;
    let (code, ready) = api.get("/ready", None).await;
    assert_eq!(
        (code, ready["email"].clone()),
        (StatusCode::OK, json!("not_configured"))
    );
    sign_up(&api, "no.key@example.com", "still works 1").await?;
    let body = json!({ "email": "no.key@example.com" });
    let (code, _) = api
        .post("/v1/auth/password/reset/request", &body, None)
        .await;
    assert_eq!(code, StatusCode::ACCEPTED);
    let (_, ready) = api.get("/ready", None).await;
    let delivery = &ready["email_delivery"];
    assert_eq!(delivery["from_domain"], json!("zero.tech"));
    assert_eq!(delivery["from_domain_status"], json!(null));
    assert_eq!(delivery["last_send"]["outcome"], json!("not_configured"));
    Ok(())
}
