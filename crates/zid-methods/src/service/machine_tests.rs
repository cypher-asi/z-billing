//! Machine sign-in replay protection, on one instance and across instances.

use std::sync::Arc;

use async_trait::async_trait;
use uuid::Uuid;
use zid_crypto::{
    canonicalize_challenge, canonicalize_identity_creation_message, current_timestamp,
    derive_identity_signing_keypair, derive_machine_keypair, generate_neural_key,
    generate_server_setup, sign_as_identity, sign_as_machine, MachineKeyCapabilities,
    MachineKeyPair, SignaturePurpose,
};
use zid_identity_core::{
    CreateIdentityRequest, EventPublisher, IdentityCore, IdentityCoreService, MachineKey,
    RevocationEvent,
};
use zid_policy::PolicyEngineImpl;
use zid_storage::EncryptedStorage;

use super::AuthMethodsService;
use crate::errors::AuthMethodsError;
use crate::types::{AuthResult, ChallengeRequest, ChallengeResponse};

struct NoEvents;

#[async_trait]
impl EventPublisher for NoEvents {
    async fn publish(&self, _event: RevocationEvent) -> zid_identity_core::Result<()> {
        Ok(())
    }
}

type Policy = PolicyEngineImpl<EncryptedStorage>;
type Identities = IdentityCoreService<Policy, NoEvents, EncryptedStorage>;
type Service = AuthMethodsService<Identities, Policy, EncryptedStorage>;

/// One server instance over `storage`.
fn service(storage: Arc<EncryptedStorage>) -> Arc<Service> {
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    let identities = Arc::new(
        IdentityCoreService::new(
            Arc::clone(&policy),
            Arc::new(NoEvents),
            Arc::clone(&storage),
        )
        .with_managed_keys(zid_identity_core::ManagedKeyring::new(1, [0x4d; 32])),
    );
    Arc::new(AuthMethodsService::new(
        identities,
        policy,
        storage,
        Arc::new(generate_server_setup()),
    ))
}

async fn postgres_service(url: &str) -> Arc<Service> {
    let config = zid_storage::testing::test_config(url);
    let cipher = zid_storage::testing::test_cipher();
    let storage = EncryptedStorage::postgres(&config, cipher).await.unwrap();
    service(Arc::new(storage))
}

/// A correctly signed request creating an identity with one machine, and
/// that machine's key pair.
fn identity_request() -> (CreateIdentityRequest, MachineKeyPair) {
    let neural_key = generate_neural_key().unwrap();
    let identity_id = Uuid::new_v4();
    let machine_id = Uuid::new_v4();
    let capabilities = MachineKeyCapabilities::FULL_DEVICE;
    let (identity_public_key, identity_key) =
        derive_identity_signing_keypair(&neural_key, &identity_id).unwrap();
    let keypair =
        derive_machine_keypair(&neural_key, &identity_id, &machine_id, 0, capabilities).unwrap();
    let machine_key = MachineKey {
        machine_id,
        identity_id,
        namespace_id: identity_id,
        public_key: keypair.public_key().to_bytes(),
        capabilities,
        epoch: 0,
        created_at: current_timestamp(),
        expires_at: None,
        last_used_at: None,
        device_name: "test-device".to_string(),
        device_platform: "test".to_string(),
        revoked: false,
        revoked_at: None,
    };
    let created_at = machine_key.created_at;
    let message = canonicalize_identity_creation_message(
        &identity_id,
        &identity_public_key,
        &machine_id,
        &machine_key.public_key,
        created_at,
    );
    let authorization_signature =
        sign_as_identity(&identity_key, SignaturePurpose::IdentityCreation, &message).unwrap();
    let request = CreateIdentityRequest {
        identity_id,
        identity_signing_public_key: identity_public_key,
        machine_key,
        authorization_signature,
        namespace_name: Some("test-namespace".to_string()),
        created_at,
    };
    (request, keypair)
}

