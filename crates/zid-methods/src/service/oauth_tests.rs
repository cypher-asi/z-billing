//! OAuth sign-in, sign-up and link tests, one per attack path.

use super::oauth_mock_provider::MockProvider;
use super::oauth_test_support::{test_service, TestService};
use crate::errors::AuthMethodsError;
use crate::oauth::{s256_challenge, OAuthProvider, OAuthState};
use crate::types::{OAuthCompleteRequest, OAuthInitiateResponse};
use uuid::Uuid;
use zid_storage::Storage;

use super::CF_OAUTH_STATES;

const IP: &str = "203.0.113.7";
const UA: &str = "test-agent";

fn callback(provider: OAuthProvider, started: &OAuthInitiateResponse) -> OAuthCompleteRequest {
    OAuthCompleteRequest {
        provider,
        code: "auth-code".to_string(),
        state: started.state.clone(),
        code_verifier: started.code_verifier.clone(),
    }
}

/// Query parameter `name` of `url`.
fn query_param(url: &str, name: &str) -> Option<String> {
    url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// Sign up (or in) with X as `user`; returns the identity.
async fn sign_in_with_x(service: &TestService, mock: &MockProvider, user: &str) -> Uuid {
    mock.set_user(user);
    let started = service
        .oauth_initiate_login(OAuthProvider::X)
        .await
        .unwrap();
    let request = callback(OAuthProvider::X, &started);
    let result = service
        .authenticate_oauth(request, IP.into(), UA.into())
        .await
        .unwrap();
    result.identity_id
}

fn assert_state_invalid<T: std::fmt::Debug>(result: Result<T, AuthMethodsError>) {
    match result {
        Err(AuthMethodsError::OAuthStateInvalid) => {}
        other => panic!("expected OAuthStateInvalid, got {other:?}"),
    }
}

#[tokio::test]
async fn x_sign_up_then_sign_in_with_pkce_and_basic_auth() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    mock.set_user("x-alice");

    let started = service
        .oauth_initiate_login(OAuthProvider::X)
        .await
        .unwrap();
    let challenge = query_param(&started.auth_url, "code_challenge").unwrap();
    assert_eq!(
        query_param(&started.auth_url, "code_challenge_method").as_deref(),
        Some("S256")
    );
    assert_eq!(challenge, s256_challenge(&started.code_verifier));
    assert!(!started.auth_url.contains(&started.code_verifier));

    let first = service
        .authenticate_oauth(callback(OAuthProvider::X, &started), IP.into(), UA.into())
        .await
        .expect("first X sign-in creates the identity");

    let token = mock.token_requests().pop().unwrap();
    let form: Vec<(String, String)> = url::form_urlencoded::parse(token.body.as_bytes())
        .into_owned()
        .collect();
    let verifier = form.iter().find(|(k, _)| k == "code_verifier").unwrap();
    assert_eq!(s256_challenge(&verifier.1), challenge);
    assert!(token.header("authorization").unwrap().starts_with("Basic "));
    assert!(!form.iter().any(|(k, _)| k == "client_secret"));

    let again = sign_in_with_x(&service, &mock, "x-alice").await;
    assert_eq!(
        again, first.identity_id,
        "second sign-in opens the same identity"
    );
}

#[tokio::test]
async fn sign_in_rejects_a_link_state() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    let attacker = sign_in_with_x(&service, &mock, "x-attacker").await;

    let link = service
        .oauth_initiate(attacker, OAuthProvider::X)
        .await
        .unwrap();
    mock.set_user("x-victim");
    let before = mock.token_requests().len();
    let result = service
        .authenticate_oauth(callback(OAuthProvider::X, &link), IP.into(), UA.into())
        .await;

    assert_state_invalid(result);
    assert_eq!(mock.token_requests().len(), before, "code never exchanged");
    let victim = sign_in_with_x(&service, &mock, "x-victim").await;
    assert_ne!(
        victim, attacker,
        "victim's account was not linked to the attacker"
    );
}

