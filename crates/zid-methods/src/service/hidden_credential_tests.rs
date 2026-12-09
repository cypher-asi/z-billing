//! No sign-in credential exists that its owner cannot list and remove:
//! second OAuth links per provider, links and wallets left out of the
//! identity index, and sign-ins racing a removal.

use uuid::Uuid;
use zid_storage::Storage;

use super::credentials_tests::{
    email_identity, entry, link_oauth, link_wallet, listed, memory_service, profile, Service, EVM,
};
use super::oauth::oauth_link_key;
use super::oauth_helpers::new_oauth_link;
use super::{CF_OAUTH_LINKS, CF_WALLET_CREDENTIALS, CF_WALLET_CREDENTIALS_BY_IDENTITY};
use crate::credentials::CredentialRef;
use crate::errors::AuthMethodsError;
use crate::types::*;

const GOOGLE: OAuthProvider = OAuthProvider::Google;

/// Provider user ids of every OAuth link of `identity_id`, listed or not.
async fn stored_oauth_subjects(service: &Service, identity_id: Uuid) -> Vec<String> {
    let links: Vec<(Vec<u8>, OAuthLink)> = service.storage.scan_all(CF_OAUTH_LINKS).await.unwrap();
    let mut subjects: Vec<String> = links
        .into_iter()
        .map(|(_, link)| link)
        .filter(|link| link.identity_id == identity_id)
        .map(|link| link.provider_user_id)
        .collect();
    subjects.sort();
    subjects
}

/// A link as an earlier release could leave it: stored, but not indexed.
async fn plant_unindexed_link(service: &Service, identity_id: Uuid, subject: &str) {
    let link = new_oauth_link(GOOGLE, identity_id, profile(subject));
    service
        .storage
        .put(CF_OAUTH_LINKS, &oauth_link_key(GOOGLE, subject), &link)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn second_account_of_a_provider_is_refused_and_leaves_no_link() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "victim@example.com").await;
    link_oauth(&service, id, GOOGLE, "g-a").await;

    let second = service.link_oauth_account(id, GOOGLE, profile("g-b")).await;
    assert!(matches!(
        second,
        Err(AuthMethodsError::OAuthProviderAlreadyLinked)
    ));
    assert_eq!(stored_oauth_subjects(&service, id).await, ["g-a"]);

    let google = CredentialRef::oauth(GOOGLE);
    service.remove_sign_in_method(id, &google).await.unwrap();
    assert!(stored_oauth_subjects(&service, id).await.is_empty());
    let link_key = oauth_link_key(GOOGLE, "g-a");
    let sign_in = service.touch_oauth_link_for_sign_in(&link_key).await;
    assert!(
        matches!(sign_in, Ok(None)),
        "removed account no longer signs in"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn racing_links_of_one_provider_leave_one_listed_link() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "race@example.com").await;

    let (a, b) = tokio::join!(
        service.link_oauth_account(id, GOOGLE, profile("g-a")),
        service.link_oauth_account(id, GOOGLE, profile("g-b")),
    );
    assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
    let loser = if a.is_ok() { b } else { a };
    assert!(matches!(
        loser,
        Err(AuthMethodsError::OAuthProviderAlreadyLinked)
    ));
    assert_eq!(stored_oauth_subjects(&service, id).await.len(), 1);
    assert!(listed(&service, id)
        .await
        .contains(&entry("oauth", "google", false)));
}

