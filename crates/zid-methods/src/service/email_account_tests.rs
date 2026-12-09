//! Verification, added emails, reset and change-password, and what the
//! unverified accounts made before sign-up links came first may do.

use opaque_ke::{ClientLogin, ClientLoginFinishParameters, ClientRegistration};
use uuid::Uuid;
use zid_crypto::ZeroAuthOpaque;
use zid_storage::column_families::{CF_EMAIL_TOKENS, CF_EMAIL_TOKENS_BY_ADDRESS};
use zid_storage::{EncryptedStorage, Storage};

use super::email_test_support::*;
use crate::email_token::*;
use crate::errors::AuthMethodsError;
use crate::types::*;

/// A legacy unverified email account (sign-ups no longer make these).
async fn sign_up(service: &Service, email: &str, password: &str) -> crate::Result<Uuid> {
    let request = sign_up_request(service, email, password).await?;
    let created = service.create_unverified_email_identity(request).await?;
    Ok(created.identity_id)
}

/// Add `email` from settings; returns the verification token.
pub(super) async fn attach(
    service: &Service,
    identity_id: Uuid,
    email: &str,
) -> Option<IssuedEmailToken> {
    let password = "attached password 1";
    let start = start_registration(password);
    let response = service
        .email_credential_register_init(
            identity_id,
            EmailRegisterInitRequest {
                email: email.to_string(),
                registration_request: start.message.serialize().to_vec(),
            },
        )
        .await
        .unwrap();
    service
        .email_credential_register_finish(
            identity_id,
            EmailRegisterFinishRequest {
                email: email.to_string(),
                registration_upload: finish_registration(start, password, &response),
                namespace_name: None,
            },
        )
        .await
        .unwrap()
}