/// Creates an identity with one machine and returns a correctly signed
/// login for that machine.
async fn signed_login(service: &Service) -> ChallengeResponse {
    let (request, keypair) = identity_request();
    let machine_id = request.machine_key.machine_id;
    service
        .identity_core
        .create_identity(request)
        .await
        .unwrap();

    let challenge = service
        .create_challenge(ChallengeRequest {
            machine_id,
            purpose: None,
        })
        .await
        .unwrap();
    let canonical = canonicalize_challenge(&challenge);
    ChallengeResponse {
        challenge_id: challenge.challenge_id,
        machine_id,
        signature: sign_as_machine(&keypair, SignaturePurpose::MachineChallenge, &canonical)
            .unwrap(),
    }
}

/// Runs copies of one signed login at once, spread round-robin over
/// `services`, and returns their results.
async fn race_copies(
    services: &[Arc<Service>],
    login: &ChallengeResponse,
    copies: usize,
) -> Vec<Result<AuthResult, AuthMethodsError>> {
    let attempts: Vec<_> = (0..copies)
        .map(|i| {
            let service = Arc::clone(&services[i % services.len()]);
            let login = login.clone();
            tokio::spawn(async move {
                service
                    .authenticate_machine(login, "127.0.0.1".to_string(), "test".to_string())
                    .await
            })
        })
        .collect();
    let mut results = Vec::with_capacity(copies);
    for attempt in attempts {
        results.push(attempt.await.unwrap());
    }
    results
}

/// Exactly one copy signed in; every other one was turned away as a used or
/// unknown challenge.
fn assert_one_winner(results: &[Result<AuthResult, AuthMethodsError>], login: &ChallengeResponse) {
    let winners: Vec<Uuid> = results
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .map(|r| r.machine_id)
        .collect();
    assert_eq!(winners, vec![login.machine_id]);
    for result in results.iter().filter(|r| r.is_err()) {
        assert!(
            matches!(
                result,
                Err(AuthMethodsError::ChallengeAlreadyUsed(id))
                    | Err(AuthMethodsError::ChallengeNotFound(id))
                    if *id == login.challenge_id
            ),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn a_signed_login_is_accepted_once() {
    let service = service(Arc::new(EncryptedStorage::open_test().unwrap()));
    let login = signed_login(&service).await;

    let mut results = race_copies(&[Arc::clone(&service)], &login, 1).await;
    results.extend(race_copies(&[service], &login, 1).await);
    assert_one_winner(&results, &login);
}

/// M1 regression: a machine of an identity disabled after it got its
/// challenge cannot sign in, and the policy engine sees the real status.
#[tokio::test]
async fn disabled_identity_cannot_sign_in_with_a_machine() {
    let service = service(Arc::new(EncryptedStorage::open_test().unwrap()));
    let login = signed_login(&service).await;
    let identity_id = service
        .identity_core
        .get_machine_key(login.machine_id)
        .await
        .unwrap()
        .identity_id;
    service
        .identity_core
        .disable_identity(identity_id)
        .await
        .unwrap();

    let result = service
        .authenticate_machine(login.clone(), "127.0.0.1".into(), "test".into())
        .await;
    assert!(
        matches!(result, Err(AuthMethodsError::IdentityNotActive { .. })),
        "{result:?}"
    );
    let challenge = service
        .create_challenge(ChallengeRequest {
            machine_id: login.machine_id,
            purpose: None,
        })
        .await;
    assert!(matches!(
        challenge,
        Err(AuthMethodsError::IdentityNotActive { .. })
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_copies_of_a_login_have_one_winner() {
    let service = service(Arc::new(EncryptedStorage::open_test().unwrap()));
    let login = signed_login(&service).await;

    let results = race_copies(&[service], &login, 16).await;
    assert_one_winner(&results, &login);
}

/// Two service instances with their own connection pools stand in for two
/// server processes sharing one Postgres database.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_copies_across_instances_have_one_winner() {
    let url = zid_storage::testing::fresh_database_url().await.unwrap();
    let first = postgres_service(&url).await;
    let second = postgres_service(&url).await;
    let login = signed_login(&first).await;

    let results = race_copies(&[first, second], &login, 16).await;
    assert_one_winner(&results, &login);
}
