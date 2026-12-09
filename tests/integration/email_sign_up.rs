//! Email sign-up over HTTP on Postgres: the finish answer is the same for
//! every address, the identity exists only once the emailed link is opened,
//! and an unopened sign-up holds nothing.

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

fn accepted() -> (StatusCode, Value) {
    (StatusCode::ACCEPTED, json!({ "status": "accepted" }))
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
    assert_eq!(answer, accepted());
    assert!(login(&api, email, "first password 1").await.is_err());

    let token = emailed_token(&api, email, 1).await?;
    assert_eq!(token.len(), 64, "256-bit token");
    assert_eq!(subjects(&api, email), [SIGN_UP_SUBJECT]);
    let body = json!({ "token": token });
    let verified = api.ok("/v1/auth/email/verify", &body, None).await?;
    assert_eq!(
        verified,
        json!({ "status": "verified", "email": "verify.me@example.com" })
    );
    let session = login(&api, email, "first password 1").await?;
    let (_, status) = api.get("/v1/auth/email/status", Some(&session)).await;
    assert_eq!(status["email_verified"], json!(true));

    let (code, again) = api.post("/v1/auth/email/verify", &body, None).await;
    assert_eq!(
        (code, error_code(&again)),
        (StatusCode::BAD_REQUEST, "INVALID_TOKEN")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn taken_and_free_addresses_get_the_same_answer() -> TestResult {
    let api = Api::start().await?;
    let owner = sign_up(&api, "owner@example.com", "owner password 1").await?;
    let owner_id = field(&owner, "identity_id")?.to_string();

    let taken = start_sign_up(&api, "owner@example.com", "attacker password 2").await?;
    let fresh = start_sign_up(&api, "fresh@example.com", "fresh password 3").await?;
    assert_eq!(taken, accepted());
    assert_eq!(taken, fresh, "same status and body");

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
    api.ok("/v1/auth/email/verify", &json!({ "token": token }), None)
        .await?;
    let session = login(&api, "fresh@example.com", "fresh password 3").await?;
    assert_ne!(api.current_identity(&session).await?, owner_id);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn unopened_sign_up_does_not_hold_the_address() -> TestResult {
    let api = Api::start().await?;
    let email = "victim@example.com";
    let squat = start_sign_up(&api, email, "squatter password 1").await?;
    assert_eq!(squat, accepted());
    let squatter_token = emailed_token(&api, email, 1).await?;

    // The owner gets a sign-up link of their own, not an account notice.
    let owner = sign_up(&api, email, "owner password 2").await?;
    assert_eq!(subjects(&api, email), [SIGN_UP_SUBJECT, SIGN_UP_SUBJECT]);
    let owner_id = field(&owner, "identity_id")?.to_string();

    let body = json!({ "token": squatter_token });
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
        assert_eq!(start_sign_up(&api, email, &password).await?, accepted());
        links.push((emailed_token(&api, email, i + 1).await?, password));
    }
    let mut tasks = tokio::task::JoinSet::new();
    for (token, password) in links {
        let api = Arc::clone(&api);
        tasks.spawn(async move {
            let body = json!({ "token": token });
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
