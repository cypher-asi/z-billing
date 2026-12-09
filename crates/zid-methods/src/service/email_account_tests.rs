//! Email sign-up claims, verification, added emails, reset and change-password.

use async_trait::async_trait;
use opaque_ke::{
    ClientLogin, ClientLoginFinishParameters, ClientRegistration,
    ClientRegistrationFinishParameters,
};
use std::sync::Arc;
use uuid::Uuid;
use zid_crypto::{generate_server_setup, ZeroAuthOpaque};
use zid_identity_core::{EventPublisher, IdentityCoreService, RevocationEvent};
use zid_policy::PolicyEngineImpl;
use zid_storage::column_families::{CF_EMAIL_TOKENS, CF_EMAIL_TOKENS_BY_ADDRESS};
use zid_storage::{EncryptedStorage, Storage};

use super::{AuthMethodsService, CF_AUTH_CREDENTIALS};
use crate::email_token::*;
use crate::errors::AuthMethodsError;
use crate::types::*;

pub(super) struct NoEvents;

#[async_trait]
impl EventPublisher for NoEvents {
    async fn publish(&self, _event: RevocationEvent) -> zid_identity_core::Result<()> {
        Ok(())
    }
}

type Policy = PolicyEngineImpl<EncryptedStorage>;
type Identities = IdentityCoreService<Policy, NoEvents, EncryptedStorage>;
pub(super) type Service = AuthMethodsService<Identities, Policy, EncryptedStorage>;

fn service_over(
    storage: Arc<EncryptedStorage>,
    setup: Arc<zid_crypto::OpaqueServerSetup>,
) -> Service {
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    let identities = Arc::new(
        IdentityCoreService::new(
            Arc::clone(&policy),
            Arc::new(NoEvents),
            Arc::clone(&storage),
        )
        .with_managed_keys(zid_identity_core::ManagedKeyring::new(1, [0x4d; 32])),
    );
    AuthMethodsService::new(identities, policy, storage, setup)
}

pub(super) fn memory_service() -> (Service, Arc<EncryptedStorage>) {
    let storage = Arc::new(EncryptedStorage::open_test().unwrap());
    let service = service_over(Arc::clone(&storage), Arc::new(generate_server_setup()));
    (service, storage)
}

pub(super) fn start_registration(
    password: &str,
) -> opaque_ke::ClientRegistrationStartResult<ZeroAuthOpaque> {
    ClientRegistration::<ZeroAuthOpaque>::start(&mut rand::rngs::OsRng, password.as_bytes())
        .unwrap()
}

async fn sign_up(service: &Service, email: &str, password: &str) -> crate::Result<Uuid> {
    let start = start_registration(password);
    let response = service
        .create_identity_via_email_init(EmailRegisterInitRequest {
            email: email.to_string(),
            registration_request: start.message.serialize().to_vec(),
        })
        .await?;
    let upload = finish_registration(start, password, &response);
    let created = service
        .create_identity_via_email_finish(EmailRegisterFinishRequest {
            email: email.to_string(),
            registration_upload: upload,
            namespace_name: None,
        })
        .await?;
    Ok(created.identity_id)
}

pub(super) fn finish_registration(
    start: opaque_ke::ClientRegistrationStartResult<ZeroAuthOpaque>,
    password: &str,
    response: &EmailRegisterInitResponse,
) -> Vec<u8> {
    let response = serde_json::from_slice(&response.registration_response).unwrap();
    let finish = start
        .state
        .finish(
            &mut rand::rngs::OsRng,
            password.as_bytes(),
            response,
            ClientRegistrationFinishParameters::default(),
        )
        .unwrap();
    finish.message.serialize().to_vec()
}

