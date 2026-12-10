//! Each sign-in method records how and when it was verified; methods
//! verified before that was recorded list with an unknown time.

use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_storage::column_families::CF_SIGN_IN_VERIFICATIONS;
use zid_storage::Storage;

use super::credentials_tests::profile;
use super::email_account_tests::attach;
use super::email_test_support::{
    finish_registration, finish_reset, memory_service, sign_up_request, start_registration,
    verified_sign_up, Service,
};
use super::oauth_mock_provider::MockProvider;
use super::oauth_test_support::{test_service_with_epic, TestService};
use super::verification::verification_key;
use crate::credentials::{CredentialInfo, CredentialRef, MethodVerification, VerificationMethod};
use crate::oauth::OAuthProvider;
use crate::types::{OAuthCompleteRequest, OAuthInitiateResponse, WalletType};
use crate::wallet_auth::VerifiedWallet;

const EVM: &str = "0x00000000000000000000000000000000000000bb";
const IP: &str = "203.0.113.7";

/// The listed method `reference` of `identity_id`.
async fn listed<I, P, S>(
    service: &super::AuthMethodsService<I, P, S>,
    identity_id: Uuid,
    reference: &CredentialRef,
) -> CredentialInfo
where
    I: zid_identity_core::IdentityCore,
    P: zid_policy::PolicyEngine,
    S: Storage,
{
    let methods = service.list_sign_in_methods(identity_id).await.unwrap();
    methods
        .into_iter()
        .find(|m| m.reference() == *reference)
        .unwrap_or_else(|| panic!("{reference:?} not listed"))
}

/// `method` is verified by `how` at a recorded time from `since` to now.
fn assert_recorded(method: &CredentialInfo, how: VerificationMethod, since: u64) {
    assert!(method.verified, "{method:?}");
    assert_eq!(method.verified_by, Some(how), "{method:?}");
    let at = method.verified_at.expect("verification time recorded");
    assert!(since <= at && at <= current_timestamp(), "{method:?}");
}

/// `method` is verified by `how` at an unknown time (an earlier release).
fn assert_unknown_time(method: &CredentialInfo, how: VerificationMethod) {
    assert!(method.verified, "{method:?}");
    assert_eq!(method.verified_by, Some(how), "{method:?}");
    assert_eq!(method.verified_at, None, "{method:?}");
}

/// Store a wallet whose signature was checked, as linking does.
async fn link_wallet(service: &Service, identity_id: Uuid) {
    let wallet = VerifiedWallet {
        wallet_type: WalletType::Ethereum,
        address: EVM.to_string(),
        chain_id: "1".to_string(),
    };
    service
        .store_wallet_credential(identity_id, &wallet)
        .await
        .unwrap();
}

/// Delete the row of `method`, leaving it as an earlier release stored it.
async fn forget_verification(service: &Service, identity_id: Uuid, method: &CredentialRef) {
    let key = verification_key(identity_id, method);
    service
        .storage
        .delete(CF_SIGN_IN_VERIFICATIONS, &key)
        .await
        .unwrap();
}

async fn stored_row(
    service: &Service,
    identity_id: Uuid,
    method: &CredentialRef,
) -> Option<MethodVerification> {
    service.verification_of(identity_id, method).await.unwrap()
}

/// A legacy email account whose address was never verified.
async fn unverified_identity(service: &Service, email: &str) -> Uuid {
    let request = sign_up_request(service, email, "legacy password 1")
        .await
        .unwrap();
    let created = service
        .create_unverified_email_identity(request)
        .await
        .unwrap();
    created.identity_id
}

