//! Service setup and OPAQUE client steps shared by the email tests.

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
use zid_storage::EncryptedStorage;

use super::AuthMethodsService;
use crate::email_token::IssuedEmailToken;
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

pub(super) fn service_over(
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

/// Sign-up step 2 request for `email` with `password` (runs step 1).
pub(super) async fn sign_up_request(
    service: &Service,
    email: &str,
    password: &str,
) -> crate::Result<EmailRegisterFinishRequest> {
    let start = start_registration(password);
    let response = service
        .create_identity_via_email_init(EmailRegisterInitRequest {
            email: email.to_string(),
            registration_request: start.message.serialize().to_vec(),
        })
        .await?;
    Ok(EmailRegisterFinishRequest {
        email: email.to_string(),
        registration_upload: finish_registration(start, password, &response),
        namespace_name: None,
    })
}

/// Start an email sign-up; returns the email it sends, if any.
pub(super) async fn start_sign_up(
    service: &Service,
    email: &str,
    password: &str,
) -> crate::Result<Option<IssuedEmailToken>> {
    let request = sign_up_request(service, email, password).await?;
    service.start_email_sign_up(request).await
}

/// Sign up and open the emailed link; returns the new identity.
pub(super) async fn verified_sign_up(service: &Service, email: &str, password: &str) -> Uuid {
    let link = start_sign_up(service, email, password)
        .await
        .unwrap()
        .unwrap();
    service.verify_email(&link.token).await.unwrap().identity_id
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