#[tokio::test]
async fn link_rejects_a_sign_in_state() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    let identity = sign_in_with_x(&service, &mock, "x-owner").await;

    let sign_in = service
        .oauth_initiate_login(OAuthProvider::X)
        .await
        .unwrap();
    let result = service
        .oauth_complete(identity, callback(OAuthProvider::X, &sign_in))
        .await;

    assert_state_invalid(result);
}

#[tokio::test]
async fn link_rejects_a_state_started_by_another_identity() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    let starter = sign_in_with_x(&service, &mock, "x-starter").await;
    let other = sign_in_with_x(&service, &mock, "x-other").await;

    let link = service
        .oauth_initiate(starter, OAuthProvider::X)
        .await
        .unwrap();
    let result = service
        .oauth_complete(other, callback(OAuthProvider::X, &link))
        .await;

    assert_state_invalid(result);
}

#[tokio::test]
async fn callback_requires_the_flows_pkce_verifier() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    let other_flow = service
        .oauth_initiate_login(OAuthProvider::X)
        .await
        .unwrap();

    for verifier in [String::new(), other_flow.code_verifier.clone()] {
        let started = service
            .oauth_initiate_login(OAuthProvider::X)
            .await
            .unwrap();
        let mut request = callback(OAuthProvider::X, &started);
        request.code_verifier = verifier;
        let result = service
            .authenticate_oauth(request, IP.into(), UA.into())
            .await;
        assert_state_invalid(result);
    }
    assert!(
        mock.token_requests().is_empty(),
        "leaked codes are never exchanged"
    );
}

#[tokio::test]
async fn state_is_single_use_even_when_raced() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    mock.set_user("x-racer");

    let started = service
        .oauth_initiate_login(OAuthProvider::X)
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        service.authenticate_oauth(callback(OAuthProvider::X, &started), IP.into(), UA.into()),
        service.authenticate_oauth(callback(OAuthProvider::X, &started), IP.into(), UA.into()),
    );
    assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);

    let replay = service
        .authenticate_oauth(callback(OAuthProvider::X, &started), IP.into(), UA.into())
        .await;
    assert_state_invalid(replay);
}

#[tokio::test]
async fn expired_state_is_rejected() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    let started = service
        .oauth_initiate_login(OAuthProvider::X)
        .await
        .unwrap();

    let mut stored: OAuthState = service
        .storage
        .get(CF_OAUTH_STATES, &started.state)
        .await
        .unwrap()
        .unwrap();
    stored.expires_at = 1;
    service
        .storage
        .put(CF_OAUTH_STATES, &started.state, &stored)
        .await
        .unwrap();

    let result = service
        .authenticate_oauth(callback(OAuthProvider::X, &started), IP.into(), UA.into())
        .await;
    assert_state_invalid(result);
}

#[tokio::test]
async fn state_for_one_provider_is_rejected_by_another() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    let started = service
        .oauth_initiate_login(OAuthProvider::X)
        .await
        .unwrap();

    let result = service
        .authenticate_oauth(
            callback(OAuthProvider::Google, &started),
            IP.into(),
            UA.into(),
        )
        .await;
    assert_state_invalid(result);
}

#[tokio::test]
async fn link_refuses_an_account_owned_by_another_identity() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    let owner = sign_in_with_x(&service, &mock, "x-shared").await;
    let other = sign_in_with_x(&service, &mock, "x-other").await;

    let link = service
        .oauth_initiate(other, OAuthProvider::X)
        .await
        .unwrap();
    mock.set_user("x-shared");
    let result = service
        .oauth_complete(other, callback(OAuthProvider::X, &link))
        .await;

    assert!(matches!(
        result,
        Err(AuthMethodsError::OAuthAccountLinkedElsewhere)
    ));
    assert_eq!(sign_in_with_x(&service, &mock, "x-shared").await, owner);
}