/// Whether `password` logs in as `email`; returns the identity if so.
pub(super) async fn login(service: &Service, email: &str, password: &str) -> Option<Uuid> {
    let mut rng = rand::rngs::OsRng;
    let start = ClientLogin::<ZeroAuthOpaque>::start(&mut rng, password.as_bytes()).unwrap();
    let init = service
        .email_login_init(EmailLoginInitRequest {
            email: email.to_string(),
            credential_request: start.message.serialize().to_vec(),
        })
        .await
        .unwrap();
    let response = serde_json::from_slice(&init.credential_response).unwrap();
    let finish = start
        .state
        .finish(
            &mut rng,
            password.as_bytes(),
            response,
            ClientLoginFinishParameters::default(),
        )
        .ok()?;
    let finalization = finish.message.serialize();
    let credential = service
        .finish_opaque_login(init.login_state_id, &finalization)
        .await
        .ok()?;
    Some(credential.identity_id)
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

pub(super) async fn verified_sign_up(service: &Service, email: &str, password: &str) -> Uuid {
    let identity_id = sign_up(service, email, password).await.unwrap();
    let token = service
        .start_email_verification(identity_id, email)
        .await
        .unwrap()
        .unwrap();
    service.verify_email(&token.token).await.unwrap();
    identity_id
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
async fn sign_up_claims_the_address_once() {
    let (service, _) = memory_service();
    let first = sign_up(&service, "Claim@Example.com", "first password 1")
        .await
        .unwrap();
    let second = sign_up(&service, "claim@example.com", "second password 2").await;
    assert!(matches!(second, Err(AuthMethodsError::EmailUnavailable)));
    assert_eq!(
        login(&service, "claim@example.com", "first password 1").await,
        Some(first)
    );
    assert_eq!(
        login(&service, "claim@example.com", "second password 2").await,
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_sign_ups_across_instances_have_one_winner() {
    let url = zid_storage::testing::fresh_database_url().await.unwrap();
    let config = zid_storage::testing::test_config(&url);
    let setup = Arc::new(generate_server_setup());
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..6 {
        let storage = EncryptedStorage::postgres(&config, zid_storage::testing::test_cipher());
        let service = service_over(Arc::new(storage.await.unwrap()), Arc::clone(&setup));
        tasks.spawn(async move {
            let password = format!("racer password {i}");
            let result = sign_up(&service, "race@example.com", &password).await;
            (result, password, service)
        });
    }
    let (mut winners, mut losers) = (Vec::new(), 0);
    while let Some(joined) = tasks.join_next().await {
        match joined.unwrap() {
            (Ok(id), password, service) => winners.push((id, password, service)),
            (Err(AuthMethodsError::EmailUnavailable), _, _) => losers += 1,
            (Err(e), _, _) => panic!("unexpected sign-up error: {e}"),
        }
    }
    assert_eq!((winners.len(), losers), (1, 5));
    let (id, password, service) = winners.pop().unwrap();
    assert_eq!(
        login(&service, "race@example.com", &password).await,
        Some(id)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_up_cannot_take_an_email_added_from_settings() {
    let (service, storage) = memory_service();
    let owner = verified_sign_up(&service, "owner@example.com", "owner password 1").await;
    let token = attach(&service, owner, "second@example.com").await.unwrap();
    service.verify_email(&token.token).await.unwrap();

    let taken = sign_up(&service, "second@example.com", "attacker password 9").await;
    assert!(matches!(taken, Err(AuthMethodsError::EmailUnavailable)));
    let credential: EmailCredential = storage
        .get(CF_AUTH_CREDENTIALS, &"second@example.com".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(credential.identity_id, owner);
    assert_eq!(
        login(&service, "second@example.com", "attached password 1").await,
        Some(owner)
    );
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
    let mailbox_owner = sign_up(&service, "pending@example.com", "real owner pw 7")
        .await
        .unwrap();
    let late = service.verify_email(&token.token).await;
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
    service.verify_email(&token.token).await.unwrap();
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

    let replaced = service.verify_email(&first.token).await;
    assert!(matches!(replaced, Err(AuthMethodsError::InvalidEmailToken)));
    let reset = service.password_reset_init(&second.token, b"x").await;
    assert!(matches!(reset, Err(AuthMethodsError::InvalidEmailToken)));
    service.verify_email(&second.token).await.unwrap();
    let reused = service.verify_email(&second.token).await;
    assert!(matches!(reused, Err(AuthMethodsError::InvalidEmailToken)));
    assert!(service
        .resend_email_verification("t@example.com")
        .await
        .unwrap()
        .is_none());
    assert!(service.verify_email("not-a-token").await.is_err());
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
        service
            .password_reset_finish(&token.token, &upload)
            .await
            .unwrap(),
        id
    );
    let replay = service.password_reset_finish(&token.token, &upload).await;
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
    service
        .change_password_finish(
            id,
            ChangePasswordFinishRequest {
                login_state_id: init.login_state_id,
                credential_finalization: finalization,
                registration_upload,
            },
        )
        .await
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
