//! Epic Games sign-up, sign-in and linking against a mock provider that
//! mimics Epic's token and account endpoints.

use super::oauth_mock_provider::{MockProvider, RecordedRequest};
use super::oauth_test_support::{test_service_with_epic, TestService};
use super::CF_OAUTH_LINKS;
use crate::oauth::{OAuthLink, OAuthProvider};
use crate::types::{OAuthCompleteRequest, OAuthInitiateResponse};
use base64::Engine;
use uuid::Uuid;
use zid_storage::Storage;

const IP: &str = "203.0.113.7";
const UA: &str = "test-agent";

fn callback(provider: OAuthProvider, started: &OAuthInitiateResponse) -> OAuthCompleteRequest {
    OAuthCompleteRequest {
        provider,
        code: "epic-auth-code".to_string(),
        state: started.state.clone(),
        code_verifier: started.code_verifier.clone(),
    }
}

fn query_param(url: &str, name: &str) -> Option<String> {
    url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// Sign up (or in) with `provider` as `user`; returns the identity.
async fn sign_in(
    service: &TestService,
    mock: &MockProvider,
    provider: OAuthProvider,
    user: &str,
) -> Uuid {
    mock.set_user(user);
    let started = service.oauth_initiate_login(provider).await.unwrap();
    service
        .authenticate_oauth(callback(provider, &started), IP.into(), UA.into())
        .await
        .unwrap_or_else(|e| panic!("{provider:?} sign-in as {user} failed: {e:?}"))
        .identity_id
}

fn form_field(request: &RecordedRequest, name: &str) -> Option<String> {
    request
        .form()
        .into_iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

/// Epic's token request: Basic client auth and the authorization code grant.
fn assert_epic_token_request(request: &RecordedRequest) {
    let basic = request.header("authorization").unwrap();
    let encoded = basic
        .strip_prefix("Basic ")
        .expect("HTTP Basic client auth");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .unwrap();
    assert_eq!(decoded, b"epic-client:test-secret");
    assert_eq!(
        form_field(request, "grant_type").as_deref(),
        Some("authorization_code")
    );
    assert_eq!(
        form_field(request, "code").as_deref(),
        Some("epic-auth-code")
    );
    assert!(form_field(request, "client_secret").is_none());
}

#[tokio::test]
async fn epic_sign_up_then_sign_in_sends_what_epic_requires() {
    let mock = MockProvider::start().await;
    let service = test_service_with_epic(&mock);
    mock.set_user("epic-alice");

    let started = service
        .oauth_initiate_login(OAuthProvider::EpicGames)
        .await
        .unwrap();
    let auth_url = &started.auth_url;
    assert!(auth_url.starts_with(&format!("{}/epic_games/authorize", mock.base_url)));
    assert_eq!(
        query_param(auth_url, "client_id").as_deref(),
        Some("epic-client")
    );
    assert_eq!(
        query_param(auth_url, "response_type").as_deref(),
        Some("code")
    );
    assert_eq!(
        query_param(auth_url, "scope").as_deref(),
        Some("basic_profile")
    );

    let first = service
        .authenticate_oauth(
            callback(OAuthProvider::EpicGames, &started),
            IP.into(),
            UA.into(),
        )
        .await
        .expect("first Epic sign-in creates the identity");

    assert_epic_token_request(&mock.token_requests().pop().unwrap());
    let account = mock.requests_to("/epic_games/userinfo").pop().unwrap();
    assert_eq!(account.query_values("accountId"), ["epic-alice"]);
    assert_eq!(
        account.header("authorization"),
        Some("Bearer eg1~access-for-epic-alice")
    );

    let link: OAuthLink = service
        .storage
        .get(CF_OAUTH_LINKS, &"epic_games:epic-alice".to_string())
        .await
        .unwrap()
        .expect("sign-up stores the link under Epic's account ID");
    assert_eq!(link.identity_id, first.identity_id);
    assert_eq!(link.display_name.as_deref(), Some("Epic epic-alice"));

    let again = sign_in(&service, &mock, OAuthProvider::EpicGames, "epic-alice").await;
    assert_eq!(
        again, first.identity_id,
        "second sign-in opens the same identity"
    );
    let other = sign_in(&service, &mock, OAuthProvider::EpicGames, "epic-bob").await;
    assert_ne!(
        other, first.identity_id,
        "another Epic account is another identity"
    );
}

#[tokio::test]
async fn epic_link_attaches_the_account_to_the_identity_that_started_it() {
    let mock = MockProvider::start().await;
    let service = test_service_with_epic(&mock);
    let identity = sign_in(&service, &mock, OAuthProvider::X, "x-main").await;

    let link = service
        .oauth_initiate(identity, OAuthProvider::EpicGames)
        .await
        .unwrap();
    mock.set_user("epic-linked");
    service
        .oauth_complete(identity, callback(OAuthProvider::EpicGames, &link))
        .await
        .expect("Epic link succeeds for the identity that started it");

    let account = mock.requests_to("/epic_games/userinfo").pop().unwrap();
    assert_eq!(account.query_values("accountId"), ["epic-linked"]);
    assert_eq!(
        sign_in(&service, &mock, OAuthProvider::EpicGames, "epic-linked").await,
        identity
    );
}