#[tokio::test]
async fn link_refuses_a_second_account_of_the_same_provider() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    let identity = sign_in_with_x(&service, &mock, "x-main").await;

    let link = service
        .oauth_initiate(identity, OAuthProvider::X)
        .await
        .unwrap();
    mock.set_user("x-second");
    let result = service
        .oauth_complete(identity, callback(OAuthProvider::X, &link))
        .await;

    assert!(matches!(
        result,
        Err(AuthMethodsError::OAuthProviderAlreadyLinked)
    ));
    assert_eq!(sign_in_with_x(&service, &mock, "x-main").await, identity);
    assert_ne!(
        sign_in_with_x(&service, &mock, "x-second").await,
        identity,
        "the refused account opens its own identity, not a hidden link"
    );
}

#[tokio::test]
async fn unconfigured_provider_is_reported_as_not_configured() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    let identity = sign_in_with_x(&service, &mock, "x-someone").await;

    let login = service.oauth_initiate_login(OAuthProvider::EpicGames).await;
    let link = service
        .oauth_initiate(identity, OAuthProvider::EpicGames)
        .await;

    for result in [login, link] {
        assert!(
            matches!(result, Err(AuthMethodsError::OAuthProviderNotConfigured(ref p)) if p == "epic_games"),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn blank_provider_credentials_count_as_not_configured() {
    let mock = MockProvider::start().await;
    let mut service = test_service(&mock);
    if let Some(google) = service.oauth_configs.google.as_mut() {
        google.client_secret = "  ".to_string();
    }

    let result = service.oauth_initiate_login(OAuthProvider::Google).await;
    assert!(matches!(
        result,
        Err(AuthMethodsError::OAuthProviderNotConfigured(_))
    ));
}

/// The layout `OAuthState` had before purpose and PKCE were added.
#[derive(serde::Serialize)]
struct LegacyOAuthState {
    state: String,
    nonce: String,
    identity_id: Option<Uuid>,
    provider: OAuthProvider,
    created_at: u64,
    expires_at: u64,
    used: bool,
}

async fn put_legacy_state(service: &TestService, state: &str, created_at: u64) {
    let legacy = LegacyOAuthState {
        state: state.to_string(),
        nonce: "n".to_string(),
        identity_id: Some(Uuid::new_v4()),
        provider: OAuthProvider::X,
        created_at,
        expires_at: created_at + 600,
        used: false,
    };
    service
        .storage
        .put(CF_OAUTH_STATES, &legacy.state, &legacy)
        .await
        .unwrap();
}

#[tokio::test]
async fn cleanup_removes_expired_states_in_old_and_new_layouts() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    let storage = &service.storage;
    put_legacy_state(&service, "legacy-expired", 1).await;
    let started = service
        .oauth_initiate_login(OAuthProvider::X)
        .await
        .unwrap();
    let mut current: OAuthState = storage
        .get(CF_OAUTH_STATES, &started.state)
        .await
        .unwrap()
        .unwrap();
    current.created_at = 1;
    storage
        .put(CF_OAUTH_STATES, &started.state, &current)
        .await
        .unwrap();
    let fresh = service
        .oauth_initiate_login(OAuthProvider::X)
        .await
        .unwrap();

    let stats = service.cleanup_expired_data().await.unwrap();

    assert_eq!(stats.oauth_states_removed, 2);
    assert!(storage.exists(CF_OAUTH_STATES, &fresh.state).await.unwrap());
}

#[tokio::test]
async fn state_written_before_pkce_cannot_be_completed() {
    let mock = MockProvider::start().await;
    let service = test_service(&mock);
    put_legacy_state(&service, "legacy-live", zid_crypto::current_timestamp()).await;
    let fresh = service
        .oauth_initiate_login(OAuthProvider::X)
        .await
        .unwrap();

    let request = OAuthCompleteRequest {
        state: "legacy-live".to_string(),
        ..callback(OAuthProvider::X, &fresh)
    };
    let result = service
        .authenticate_oauth(request, IP.into(), UA.into())
        .await;

    assert_state_invalid(result);
}
