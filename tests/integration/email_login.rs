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
    password_cannot_borrow_a_device(&api, email, &email_token).await
}

/// H1 regression: with only the password, naming a real device's
/// `machine_id` (listed by `GET /v1/machines`) must not put the session on
/// that device or give it the device's capabilities.
async fn password_cannot_borrow_a_device(api: &Api, email: &str, token: &str) -> TestResult {
    let (status, machines) = api.get("/v1/machines", Some(token)).await;
    assert_eq!(status, StatusCode::OK, "{machines}");
    let device = machines["machines"]
        .as_array()
        .and_then(|all| all.iter().find(|m| m["device_name"] == "Test Device"))
        .ok_or("device not listed")?;
    let device_id = field(device, "machine_id")?.to_string();

    let (client, response, state_id) = login_init(api, email, PASSWORD).await?;
    let finish = client.finish(
        &mut rand::rngs::OsRng,
        PASSWORD.as_bytes(),
        response,
        ClientLoginFinishParameters::default(),
    )?;
    let body = serde_json::json!({
        "login_state_id": state_id,
        "credential_finalization": b64(&finish.message.serialize()),
        "machine_id": device_id,
    });
    let session = api.ok("/v1/auth/login/email/finish", &body, None).await?;
    assert_ne!(field(&session, "machine_id")?, device_id);

    let access_token = field(&session, "access_token")?;
    let request = serde_json::json!({ "token": access_token });
    let claims = api
        .ok("/v1/auth/introspect", &request, Some(access_token))
        .await?;
    assert_ne!(field(&claims, "machine_id")?, device_id);
    assert_eq!(claims["capabilities"], serde_json::json!(["AUTHENTICATE"]));
    Ok(())
}

/// Introspection checks ownership whether or not the token is active
/// (REV94 low finding 5): another identity's live token is refused, and its
/// revoked token is answered like an unreadable one, with no details.
#[tokio::test(flavor = "multi_thread")]
async fn introspection_never_shows_another_identitys_token() -> TestResult {
    let api = Api::start().await?;
    let asker = sign_up(&api, "asker@example.com", PASSWORD).await?;
    let owner = sign_up(&api, "owner@example.com", PASSWORD).await?;
    let asker_token = field(&asker, "access_token")?;
    let owner_token = field(&owner, "access_token")?;
    let request = serde_json::json!({ "token": owner_token });

    let (status, _) = api
        .post("/v1/auth/introspect", &request, Some(asker_token))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = api
        .post(
            "/v1/session/revoke-all",
            &serde_json::json!({}),
            Some(owner_token),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let revoked = api
        .ok("/v1/auth/introspect", &request, Some(asker_token))
        .await?;
    assert_eq!(revoked["active"], false);
    for detail in ["identity_id", "machine_id", "capabilities", "exp"] {
        assert!(revoked[detail].is_null(), "{detail}: {revoked}");
    }
    Ok(())
}