#[tokio::test(flavor = "multi_thread")]
async fn unindexed_link_from_an_earlier_release_cannot_sign_in() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "old@example.com").await;
    link_oauth(&service, id, GOOGLE, "g-listed").await;
    plant_unindexed_link(&service, id, "g-hidden").await;

    let hidden = oauth_link_key(GOOGLE, "g-hidden");
    let sign_in = service.touch_oauth_link_for_sign_in(&hidden).await;
    assert!(matches!(sign_in, Err(AuthMethodsError::OAuthLinkRevoked)));
    let listed_key = oauth_link_key(GOOGLE, "g-listed");
    let sign_in = service.touch_oauth_link_for_sign_in(&listed_key).await;
    assert_eq!(sign_in.unwrap().unwrap().identity_id, id);

    // Linking the hidden account again is refused while another is listed.
    let relink = service
        .link_oauth_account(id, GOOGLE, profile("g-hidden"))
        .await;
    assert!(matches!(
        relink,
        Err(AuthMethodsError::OAuthProviderAlreadyLinked)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn unindexed_link_is_listed_again_once_relinked() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "relink@example.com").await;
    plant_unindexed_link(&service, id, "g-hidden").await;
    assert_eq!(listed(&service, id).await.len(), 1, "only the email");

    link_oauth(&service, id, GOOGLE, "g-hidden").await;
    assert!(listed(&service, id)
        .await
        .contains(&entry("oauth", "google", false)));
    let key = oauth_link_key(GOOGLE, "g-hidden");
    let sign_in = service.touch_oauth_link_for_sign_in(&key).await;
    assert_eq!(sign_in.unwrap().unwrap().identity_id, id);
}

#[tokio::test(flavor = "multi_thread")]
async fn oauth_sign_in_racing_a_removal_leaves_no_link() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "oauth-race@example.com").await;
    link_oauth(&service, id, GOOGLE, "g-race").await;
    let key = oauth_link_key(GOOGLE, "g-race");
    let read: OAuthLink = service
        .storage
        .get(CF_OAUTH_LINKS, &key)
        .await
        .unwrap()
        .unwrap();

    let google = CredentialRef::oauth(GOOGLE);
    service.remove_sign_in_method(id, &google).await.unwrap();
    let touched = service.touch_oauth_link(&key, &read).await.unwrap();

    assert!(touched.is_none());
    assert!(stored_oauth_subjects(&service, id).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn wallet_sign_in_racing_a_removal_leaves_no_credential() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "wallet-race@example.com").await;
    link_wallet(&service, id, EVM).await;
    // The sign-in reads the credential, then the removal commits.
    let read = service.get_wallet_credential(EVM).await.unwrap();
    let wallet = CredentialRef::wallet(EVM);
    service.remove_sign_in_method(id, &wallet).await.unwrap();

    let used = service.update_wallet_credential_usage(EVM, &read).await;

    assert!(used.is_err(), "sign-in fails once the wallet is removed");
    let stored: Option<WalletCredential> = service
        .storage
        .get(CF_WALLET_CREDENTIALS, &EVM.to_string())
        .await
        .unwrap();
    assert!(stored.is_none(), "removed credential was not written back");
    assert!(service.get_wallet_credential(EVM).await.is_err());
    link_wallet(&service, id, EVM).await;
    assert!(listed(&service, id)
        .await
        .contains(&entry("wallet", EVM, false)));
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_wallet_sign_ins_both_succeed() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "wallet-twice@example.com").await;
    link_wallet(&service, id, EVM).await;
    let first = service.get_wallet_credential(EVM).await.unwrap();
    let mut second = first.clone();
    second.last_used_at += 5;
    service
        .storage
        .put(CF_WALLET_CREDENTIALS, &EVM.to_string(), &second)
        .await
        .unwrap();

    service
        .update_wallet_credential_usage(EVM, &first)
        .await
        .expect("losing to another sign-in of the same wallet is fine");
    let stored = service.get_wallet_credential(EVM).await.unwrap();
    assert_eq!(
        (stored.identity_id, stored.last_used_at),
        (id, second.last_used_at)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unlisted_wallet_credential_cannot_sign_in() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "wallet-hidden@example.com").await;
    link_wallet(&service, id, EVM).await;
    service
        .storage
        .delete(CF_WALLET_CREDENTIALS_BY_IDENTITY, &format!("{id}:{EVM}"))
        .await
        .unwrap();

    let sign_in = service.get_wallet_credential(EVM).await;
    assert!(matches!(
        sign_in,
        Err(AuthMethodsError::WalletCredentialRevoked)
    ));
}
