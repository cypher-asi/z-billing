//! Email sign-up: the same answer for every address, the identity created
//! only by the emailed link, and pending sign-ups that expire.

use std::sync::Arc;
use zid_crypto::generate_server_setup;
use zid_storage::column_families::CF_EMAIL_TOKENS;
use zid_storage::{EncryptedStorage, Storage};

use super::email_test_support::*;
use super::CF_AUTH_CREDENTIALS;
use crate::email_token::*;
use crate::errors::AuthMethodsError;
use crate::types::EmailCredential;

async fn credential(storage: &EncryptedStorage, email: &str) -> Option<EmailCredential> {
    storage
        .get(CF_AUTH_CREDENTIALS, &email.to_string())
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn new_and_taken_addresses_both_get_an_email_and_claim_nothing() {
    let (service, storage) = memory_service();
    let owner = verified_sign_up(&service, "taken@example.com", "owner password 1").await;

    let new = start_sign_up(&service, "New@Example.com", "new password 2")
        .await
        .unwrap()
        .unwrap();
    let taken = start_sign_up(&service, "Taken@Example.com", "attacker pw 9")
        .await
        .unwrap()
        .unwrap();

    assert_eq!(
        (new.purpose, new.email.as_str()),
        (EmailTokenPurpose::CompleteSignUp, "new@example.com")
    );
    assert_eq!(
        (taken.purpose, taken.email.as_str()),
        (EmailTokenPurpose::AccountExists, "taken@example.com")
    );
    assert!(credential(&storage, "new@example.com").await.is_none());
    assert_eq!(
        credential(&storage, "taken@example.com")
            .await
            .unwrap()
            .identity_id,
        owner
    );
    assert_eq!(
        login(&service, "new@example.com", "new password 2").await,
        None
    );
    assert_eq!(
        login(&service, "taken@example.com", "owner password 1").await,
        Some(owner)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_link_creates_a_verified_identity_once() {
    let (service, _) = memory_service();
    let link = start_sign_up(&service, "me@example.com", "my password 1")
        .await
        .unwrap()
        .unwrap();
    let verified = service.verify_email(&link.token).await.unwrap();
    assert_eq!(verified.email, "me@example.com");
    let id = verified.identity_id;

    service.ensure_email_verified(id).await.unwrap();
    assert!(
        service
            .email_status(id)
            .await
            .unwrap()
            .unwrap()
            .email_verified
    );
    assert_eq!(
        login(&service, "me@example.com", "my password 1").await,
        Some(id)
    );
    let reused = service.verify_email(&link.token).await;
    assert!(matches!(reused, Err(AuthMethodsError::InvalidEmailToken)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_squatters_pending_sign_up_does_not_block_the_owner() {
    let (service, _) = memory_service();
    // The squatter's link goes to the owner's inbox; they never see it.
    let squatter = start_sign_up(&service, "victim@example.com", "squatter pw 1")
        .await
        .unwrap()
        .unwrap();
    let owner = verified_sign_up(&service, "victim@example.com", "owner password 2").await;

    let late = service.verify_email(&squatter.token).await;
    assert!(matches!(late, Err(AuthMethodsError::EmailUnavailable)));
    assert_eq!(
        login(&service, "victim@example.com", "squatter pw 1").await,
        None
    );
    assert_eq!(
        login(&service, "victim@example.com", "owner password 2").await,
        Some(owner)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unopened_sign_up_expires_and_leaves_the_address_free() {
    let (service, storage) = memory_service();
    let link = start_sign_up(&service, "late@example.com", "late password 1")
        .await
        .unwrap()
        .unwrap();
    let hash = token_hash(&link.token);
    let mut record: EmailToken = storage.get(CF_EMAIL_TOKENS, &hash).await.unwrap().unwrap();
    assert_eq!(record.expires_at, record.created_at + VERIFY_TOKEN_TTL_SECS);
    record.expires_at = zid_crypto::current_timestamp() - 1;
    storage.put(CF_EMAIL_TOKENS, &hash, &record).await.unwrap();

    let expired = service.verify_email(&link.token).await;
    assert!(matches!(expired, Err(AuthMethodsError::InvalidEmailToken)));
    let stats = service.cleanup_expired_data().await.unwrap();
    assert_eq!(stats.email_tokens_removed, 1);
    assert!(!storage.exists(CF_EMAIL_TOKENS, &hash).await.unwrap());
    assert!(credential(&storage, "late@example.com").await.is_none());

    let again = start_sign_up(&service, "late@example.com", "late password 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.purpose, EmailTokenPurpose::CompleteSignUp);
}

#[tokio::test(flavor = "multi_thread")]
async fn account_exists_notices_are_paced_and_redeem_for_nothing() {
    let (service, _) = memory_service();
    verified_sign_up(&service, "known@example.com", "known password 1").await;
    let notice = start_sign_up(&service, "known@example.com", "other pw 2")
        .await
        .unwrap()
        .unwrap();
    let repeated = start_sign_up(&service, "known@example.com", "other pw 3")
        .await
        .unwrap();
    assert!(repeated.is_none());
    let redeemed = service.verify_email(&notice.token).await;
    assert!(matches!(redeemed, Err(AuthMethodsError::InvalidEmailToken)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_upload_fails_the_same_for_any_address() {
    let (service, _) = memory_service();
    verified_sign_up(&service, "known@example.com", "known password 1").await;
    for email in ["known@example.com", "fresh@example.com"] {
        let request = crate::types::EmailRegisterFinishRequest {
            email: email.to_string(),
            registration_upload: vec![0u8; 8],
            namespace_name: None,
        };
        let result = service.start_email_sign_up(request).await;
        assert!(
            matches!(result, Err(AuthMethodsError::OpaqueProtocol(_))),
            "{email}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_completions_across_instances_have_one_winner() {
    let url = zid_storage::testing::fresh_database_url().await.unwrap();
    let config = zid_storage::testing::test_config(&url);
    let setup = Arc::new(generate_server_setup());
    let mut started = Vec::new();
    for i in 0..6 {
        let storage = EncryptedStorage::postgres(&config, zid_storage::testing::test_cipher());
        let service = service_over(Arc::new(storage.await.unwrap()), Arc::clone(&setup));
        let password = format!("racer password {i}");
        let link = start_sign_up(&service, "race@example.com", &password)
            .await
            .unwrap()
            .unwrap();
        started.push((service, password, link));
    }
    // Every link is out before any is opened.
    let mut tasks = tokio::task::JoinSet::new();
    for (service, password, link) in started {
        tasks.spawn(async move {
            let result = service.verify_email(&link.token).await;
            (result, password, service)
        });
    }
    let (mut winners, mut losers) = (Vec::new(), 0);
    while let Some(joined) = tasks.join_next().await {
        match joined.unwrap() {
            (Ok(verified), password, service) => {
                winners.push((verified.identity_id, password, service))
            }
            (Err(AuthMethodsError::EmailUnavailable), _, _) => losers += 1,
            (Err(e), _, _) => panic!("unexpected completion error: {e}"),
        }
    }
    assert_eq!((winners.len(), losers), (1, 5));
    let (id, password, service) = winners.pop().unwrap();
    assert_eq!(
        login(&service, "race@example.com", &password).await,
        Some(id)
    );
}
