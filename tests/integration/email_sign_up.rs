//! Email sign-up over HTTP on Postgres: the finish answer is the same for
//! every address, the identity exists only once the emailed link is opened
//! by the client that started the sign-up, sign-up mail to one address is
//! paced, and an unopened sign-up holds nothing.

#[path = "../common/email_api.rs"]
mod email_api;

use email_api::*;
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::sync::Arc;

const SIGN_UP_SUBJECT: &str = "Confirm your email to create your zID account";
const EXISTS_SUBJECT: &str = "You already have a zID account";
const WAIT: std::time::Duration = std::time::Duration::from_secs(10);

fn error_code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

/// The pending-sign-up secret of a `202 accepted` finish answer, checking
/// the answer has exactly the fixed shape every address gets.
fn accepted_secret(answer: &(StatusCode, Value)) -> TestResult<String> {
    let (code, body) = answer;
    assert_eq!(*code, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["status"], json!("accepted"));
    let object = body.as_object().ok_or("answer is not an object")?;
    assert_eq!(object.len(), 2, "only status and secret: {body}");
    let secret = field(body, "pending_sign_up_secret")?;
    assert_eq!(secret.len(), 64, "256-bit secret");
    assert!(secret.chars().all(|c| c.is_ascii_hexdigit()));
    Ok(secret.to_string())
}

