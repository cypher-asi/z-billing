//! Access limit on GET /v1/identity/:id, over HTTP on Postgres: a caller
//! reads only its own identity; another identity's id answers exactly like
//! an unknown id.

#[path = "../common/email_api.rs"]
mod email_api;

use email_api::*;
use reqwest::StatusCode;
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
async fn identity_lookup_is_limited_to_the_callers_own_identity() -> TestResult {
    let api = Api::start().await?;
    let alice = sign_up(&api, "alice.lookup@example.com", "alice password 1").await?;
    let alice_token = field(&alice, "access_token")?;
    let alice_id = api.current_identity(alice_token).await?;
    let (bob_id, bob_token) = create_self_custody_identity(&api).await?;

    let (code, own) = api
        .get(&format!("/v1/identity/{alice_id}"), Some(alice_token))
        .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(field(&own, "identity_id")?, alice_id);
    let (code, own) = api
        .get(&format!("/v1/identity/{bob_id}"), Some(&bob_token))
        .await;
    assert_eq!(
        (code, field(&own, "identity_id")?),
        (StatusCode::OK, bob_id.as_str())
    );

    let (other_code, other) = api
        .get(&format!("/v1/identity/{bob_id}"), Some(alice_token))
        .await;
    assert_eq!(other_code, StatusCode::NOT_FOUND);
    assert!(other.get("identity_signing_public_key").is_none());

    let unknown_id = Uuid::new_v4();
    let (unknown_code, unknown) = api
        .get(&format!("/v1/identity/{unknown_id}"), Some(alice_token))
        .await;
    assert_eq!(unknown_code, StatusCode::NOT_FOUND);
    assert_eq!(
        other["error"]["code"], unknown["error"]["code"],
        "another identity and an unknown id must look the same"
    );
    let other_message = other["error"]["message"].as_str().unwrap_or_default();
    let unknown_message = unknown["error"]["message"].as_str().unwrap_or_default();
    assert_eq!(
        other_message.replace(&bob_id, "<id>"),
        unknown_message.replace(&unknown_id.to_string(), "<id>")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn identity_lookup_needs_a_session() -> TestResult {
    let api = Api::start().await?;
    let (bob_id, _) = create_self_custody_identity(&api).await?;
    let (code, _) = api.get(&format!("/v1/identity/{bob_id}"), None).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    Ok(())
}
