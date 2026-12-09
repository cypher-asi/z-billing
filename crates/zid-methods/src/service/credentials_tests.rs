//! Listing, removing and choosing the primary sign-in method, per kind.

use std::sync::Arc;

use async_trait::async_trait;
use opaque_ke::{ClientRegistration, ClientRegistrationFinishParameters};
use uuid::Uuid;
use zid_crypto::{generate_server_setup, ZeroAuthOpaque};
use zid_identity_core::{EventPublisher, IdentityCoreService, RevocationEvent};
use zid_policy::PolicyEngineImpl;
use zid_storage::column_families::CF_SIGN_IN_SETTINGS;
use zid_storage::{EncryptedStorage, Storage};

use super::{AuthMethodsService, CF_AUTH_CREDENTIALS, CF_OAUTH_LINKS_BY_IDENTITY};
use crate::credentials::*;
use crate::errors::AuthMethodsError;
use crate::oauth::OAuthProfile;
use crate::types::*;
use crate::wallet_auth::VerifiedWallet;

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

pub(super) const EVM: &str = "0x00000000000000000000000000000000000000aa";

pub(super) fn memory_service() -> (Service, Arc<EncryptedStorage>) {
    let storage = Arc::new(EncryptedStorage::open_test().unwrap());
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    let identities = Arc::new(
        IdentityCoreService::new(
            Arc::clone(&policy),
            Arc::new(NoEvents),
            Arc::clone(&storage),
        )
        .with_managed_keys(zid_identity_core::ManagedKeyring::new(1, [0x4d; 32])),
    );
    let setup = Arc::new(generate_server_setup());
    let service = AuthMethodsService::new(identities, policy, Arc::clone(&storage), setup);
    (service, storage)
}

