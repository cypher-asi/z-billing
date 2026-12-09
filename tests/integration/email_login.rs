//! Email sign-up and login over HTTP, end to end, on Postgres.
//!
//! The stored password file must be readable at login: an earlier build
//! stored it as JSON and every login after sign-up returned 500.

#[path = "../common/email_api.rs"]
mod email_api;

use email_api::*;
use opaque_ke::ClientLoginFinishParameters;
use reqwest::StatusCode;

const PASSWORD: &str = "correct horse battery staple 42";

#[tokio::test(flavor = "multi_thread")]
async fn email_sign_up_then_login_and_wrong_password() -> TestResult {
    let api = Api::start().await?;
    let email = "Signup.Then.Login@Example.com";
    let created = sign_up(&api, email, PASSWORD).await?;
    let identity_id = field(&created, "identity_id")?;

    let token = login(&api, email, PASSWORD).await?;
    assert_eq!(api.current_identity(&token).await?, identity_id);

    // Wrong password: the client cannot finish, so the user never gets a
    // session, and the server rejects a finalization not bound to this login.
    let (client, response, state_id) = login_init(&api, email, "not the password").await?;
    let finished = client.finish(
        &mut rand::rngs::OsRng,
        b"not the password",
        response,
        ClientLoginFinishParameters::default(),
    );
    assert!(finished.is_err(), "wrong password must not finish");
    let (_, _, other_state) = login_init(&api, email, PASSWORD).await?;
    let (client, response, _) = login_init(&api, email, PASSWORD).await?;
    let foreign = client.finish(
        &mut rand::rngs::OsRng,
        PASSWORD.as_bytes(),
        response,
        ClientLoginFinishParameters::default(),
    )?;
    let (status, _) = login_finish(&api, &other_state, &foreign.message.serialize()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = login_finish(&api, &state_id, &foreign.message.serialize()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn email_login_into_self_custody_identity() -> TestResult {
    let (api, captured) = Api::start_capturing().await?;
    let (identity_id, token) = create_self_custody_identity(&api).await?;
    let email = "self.custody@example.com";
    let prefix = "/v1/credentials/email/register";
    register(&api, prefix, email, PASSWORD, Some(&token)).await?;

    // The address works once the emailed link is opened.
    assert!(login(&api, email, PASSWORD).await.is_err());
    let sent = captured
        .wait_for(email, 1, std::time::Duration::from_secs(10))
        .await;
    let link = serde_json::json!({ "token": link_token(&sent[0].text)? });
    api.ok("/v1/auth/email/verify", &link, None).await?;

    let email_token = login(&api, email, PASSWORD).await?;
    assert_eq!(api.current_identity(&email_token).await?, identity_id);
    Ok(())
}
