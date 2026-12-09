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
use zid_storage::column_families::CF_EMAIL_TOKENS_BY_ADDRESS;
use zid_storage::{EncryptedStorage, Storage};

use super::AuthMethodsService;
use crate::email_token::{
    address_pace_key, ActiveEmailToken, EmailTokenPurpose, IssuedEmailToken,
    EMAIL_TOKEN_COOLDOWN_SECS,
};
use crate::pending_sign_up::PendingSignUpSecret;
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

/// The email a started sign-up sent and the secret its client kept.
pub(super) struct SignUpLink {
    pub(super) sent: IssuedEmailToken,
    pub(super) secret: PendingSignUpSecret,
}

impl SignUpLink {
    /// Open the link from the client that started the sign-up.
    pub(super) async fn open(&self, service: &Service) -> crate::Result<VerifiedEmail> {
        let secret = Some(self.secret.expose());
        service.verify_email(&self.sent.token, secret).await
    }
}

/// Start an email sign-up; returns the email it sends, if any.
pub(super) async fn start_sign_up(
    service: &Service,
    email: &str,
    password: &str,
) -> crate::Result<Option<SignUpLink>> {
    let request = sign_up_request(service, email, password).await?;
    let started = service.start_email_sign_up(request).await?;
    Ok(started.email.map(|sent| SignUpLink {
        sent,
        secret: started.pending_secret,
    }))
}

/// Let the next sign-up email to `email` go out, as once the address's
/// cooldown has passed.
pub(super) async fn end_sign_up_cooldown(storage: &EncryptedStorage, email: &str) {
    let key = address_pace_key(EmailTokenPurpose::CompleteSignUp, email);
    let slot: Option<ActiveEmailToken> =
        storage.get(CF_EMAIL_TOKENS_BY_ADDRESS, &key).await.unwrap();
    let mut slot = slot.expect("a sign-up email was sent");
    slot.issued_at -= EMAIL_TOKEN_COOLDOWN_SECS;
    storage
        .put(CF_EMAIL_TOKENS_BY_ADDRESS, &key, &slot)
        .await
        .unwrap();
}

/// Sign up and open the emailed link; returns the new identity.
pub(super) async fn verified_sign_up(service: &Service, email: &str, password: &str) -> Uuid {
    let link = start_sign_up(service, email, password)
        .await
        .unwrap()
        .unwrap();
    link.open(service).await.unwrap().identity_id
}

/// Whether `password` logs in as `email`; returns the identity if so.
pub(super) async fn login(service: &Service, email: &str, password: &str) -> Option<Uuid> {
    let (login_state_id, finalization) = start_login(service, email, password, TEST_CLIENT_IP)
        .await
        .unwrap();
    let credential = service
        .finish_opaque_login(login_state_id, &finalization?)
        .await
        .ok()?;
    Some(credential.identity_id)
}

/// Login step 1 for `email` from `ip`, and the client's finalization with
/// `password`: `None` when the client cannot finish (wrong password, or
/// the server answered without the password file).
pub(super) async fn start_login(
    service: &Service,
    email: &str,
    password: &str,
    ip: &str,
) -> crate::Result<(Uuid, Option<Vec<u8>>)> {
    let mut rng = rand::rngs::OsRng;
    let start = ClientLogin::<ZeroAuthOpaque>::start(&mut rng, password.as_bytes()).unwrap();
    let request = EmailLoginInitRequest {
        email: email.to_string(),
        credential_request: start.message.serialize().to_vec(),
    };
    let init = service.email_login_init(request, ip).await?;
    let response = serde_json::from_slice(&init.credential_response).unwrap();
    let params = ClientLoginFinishParameters::default();
    let finish = start
        .state
        .finish(&mut rng, password.as_bytes(), response, params);
    let finalization = finish.ok().map(|f| f.message.serialize().to_vec());
    Ok((init.login_state_id, finalization))
}

/// Client IP the tests act from.
pub(super) const TEST_CLIENT_IP: &str = "203.0.113.7";

/// Finish a password reset as the server does (prepare, then apply);
/// returns the identity.
pub(super) async fn finish_reset(
    service: &Service,
    token: &str,
    upload: &[u8],
) -> crate::Result<Uuid> {
    let update = service.password_reset_prepare(token, upload).await?;
    let identity_id = update.identity_id();
    service
        .apply_password_update(update, TEST_CLIENT_IP)
        .await?;
    Ok(identity_id)
}
