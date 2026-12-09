//! A password reset or change voids the identity's unredeemed attach-email
//! links (security review M4): an address added by someone who held a
//! session must not attach after the owner takes the account back.

use uuid::Uuid;
use zid_storage::column_families::{CF_EMAIL_TOKENS, CF_PENDING_EMAIL_ATTACHMENTS};
use zid_storage::{EncryptedStorage, Storage};

use super::email_account_tests::{attach, change_password, end_cooldown};
use super::email_test_support::{
    finish_registration, finish_reset, login, memory_service, start_registration, verified_sign_up,
    Service,
};
use crate::email_token::*;
use crate::errors::AuthMethodsError;

const ATTACKER_EMAIL: &str = "attacker@example.com";
/// Password `attach` gives the added address.
const ATTACHED_PASSWORD: &str = "attached password 1";

async fn reset_password(service: &Service, email: &str, password: &str) -> Uuid {
    let token = service
        .request_password_reset(email)
        .await
        .unwrap()
        .unwrap();
    let start = start_registration(password);
    let request = start.message.serialize().to_vec();
    let response = service
        .password_reset_init(&token.token, &request)
        .await
        .unwrap();
    let upload = finish_registration(start, password, &response);
    finish_reset(service, &token.token, &upload).await.unwrap()
}

async fn pending_rows(storage: &EncryptedStorage, id: Uuid) -> Vec<PendingEmailAttachment> {
    let rows: Vec<(Vec<u8>, PendingEmailAttachment)> = storage
        .get_by_prefix(CF_PENDING_EMAIL_ATTACHMENTS, &id)
        .await
        .unwrap();
    rows.into_iter().map(|(_, row)| row).collect()
}

/// The attacker's link no longer attaches, and their address cannot sign in.
async fn assert_attachment_voided(service: &Service, link: &IssuedEmailToken) {
    let redeemed = service.verify_email(&link.token, None).await;
    assert!(matches!(redeemed, Err(AuthMethodsError::InvalidEmailToken)));
    assert_eq!(
        login(service, ATTACKER_EMAIL, ATTACHED_PASSWORD).await,
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn password_reset_voids_an_attach_link_requested_before_it() {
    let (service, storage) = memory_service();
    let owner = verified_sign_up(&service, "victim@example.com", "victim password 1").await;
    let link = attach(&service, owner, ATTACKER_EMAIL).await.unwrap();
    assert_eq!(pending_rows(&storage, owner).await.len(), 1);

    let reset = reset_password(&service, "victim@example.com", "fresh password 2").await;
    assert_eq!(reset, owner);

    assert_attachment_voided(&service, &link).await;
    assert!(pending_rows(&storage, owner).await.is_empty());
    let hash = token_hash(&link.token);
    assert!(!storage.exists(CF_EMAIL_TOKENS, &hash).await.unwrap());

    // The owner can still add an address after the reset.
    let own = attach(&service, owner, "mine@example.com").await.unwrap();
    service.verify_email(&own.token, None).await.unwrap();
    let who = login(&service, "mine@example.com", ATTACHED_PASSWORD).await;
    assert_eq!(who, Some(owner));
}

#[tokio::test(flavor = "multi_thread")]
async fn password_change_voids_an_attach_link_requested_before_it() {
    let (service, storage) = memory_service();
    let owner = verified_sign_up(&service, "change@example.com", "current pw 1").await;
    let link = attach(&service, owner, ATTACKER_EMAIL).await.unwrap();

    change_password(&service, owner, "current pw 1", "next pw 2")
        .await
        .unwrap();

    assert_attachment_voided(&service, &link).await;
    assert!(pending_rows(&storage, owner).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_leaves_other_identities_links_alone() {
    let (service, _) = memory_service();
    let owner = verified_sign_up(&service, "one@example.com", "first password 1").await;
    let other = verified_sign_up(&service, "two@example.com", "second password 2").await;
    let others_link = attach(&service, other, "two.more@example.com")
        .await
        .unwrap();

    reset_password(&service, "one@example.com", "fresh password 3").await;
    assert_eq!(
        service
            .revoke_pending_email_attachments(owner)
            .await
            .unwrap(),
        0
    );

    service
        .verify_email(&others_link.token, None)
        .await
        .unwrap();
    let who = login(&service, "two.more@example.com", ATTACHED_PASSWORD).await;
    assert_eq!(who, Some(other));
}

#[tokio::test(flavor = "multi_thread")]
async fn replaced_and_expired_pending_rows_are_pruned() {
    let (service, storage) = memory_service();
    let owner = verified_sign_up(&service, "prune@example.com", "prune password 1").await;
    attach(&service, owner, "later@example.com").await.unwrap();
    let purpose = EmailTokenPurpose::AttachEmail;
    end_cooldown(&storage, purpose, owner, "later@example.com").await;
    let latest = attach(&service, owner, "later@example.com").await.unwrap();

    let rows = pending_rows(&storage, owner).await;
    assert_eq!(rows.len(), 1, "a replaced link leaves no row");
    let hash = token_hash(&latest.token);
    assert_eq!(rows[0].token_hash, hash);

    let mut record: EmailToken = storage.get(CF_EMAIL_TOKENS, &hash).await.unwrap().unwrap();
    record.expires_at = zid_crypto::current_timestamp() - 1;
    storage.put(CF_EMAIL_TOKENS, &hash, &record).await.unwrap();
    let mut row = rows[0].clone();
    row.expires_at = record.expires_at;
    let key = (owner, hash);
    let cf = CF_PENDING_EMAIL_ATTACHMENTS;
    storage.put(cf, &key, &row).await.unwrap();

    service.cleanup_expired_data().await.unwrap();
    assert!(pending_rows(&storage, owner).await.is_empty());
    assert!(!storage.exists(CF_EMAIL_TOKENS, &hash).await.unwrap());
}