/// Reset the password of `email` through its emailed link.
async fn reset_password(service: &Service, email: &str) {
    let token = service
        .request_password_reset(email)
        .await
        .unwrap()
        .unwrap();
    let start = start_registration("reset password 2");
    let request = start.message.serialize().to_vec();
    let response = service
        .password_reset_init(&token.token, &request)
        .await
        .unwrap();
    let upload = finish_registration(start, "reset password 2", &response);
    finish_reset(service, &token.token, &upload).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn email_sign_up_and_added_address_record_the_email_link() {
    let (service, _) = memory_service();
    let since = current_timestamp();
    let id = verified_sign_up(&service, "first@example.com", "first password 1").await;
    let token = attach(&service, id, "second@example.com").await.unwrap();
    service.verify_email(&token.token, None).await.unwrap();

    for address in ["first@example.com", "second@example.com"] {
        let method = listed(&service, id, &CredentialRef::email(address)).await;
        assert_recorded(&method, VerificationMethod::EmailLink, since);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn linked_wallet_records_the_wallet_signature() {
    let (service, _) = memory_service();
    let id = verified_sign_up(&service, "w@example.com", "wallet password 1").await;
    let since = current_timestamp();
    link_wallet(&service, id).await;
    let method = listed(&service, id, &CredentialRef::wallet(EVM)).await;
    assert_recorded(&method, VerificationMethod::WalletSignature, since);
    assert_eq!(method.verified_by.and_then(|how| how.provider()), None);
}

fn callback(provider: OAuthProvider, started: &OAuthInitiateResponse) -> OAuthCompleteRequest {
    OAuthCompleteRequest {
        provider,
        code: "auth-code".to_string(),
        state: started.state.clone(),
        code_verifier: started.code_verifier.clone(),
    }
}

/// Sign up with X through the provider callback; returns the identity.
async fn x_sign_up(service: &TestService, mock: &MockProvider) -> Uuid {
    mock.set_user("x-verified");
    let started = service
        .oauth_initiate_login(OAuthProvider::X)
        .await
        .unwrap();
    let request = callback(OAuthProvider::X, &started);
    let result = service
        .authenticate_oauth(request, IP.into(), "test-agent".into())
        .await
        .unwrap();
    result.identity_id
}

#[tokio::test(flavor = "multi_thread")]
async fn oauth_sign_up_and_link_callbacks_record_the_provider() {
    let mock = MockProvider::start().await;
    let service = test_service_with_epic(&mock);
    let since = current_timestamp();
    let id = x_sign_up(&service, &mock).await;
    let started = service
        .oauth_initiate(id, OAuthProvider::EpicGames)
        .await
        .unwrap();
    mock.set_user("epic-verified");
    let request = callback(OAuthProvider::EpicGames, &started);
    service.oauth_complete(id, request).await.unwrap();

    for provider in [OAuthProvider::X, OAuthProvider::EpicGames] {
        let method = listed(&service, id, &CredentialRef::oauth(provider)).await;
        assert_recorded(&method, VerificationMethod::OAuth(provider), since);
        assert_eq!(method.verified_by.unwrap().provider(), Some(provider));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn methods_verified_by_an_earlier_release_have_an_unknown_time() {
    let (service, _) = memory_service();
    let id = verified_sign_up(&service, "old@example.com", "old password 1").await;
    link_wallet(&service, id).await;
    service
        .link_oauth_account(id, OAuthProvider::Google, profile("g-old"))
        .await
        .unwrap();
    let email = CredentialRef::email("old@example.com");
    let wallet = CredentialRef::wallet(EVM);
    let google = CredentialRef::oauth(OAuthProvider::Google);
    for method in [&email, &wallet, &google] {
        forget_verification(&service, id, method).await;
    }

    let email = listed(&service, id, &email).await;
    assert_unknown_time(&email, VerificationMethod::EmailLink);
    let wallet = listed(&service, id, &wallet).await;
    assert_unknown_time(&wallet, VerificationMethod::WalletSignature);
    let google = listed(&service, id, &google).await;
    assert_unknown_time(&google, VerificationMethod::OAuth(OAuthProvider::Google));
}

#[tokio::test(flavor = "multi_thread")]
async fn legacy_unverified_address_records_its_link_once_opened() {
    let (service, _) = memory_service();
    let id = unverified_identity(&service, "late@example.com").await;
    let email = CredentialRef::email("late@example.com");
    let method = listed(&service, id, &email).await;
    assert!(!method.verified);
    assert_eq!((method.verified_at, method.verified_by), (None, None));

    let since = current_timestamp();
    let token = service
        .start_email_verification(id, "late@example.com")
        .await
        .unwrap()
        .unwrap();
    service.verify_email(&token.token, None).await.unwrap();
    let method = listed(&service, id, &email).await;
    assert_recorded(&method, VerificationMethod::EmailLink, since);
}

#[tokio::test(flavor = "multi_thread")]
async fn password_reset_records_only_a_first_verification() {
    let (service, _) = memory_service();
    let id = unverified_identity(&service, "reset@example.com").await;
    let since = current_timestamp();
    reset_password(&service, "reset@example.com").await;
    let email = CredentialRef::email("reset@example.com");
    assert_recorded(
        &listed(&service, id, &email).await,
        VerificationMethod::EmailLink,
        since,
    );

    // Verified before times were recorded: a reset does not invent one.
    let old = verified_sign_up(&service, "known@example.com", "known password 1").await;
    let known = CredentialRef::email("known@example.com");
    forget_verification(&service, old, &known).await;
    reset_password(&service, "known@example.com").await;
    let method = listed(&service, old, &known).await;
    assert_unknown_time(&method, VerificationMethod::EmailLink);
}

#[tokio::test(flavor = "multi_thread")]
async fn removal_forgets_the_verification_and_relinking_records_it_again() {
    let (service, _) = memory_service();
    let id = verified_sign_up(&service, "keep@example.com", "keep password 1").await;
    let wallet = CredentialRef::wallet(EVM);
    link_wallet(&service, id).await;
    assert!(stored_row(&service, id, &wallet).await.is_some());

    service.remove_sign_in_method(id, &wallet).await.unwrap();
    assert_eq!(stored_row(&service, id, &wallet).await, None);

    link_wallet(&service, id).await;
    let row = stored_row(&service, id, &wallet).await.unwrap();
    assert_eq!(row.method, VerificationMethod::WalletSignature);
}