/// OPAQUE registration upload for `password`, run against the service.
async fn registration(service: &Service, email: &str, identity: Option<Uuid>) -> Vec<u8> {
    let password = "a password 123";
    let start =
        ClientRegistration::<ZeroAuthOpaque>::start(&mut rand::rngs::OsRng, password.as_bytes())
            .unwrap();
    let init = EmailRegisterInitRequest {
        email: email.to_string(),
        registration_request: start.message.serialize().to_vec(),
    };
    let response = match identity {
        Some(id) => service.email_credential_register_init(id, init).await,
        None => service.create_identity_via_email_init(init).await,
    }
    .unwrap();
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

fn finish_request(email: &str, registration_upload: Vec<u8>) -> EmailRegisterFinishRequest {
    EmailRegisterFinishRequest {
        email: email.to_string(),
        registration_upload,
        namespace_name: None,
    }
}

/// Email sign-up, completed by opening the emailed link.
pub(super) async fn email_identity(service: &Service, email: &str) -> Uuid {
    let upload = registration(service, email, None).await;
    let started = service
        .start_email_sign_up(finish_request(email, upload))
        .await
        .unwrap();
    let token = started.email.unwrap();
    let secret = started.pending_secret.expose();
    service
        .verify_email(&token.token, Some(secret))
        .await
        .unwrap()
        .identity_id
}

/// Add `email` from settings and open its verification link.
async fn attach_email(service: &Service, identity_id: Uuid, email: &str) {
    let upload = registration(service, email, Some(identity_id)).await;
    let token = service
        .email_credential_register_finish(identity_id, finish_request(email, upload))
        .await
        .unwrap()
        .unwrap();
    service.verify_email(&token.token, None).await.unwrap();
}

pub(super) fn profile(subject: &str) -> OAuthProfile {
    OAuthProfile {
        provider_user_id: subject.to_string(),
        email: None,
        email_verified: None,
        display_name: None,
    }
}

async fn oauth_identity(service: &Service, provider: OAuthProvider, subject: &str) -> Uuid {
    let created = service
        .create_identity_via_oauth(provider, &profile(subject), None)
        .await
        .unwrap();
    created.identity_id
}

pub(super) async fn link_oauth(
    service: &Service,
    identity_id: Uuid,
    provider: OAuthProvider,
    subject: &str,
) {
    service
        .link_oauth_account(identity_id, provider, profile(subject))
        .await
        .unwrap();
}

pub(super) async fn link_wallet(service: &Service, identity_id: Uuid, address: &str) {
    let wallet = VerifiedWallet {
        wallet_type: WalletType::Ethereum,
        address: address.to_string(),
        chain_id: "1".to_string(),
    };
    service
        .store_wallet_credential(identity_id, &wallet)
        .await
        .unwrap();
}

/// (type, identifier, primary) of every listed method.
pub(super) async fn listed(
    service: &Service,
    identity_id: Uuid,
) -> Vec<(&'static str, String, bool)> {
    let methods = service.list_sign_in_methods(identity_id).await.unwrap();
    methods
        .into_iter()
        .map(|m| (m.credential_type.as_str(), m.identifier, m.primary))
        .collect()
}

pub(super) fn entry(kind: &'static str, id: &str, primary: bool) -> (&'static str, String, bool) {
    (kind, id.to_string(), primary)
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_every_kind_with_the_sign_up_method_primary() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "Owner@Example.com").await;
    attach_email(&service, id, "second@example.com").await;
    link_oauth(&service, id, OAuthProvider::Google, "g-1").await;
    link_oauth(&service, id, OAuthProvider::EpicGames, "e-1").await;
    link_wallet(&service, id, EVM).await;

    assert_eq!(
        listed(&service, id).await,
        vec![
            entry("email", "owner@example.com", true),
            entry("email", "second@example.com", false),
            entry("oauth", "google", false),
            entry("oauth", "epic", false),
            entry("wallet", EVM, false),
        ]
    );
    let methods = service.list_sign_in_methods(id).await.unwrap();
    assert!(methods.iter().all(|m| m.verified));
    assert_eq!(service.get_auth_method_count(id).await.unwrap(), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn listed_oauth_names_are_accepted_back() {
    let (service, _) = memory_service();
    let id = oauth_identity(&service, OAuthProvider::EpicGames, "e-2").await;
    link_oauth(&service, id, OAuthProvider::X, "x-2").await;
    for (_, name, _) in listed(&service, id).await {
        assert!(["epic", "x"].contains(&name.as_str()), "{name}");
        assert!(OAuthProvider::parse(&name).is_some(), "{name}");
    }
    let epic = CredentialRef::oauth(OAuthProvider::EpicGames);
    assert_eq!(epic.identifier, "epic");
    service.remove_sign_in_method(id, &epic).await.unwrap();
    assert_eq!(listed(&service, id).await, vec![entry("oauth", "x", true)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn removed_oauth_link_can_be_linked_again() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "o@example.com").await;
    link_oauth(&service, id, OAuthProvider::Google, "g-3").await;
    let google = CredentialRef::oauth(OAuthProvider::Google);
    service.remove_sign_in_method(id, &google).await.unwrap();
    assert_eq!(listed(&service, id).await.len(), 1);

    link_oauth(&service, id, OAuthProvider::Google, "g-3").await;
    assert!(listed(&service, id)
        .await
        .contains(&entry("oauth", "google", false)));
}

#[tokio::test(flavor = "multi_thread")]
async fn legacy_oauth_index_rows_are_repaired() {
    let (service, storage) = memory_service();
    let id = email_identity(&service, "legacy@example.com").await;
    link_oauth(&service, id, OAuthProvider::X, "x-legacy").await;
    let index_key = format!("{id}:x");
    // Earlier releases stored the bare link id.
    storage
        .put(CF_OAUTH_LINKS_BY_IDENTITY, &index_key, &Uuid::new_v4())
        .await
        .unwrap();

    assert!(listed(&service, id)
        .await
        .contains(&entry("oauth", "x", false)));
    let repaired: OAuthIdentityIndex = storage
        .get(CF_OAUTH_LINKS_BY_IDENTITY, &index_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(repaired.provider_user_id, "x-legacy");
}

#[tokio::test(flavor = "multi_thread")]
async fn removed_email_stops_listing_and_frees_the_address() {
    let (service, storage) = memory_service();
    let id = email_identity(&service, "first@example.com").await;
    attach_email(&service, id, "extra@example.com").await;
    let extra = CredentialRef::email("EXTRA@example.com ");
    service.remove_sign_in_method(id, &extra).await.unwrap();

    assert_eq!(
        listed(&service, id).await,
        vec![entry("email", "first@example.com", true)]
    );
    let credential: Option<EmailCredential> = storage
        .get(CF_AUTH_CREDENTIALS, &"extra@example.com".to_string())
        .await
        .unwrap();
    assert!(credential.is_none());
    // The address is free again: a new account can sign up with it.
    let other = email_identity(&service, "extra@example.com").await;
    assert_ne!(other, id);
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_the_account_email_promotes_an_attached_one() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "first@example.com").await;
    attach_email(&service, id, "next@example.com").await;
    let first = CredentialRef::email("first@example.com");
    service.remove_sign_in_method(id, &first).await.unwrap();

    assert_eq!(
        listed(&service, id).await,
        vec![entry("email", "next@example.com", true)]
    );
    let status = service.email_status(id).await.unwrap().unwrap();
    assert_eq!(
        (status.email.as_str(), status.email_verified),
        ("next@example.com", true)
    );
    service.ensure_email_verified(id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn removed_wallet_can_be_linked_again() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "w@example.com").await;
    link_wallet(&service, id, EVM).await;
    let checksummed = CredentialRef::wallet(&EVM.to_uppercase().replacen("0X", "0x", 1));
    service
        .remove_sign_in_method(id, &checksummed)
        .await
        .unwrap();
    assert_eq!(listed(&service, id).await.len(), 1);
    link_wallet(&service, id, EVM).await;
    assert!(listed(&service, id)
        .await
        .contains(&entry("wallet", EVM, false)));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_method_cannot_be_removed() {
    let (service, _) = memory_service();
    let email_only = email_identity(&service, "only@example.com").await;
    let only = CredentialRef::email("only@example.com");
    let refused = service.remove_sign_in_method(email_only, &only).await;
    assert!(matches!(refused, Err(AuthMethodsError::LastSignInMethod)));

    let id = oauth_identity(&service, OAuthProvider::Google, "g-last").await;
    link_wallet(&service, id, EVM).await;
    let google = CredentialRef::oauth(OAuthProvider::Google);
    service.remove_sign_in_method(id, &google).await.unwrap();
    let wallet = CredentialRef::wallet(EVM);
    let refused = service.remove_sign_in_method(id, &wallet).await;
    assert!(matches!(refused, Err(AuthMethodsError::LastSignInMethod)));
    assert_eq!(listed(&service, id).await, vec![entry("wallet", EVM, true)]);
}

/// An address whose link was never opened is no way back in: it neither
/// keeps another method removable nor can it become primary.
#[tokio::test(flavor = "multi_thread")]
async fn an_unverified_email_does_not_count_as_a_sign_in_method() {
    let (service, _) = memory_service();
    let email = "unverified@example.com";
    let upload = registration(&service, email, None).await;
    let id = service
        .create_unverified_email_identity(finish_request(email, upload))
        .await
        .unwrap()
        .identity_id;
    link_oauth(&service, id, OAuthProvider::Google, "g-unverified").await;
    let (unverified, google) = (
        CredentialRef::email(email),
        CredentialRef::oauth(OAuthProvider::Google),
    );

    let primary = service.set_primary_sign_in_method(id, &unverified).await;
    assert!(matches!(primary, Err(AuthMethodsError::EmailNotVerified)));
    let refused = service.remove_sign_in_method(id, &google).await;
    assert!(matches!(refused, Err(AuthMethodsError::LastSignInMethod)));

    service
        .remove_sign_in_method(id, &unverified)
        .await
        .unwrap();
    assert_eq!(
        listed(&service, id).await,
        vec![entry("oauth", "google", true)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_methods_are_not_found() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "n@example.com").await;
    attach_email(&service, id, "m@example.com").await;
    for target in [
        CredentialRef::email("other@example.com"),
        CredentialRef::oauth(OAuthProvider::X),
        CredentialRef::wallet(EVM),
        CredentialRef {
            credential_type: CredentialType::OAuth,
            identifier: "myspace".to_string(),
        },
    ] {
        let removed = service.remove_sign_in_method(id, &target).await;
        assert!(
            matches!(removed, Err(AuthMethodsError::SignInMethodNotFound { .. })),
            "{target:?}"
        );
        let primary = service.set_primary_sign_in_method(id, &target).await;
        assert!(matches!(
            primary,
            Err(AuthMethodsError::SignInMethodNotFound { .. })
        ));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn set_primary_per_kind_and_fallback_after_removal() {
    let (service, _) = memory_service();
    let id = email_identity(&service, "p@example.com").await;
    attach_email(&service, id, "q@example.com").await;
    link_oauth(&service, id, OAuthProvider::X, "x-p").await;
    link_wallet(&service, id, EVM).await;
    for (target, kind, name) in [
        (
            CredentialRef::email("Q@example.com"),
            "email",
            "q@example.com",
        ),
        (CredentialRef::oauth(OAuthProvider::X), "oauth", "x"),
        (CredentialRef::wallet(EVM), "wallet", EVM),
    ] {
        let chosen = service
            .set_primary_sign_in_method(id, &target)
            .await
            .unwrap();
        assert_eq!(chosen.identifier, name);
        let primaries: Vec<_> = listed(&service, id)
            .await
            .into_iter()
            .filter(|(_, _, primary)| *primary)
            .collect();
        assert_eq!(primaries, vec![entry(kind, name, true)]);
    }

    service
        .remove_sign_in_method(id, &CredentialRef::wallet(EVM))
        .await
        .unwrap();
    assert!(listed(&service, id)
        .await
        .contains(&entry("email", "p@example.com", true)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_removal_lease_blocks_removal_until_it_expires() {
    let (service, storage) = memory_service();
    let id = email_identity(&service, "l@example.com").await;
    link_wallet(&service, id, EVM).await;
    service.acquire_removal_lease(id).await.unwrap();
    let wallet = CredentialRef::wallet(EVM);
    let blocked = service.remove_sign_in_method(id, &wallet).await;
    assert!(matches!(
        blocked,
        Err(AuthMethodsError::CredentialChangeInProgress)
    ));

    let expired = SignInSettings {
        primary: None,
        removal_lease_until: Some(1),
    };
    storage
        .put(CF_SIGN_IN_SETTINGS, &id, &expired)
        .await
        .unwrap();
    service.remove_sign_in_method(id, &wallet).await.unwrap();
    let settings: SignInSettings = storage
        .get(CF_SIGN_IN_SETTINGS, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(settings.removal_lease_until, None);
}