/// Subjects of the emails sent to `to`, in order.
fn subjects(api: &Api, to: &str) -> Vec<String> {
    let sent = api.outbox.all();
    sent.into_iter()
        .filter(|m| m.to == to)
        .map(|m| m.subject)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_up_link_creates_a_verified_account_once() -> TestResult {
    let api = Api::start().await?;
    let email = "verify.me@example.com";
    let answer = start_sign_up(&api, email, "first password 1").await?;
    let secret = accepted_secret(&answer)?;
    assert!(login(&api, email, "first password 1").await.is_err());

    let token = emailed_token(&api, email, 1).await?;
    assert_eq!(token.len(), 64, "256-bit token");
    assert_eq!(subjects(&api, email), [SIGN_UP_SUBJECT]);
    let verified = open_sign_up_link(&api, &token, &secret).await?;
    assert_eq!(
        verified,
        json!({ "status": "verified", "email": "verify.me@example.com" })
    );
    let session = login(&api, email, "first password 1").await?;
    let (_, status) = api.get("/v1/auth/email/status", Some(&session)).await;
    assert_eq!(status["email_verified"], json!(true));

    let body = json!({ "token": token, "pending_sign_up_secret": secret });
    let (code, again) = api.post("/v1/auth/email/verify", &body, None).await;
    assert_eq!(
        (code, error_code(&again)),
        (StatusCode::BAD_REQUEST, "INVALID_TOKEN")
    );
    Ok(())
}

/// Security review Low 10: a sign-up someone started for another person's
/// address is not completed with the starter's password when that person
/// opens the emailed link.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_without_the_starting_clients_secret_creates_nothing() -> TestResult {
    let api = Api::start().await?;
    let email = "victim@example.com";
    // The attacker keeps their secret; the link goes to the victim.
    accepted_secret(&start_sign_up(&api, email, "attacker pw 9").await?)?;
    let token = emailed_token(&api, email, 1).await?;

    let wrong = "0".repeat(64);
    for body in [
        json!({ "token": token }),
        json!({ "token": token, "pending_sign_up_secret": wrong }),
    ] {
        let (code, answer) = api.post("/v1/auth/email/verify", &body, None).await;
        assert_eq!(
            (code, error_code(&answer)),
            (StatusCode::BAD_REQUEST, "SIGN_UP_RESTART_REQUIRED"),
            "{answer}"
        );
    }
    assert!(login(&api, email, "attacker pw 9").await.is_err());

    // The victim signs up for themselves once the cooldown passed.
    end_sign_up_cooldown(&api, email).await?;
    let owner = sign_up(&api, email, "owner password 2").await?;
    assert!(login(&api, email, "attacker pw 9").await.is_err());
    let session = login(&api, email, "owner password 2").await?;
    assert_eq!(
        api.current_identity(&session).await?,
        field(&owner, "identity_id")?
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn repeated_sign_ups_for_one_address_get_one_email_per_cooldown() -> TestResult {
    let api = Api::start().await?;
    let email = "spam@example.com";
    for i in 0..3 {
        let answer = start_sign_up(&api, email, &format!("password {i}")).await?;
        accepted_secret(&answer)?;
    }
    // Sending is done before the answer, so the outbox is final here.
    assert_eq!(subjects(&api, email), [SIGN_UP_SUBJECT]);

    end_sign_up_cooldown(&api, email).await?;
    accepted_secret(&start_sign_up(&api, email, "password 3").await?)?;
    assert_eq!(subjects(&api, email), [SIGN_UP_SUBJECT, SIGN_UP_SUBJECT]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn taken_and_free_addresses_get_the_same_answer() -> TestResult {
    let api = Api::start().await?;
    let owner = sign_up(&api, "owner@example.com", "owner password 1").await?;
    let owner_id = field(&owner, "identity_id")?.to_string();

    let taken = start_sign_up(&api, "owner@example.com", "attacker password 2").await?;
    let fresh = start_sign_up(&api, "fresh@example.com", "fresh password 3").await?;
    accepted_secret(&taken)?;
    let fresh_secret = accepted_secret(&fresh)?;

    let to_owner = api.outbox.wait_for("owner@example.com", 2, WAIT).await;
    let notice = to_owner.get(1).ok_or("no account-exists notice")?;
    assert_eq!(notice.subject, EXISTS_SUBJECT);
    assert!(!notice.text.contains("token="), "{}", notice.text);
    assert!(!notice.html.contains("token="), "{}", notice.html);
    assert!(login(&api, "owner@example.com", "attacker password 2")
        .await
        .is_err());
    let session = login(&api, "owner@example.com", "owner password 1").await?;
    assert_eq!(api.current_identity(&session).await?, owner_id);

    let token = emailed_token(&api, "fresh@example.com", 1).await?;
    assert_eq!(subjects(&api, "fresh@example.com"), [SIGN_UP_SUBJECT]);
    assert!(login(&api, "fresh@example.com", "fresh password 3")
        .await
        .is_err());
    open_sign_up_link(&api, &token, &fresh_secret).await?;
    let session = login(&api, "fresh@example.com", "fresh password 3").await?;
    assert_ne!(api.current_identity(&session).await?, owner_id);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn unopened_sign_up_does_not_hold_the_address() -> TestResult {
    let api = Api::start().await?;
    let email = "victim@example.com";
    let squat = start_sign_up(&api, email, "squatter password 1").await?;
    let squatter_secret = accepted_secret(&squat)?;
    let squatter_token = emailed_token(&api, email, 1).await?;

    // The owner gets a sign-up link of their own, not an account notice.
    end_sign_up_cooldown(&api, email).await?;
    let owner = sign_up(&api, email, "owner password 2").await?;
    assert_eq!(subjects(&api, email), [SIGN_UP_SUBJECT, SIGN_UP_SUBJECT]);
    let owner_id = field(&owner, "identity_id")?.to_string();

    let body = json!({ "token": squatter_token, "pending_sign_up_secret": squatter_secret });
    let (code, answer) = api.post("/v1/auth/email/verify", &body, None).await;
    assert!(
        [StatusCode::CONFLICT, StatusCode::BAD_REQUEST].contains(&code),
        "{code}: {answer}"
    );
    assert!(login(&api, email, "squatter password 1").await.is_err());
    let session = login(&api, email, "owner password 2").await?;
    assert_eq!(api.current_identity(&session).await?, owner_id);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn racing_links_for_one_address_have_one_winner() -> TestResult {
    let api = Arc::new(Api::start().await?);
    let email = "race@example.com";
    let mut links = Vec::new();
    for i in 0..5 {
        let password = format!("racer password {i}");
        let secret = accepted_secret(&start_sign_up(&api, email, &password).await?)?;
        links.push((emailed_token(&api, email, i + 1).await?, secret, password));
        end_sign_up_cooldown(&api, email).await?;
    }
    let mut tasks = tokio::task::JoinSet::new();
    for (token, secret, password) in links {
        let api = Arc::clone(&api);
        tasks.spawn(async move {
            let body = json!({ "token": token, "pending_sign_up_secret": secret });
            let (code, _) = api.post("/v1/auth/email/verify", &body, None).await;
            (code, password)
        });
    }
    let (mut winners, mut conflicts) = (Vec::new(), 0);
    while let Some(joined) = tasks.join_next().await {
        match joined? {
            (StatusCode::OK, password) => winners.push(password),
            (StatusCode::CONFLICT, _) => conflicts += 1,
            (code, _) => return Err(format!("unexpected verify status {code}").into()),
        }
    }
    assert_eq!((winners.len(), conflicts), (1, 4));
    login(&api, email, &winners[0]).await?;
    Ok(())
}