/// Let the next token for (purpose, identity, email) be issued now.
pub(super) async fn end_cooldown(
    storage: &EncryptedStorage,
    purpose: EmailTokenPurpose,
    id: Uuid,
    email: &str,
) {
    let key = active_token_key(purpose, id, email);
    let mut active: ActiveEmailToken = storage
        .get(CF_EMAIL_TOKENS_BY_ADDRESS, &key)
        .await
        .unwrap()
        .unwrap();
    active.issued_at -= EMAIL_TOKEN_COOLDOWN_SECS;
    storage
        .put(CF_EMAIL_TOKENS_BY_ADDRESS, &key, &active)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn added_email_is_unusable_until_verified() {
    let (service, _) = memory_service();
    let owner = verified_sign_up(&service, "a@example.com", "owner password 1").await;
    let token = attach(&service, owner, "pending@example.com")
        .await
        .unwrap();
    assert_eq!(
        login(&service, "pending@example.com", "attached password 1").await,
        None
    );

    // The mailbox owner signs up first; the pending attachment then loses.
    let mailbox_owner = verified_sign_up(&service, "pending@example.com", "real owner pw 7").await;
    let late = service.verify_email(&token.token, None).await;
    assert!(matches!(late, Err(AuthMethodsError::EmailUnavailable)));
    let who = login(&service, "pending@example.com", "real owner pw 7").await;
    assert_eq!(who, Some(mailbox_owner));
}

#[tokio::test(flavor = "multi_thread")]
async fn adding_a_claimed_email_sends_nothing() {
    let (service, _) = memory_service();
    verified_sign_up(&service, "taken@example.com", "first password 1").await;
    let other = verified_sign_up(&service, "other@example.com", "other password 2").await;
    assert!(attach(&service, other, "taken@example.com").await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn unverified_identity_may_not_add_credentials() {
    let (service, _) = memory_service();
    let id = sign_up(&service, "new@example.com", "new password 1")
        .await
        .unwrap();
    let blocked = service.ensure_email_verified(id).await;
    assert!(matches!(blocked, Err(AuthMethodsError::EmailNotVerified)));
    let status = service.email_status(id).await.unwrap().unwrap();
    assert!(!status.email_verified);

    let token = service
        .start_email_verification(id, "new@example.com")
        .await
        .unwrap()
        .unwrap();
    service.verify_email(&token.token, None).await.unwrap();
    service.ensure_email_verified(id).await.unwrap();
    assert!(
        service
            .email_status(id)
            .await
            .unwrap()
            .unwrap()
            .email_verified
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens_are_single_use_latest_only_and_purpose_bound() {
    let (service, storage) = memory_service();
    let id = sign_up(&service, "t@example.com", "token password 1")
        .await
        .unwrap();
    let first = service
        .start_email_verification(id, "t@example.com")
        .await
        .unwrap()
        .unwrap();
    // Cooldown: an immediate resend issues nothing.
    assert!(service
        .resend_email_verification("t@example.com")
        .await
        .unwrap()
        .is_none());
    end_cooldown(
        &storage,
        EmailTokenPurpose::VerifySignUp,
        id,
        "t@example.com",
    )
    .await;
    let second = service
        .resend_email_verification("T@example.com")
        .await
        .unwrap()
        .unwrap();

    let replaced = service.verify_email(&first.token, None).await;
    assert!(matches!(replaced, Err(AuthMethodsError::InvalidEmailToken)));
    let reset = service.password_reset_init(&second.token, b"x").await;
    assert!(matches!(reset, Err(AuthMethodsError::InvalidEmailToken)));
    service.verify_email(&second.token, None).await.unwrap();
    let reused = service.verify_email(&second.token, None).await;
    assert!(matches!(reused, Err(AuthMethodsError::InvalidEmailToken)));
    assert!(service
        .resend_email_verification("t@example.com")
        .await
        .unwrap()
        .is_none());
    assert!(service.verify_email("not-a-token", None).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn expired_tokens_are_rejected_and_cleaned_up() {
    let (service, storage) = memory_service();
    let id = sign_up(&service, "old@example.com", "old password 1")
        .await
        .unwrap();
    let token = service
        .request_password_reset("old@example.com")
        .await
        .unwrap()
        .unwrap();
    let hash = token_hash(&token.token);
    let mut record: EmailToken = storage.get(CF_EMAIL_TOKENS, &hash).await.unwrap().unwrap();
    assert_eq!(record.identity_id, id);
    record.expires_at = zid_crypto::current_timestamp() - 1;
    storage.put(CF_EMAIL_TOKENS, &hash, &record).await.unwrap();

    let expired = service.password_reset_init(&token.token, b"x").await;
    assert!(matches!(expired, Err(AuthMethodsError::InvalidEmailToken)));
    let stats = service.cleanup_expired_data().await.unwrap();
    assert_eq!(stats.email_tokens_removed, 1);
    assert!(!storage.exists(CF_EMAIL_TOKENS, &hash).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn password_reset_replaces_the_password_and_verifies_the_address() {
    let (service, _) = memory_service();
    assert!(service
        .request_password_reset("nobody@example.com")
        .await
        .unwrap()
        .is_none());
    let id = sign_up(&service, "forgot@example.com", "forgotten pw 1")
        .await
        .unwrap();
    let token = service
        .request_password_reset("forgot@example.com")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(token.purpose, EmailTokenPurpose::ResetPassword);

    let start = start_registration("brand new pw 2");
    let request = start.message.serialize().to_vec();
    let response = service
        .password_reset_init(&token.token, &request)
        .await
        .unwrap();
    let upload = finish_registration(start, "brand new pw 2", &response);
    assert_eq!(
        finish_reset(&service, &token.token, &upload).await.unwrap(),
        id
    );
    let replay = finish_reset(&service, &token.token, &upload).await;
    assert!(matches!(replay, Err(AuthMethodsError::InvalidEmailToken)));

    assert_eq!(
        login(&service, "forgot@example.com", "brand new pw 2").await,
        Some(id)
    );
    assert_eq!(
        login(&service, "forgot@example.com", "forgotten pw 1").await,
        None
    );
    service.ensure_email_verified(id).await.unwrap();
}

/// Change-password round trips with `current` as the old password.
pub(super) async fn change_password(
    service: &Service,
    id: Uuid,
    current: &str,
    new: &str,
) -> crate::Result<()> {
    let mut rng = rand::rngs::OsRng;
    let login = ClientLogin::<ZeroAuthOpaque>::start(&mut rng, current.as_bytes()).unwrap();
    let registration =
        ClientRegistration::<ZeroAuthOpaque>::start(&mut rng, new.as_bytes()).unwrap();
    let init = service
        .change_password_init(
            id,
            ChangePasswordInitRequest {
                email: "change@example.com".into(),
                credential_request: login.message.serialize().to_vec(),
                registration_request: registration.message.serialize().to_vec(),
            },
            TEST_CLIENT_IP,
        )
        .await?;
    let response = serde_json::from_slice(&init.credential_response).unwrap();
    let params = ClientLoginFinishParameters::default();
    let finalization = match login
        .state
        .finish(&mut rng, current.as_bytes(), response, params)
    {
        Ok(finish) => finish.message.serialize().to_vec(),
        Err(_) => vec![0u8; 64], // wrong password: the client cannot finish
    };
    let upload = EmailRegisterInitResponse {
        registration_response: init.registration_response,
    };
    let registration_upload = finish_registration(registration, new, &upload);
    let request = ChangePasswordFinishRequest {
        login_state_id: init.login_state_id,
        credential_finalization: finalization,
        registration_upload,
    };
    let update = service.change_password_prepare(id, request).await?;
    service.apply_password_update(update, TEST_CLIENT_IP).await
}

#[tokio::test(flavor = "multi_thread")]
async fn change_password_requires_the_current_password() {
    let (service, _) = memory_service();
    let id = sign_up(&service, "change@example.com", "current pw 1")
        .await
        .unwrap();
    let wrong = change_password(&service, id, "not current 0", "next pw 2").await;
    assert!(wrong.is_err());
    assert_eq!(
        login(&service, "change@example.com", "current pw 1").await,
        Some(id)
    );

    let stranger = Uuid::new_v4();
    let foreign = change_password(&service, stranger, "current pw 1", "next pw 2").await;
    assert!(matches!(foreign, Err(AuthMethodsError::InvalidCredentials)));

    change_password(&service, id, "current pw 1", "next pw 2")
        .await
        .unwrap();
    assert_eq!(
        login(&service, "change@example.com", "next pw 2").await,
        Some(id)
    );
    assert_eq!(
        login(&service, "change@example.com", "current pw 1").await,
        None
    );
}
