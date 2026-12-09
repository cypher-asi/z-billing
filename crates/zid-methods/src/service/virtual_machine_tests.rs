//! The login virtual machine: random id, owner checks, insert-only creation
//! and adoption of machines under the legacy derived id.

use async_trait::async_trait;
use opaque_ke::{ClientLogin, ClientLoginFinishParameters, ClientRegistration};
use opaque_ke::{ClientRegistrationFinishParameters, ClientRegistrationStartResult};
use std::sync::Arc;
use uuid::Uuid;
use zid_crypto::{current_timestamp, generate_server_setup, MachineKeyCapabilities};
use zid_crypto::{OpaqueServerSetup, ZeroAuthOpaque};
use zid_identity_core::{EventPublisher, IdentityCoreService, MachineKey, RevocationEvent};
use zid_policy::PolicyEngineImpl;
use zid_storage::column_families::{CF_LOGIN_VIRTUAL_MACHINES, CF_MACHINE_KEYS};
use zid_storage::{EncryptedStorage, Storage};

use super::email_test_support::TEST_CLIENT_IP;
use super::virtual_machine::legacy_virtual_machine_id;
use super::AuthMethodsService;
use crate::errors::AuthMethodsError;
use crate::types::*;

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

fn service() -> (Arc<Service>, Arc<EncryptedStorage>) {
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
    let setup: Arc<OpaqueServerSetup> = Arc::new(generate_server_setup());
    let service = AuthMethodsService::new(identities, policy, Arc::clone(&storage), setup);
    (Arc::new(service), storage)
}

/// A machine record of `owner` stored under `machine_id`.
async fn store_machine(
    storage: &EncryptedStorage,
    machine_id: Uuid,
    owner: Uuid,
    capabilities: MachineKeyCapabilities,
) {
    let machine = MachineKey {
        machine_id,
        identity_id: owner,
        namespace_id: owner,
        public_key: vec![1u8; 32],
        capabilities,
        epoch: 0,
        created_at: current_timestamp(),
        expires_at: None,
        last_used_at: None,
        device_name: "pre-created".to_string(),
        device_platform: "test".to_string(),
        revoked: false,
        revoked_at: None,
    };
    storage
        .put(CF_MACHINE_KEYS, &machine_id, &machine)
        .await
        .unwrap();
}

async fn machine(storage: &EncryptedStorage, machine_id: Uuid) -> MachineKey {
    storage
        .get(CF_MACHINE_KEYS, &machine_id)
        .await
        .unwrap()
        .unwrap()
}

async fn recorded(storage: &EncryptedStorage, identity_id: Uuid) -> Option<Uuid> {
    storage
        .get(CF_LOGIN_VIRTUAL_MACHINES, &identity_id)
        .await
        .unwrap()
}

async fn revoke(storage: &EncryptedStorage, machine_id: Uuid) {
    let mut revoked = machine(storage, machine_id).await;
    revoked.revoked = true;
    revoked.revoked_at = Some(current_timestamp());
    storage
        .put(CF_MACHINE_KEYS, &machine_id, &revoked)
        .await
        .unwrap();
}

/// The machine is a fresh login machine of `identity_id`.
async fn assert_login_machine(storage: &EncryptedStorage, machine_id: Uuid, identity_id: Uuid) {
    let stored = machine(storage, machine_id).await;
    assert_eq!(stored.identity_id, identity_id);
    assert_eq!(stored.capabilities, MachineKeyCapabilities::AUTHENTICATE);
    assert!(!stored.revoked);
}

#[tokio::test]
async fn login_machine_is_random_owned_and_reused() {
    let (service, storage) = service();
    let identity_id = Uuid::new_v4();
    let first = service.create_virtual_machine(identity_id).await.unwrap();
    let again = service.create_virtual_machine(identity_id).await.unwrap();

    assert_eq!(first, again);
    assert_ne!(first, legacy_virtual_machine_id(identity_id).unwrap());
    assert_eq!(recorded(&storage, identity_id).await, Some(first));
    assert_login_machine(&storage, first, identity_id).await;
}

/// H2 regression: an attacker who enrolled a machine under the victim's
/// computable legacy id gets neither the victim's sessions nor a way to
/// lock the victim out by revoking it.
#[tokio::test]
async fn foreign_machine_under_the_legacy_id_is_ignored() {
    let (service, storage) = service();
    let (victim, attacker) = (Uuid::new_v4(), Uuid::new_v4());
    let legacy_id = legacy_virtual_machine_id(victim).unwrap();
    let auth = MachineKeyCapabilities::AUTHENTICATE;
    store_machine(&storage, legacy_id, attacker, auth).await;

    let machine_id = service.create_virtual_machine(victim).await.unwrap();
    assert_ne!(machine_id, legacy_id);
    assert_login_machine(&storage, machine_id, victim).await;
    assert_eq!(machine(&storage, legacy_id).await.identity_id, attacker);

    revoke(&storage, legacy_id).await;
    let after = service.create_virtual_machine(victim).await.unwrap();
    assert_eq!(after, machine_id);
    assert_login_machine(&storage, after, victim).await;
}

#[tokio::test]
async fn own_legacy_machine_is_adopted_unless_unsafe() {
    let (service, storage) = service();
    let auth = MachineKeyCapabilities::AUTHENTICATE;
    let owner = Uuid::new_v4();
    let legacy_id = legacy_virtual_machine_id(owner).unwrap();
    store_machine(&storage, legacy_id, owner, auth).await;
    let adopted = service.create_virtual_machine(owner).await.unwrap();
    assert_eq!(adopted, legacy_id);
    assert_eq!(recorded(&storage, owner).await, Some(legacy_id));
    assert!(machine(&storage, legacy_id).await.last_used_at.is_some());

    let revoked_owner = Uuid::new_v4();
    let revoked_id = legacy_virtual_machine_id(revoked_owner).unwrap();
    store_machine(&storage, revoked_id, revoked_owner, auth).await;
    revoke(&storage, revoked_id).await;
    let fresh = service.create_virtual_machine(revoked_owner).await.unwrap();
    assert_ne!(fresh, revoked_id);

    let device_owner = Uuid::new_v4();
    let device_id = legacy_virtual_machine_id(device_owner).unwrap();
    let full = MachineKeyCapabilities::FULL_DEVICE;
    store_machine(&storage, device_id, device_owner, full).await;
    let fresh = service.create_virtual_machine(device_owner).await.unwrap();
    assert_ne!(fresh, device_id);
    assert_login_machine(&storage, fresh, device_owner).await;
}

#[tokio::test]
async fn revoked_login_machine_is_replaced() {
    let (service, storage) = service();
    let identity_id = Uuid::new_v4();
    let first = service.create_virtual_machine(identity_id).await.unwrap();
    revoke(&storage, first).await;

    let second = service.create_virtual_machine(identity_id).await.unwrap();
    assert_ne!(second, first);
    assert_eq!(recorded(&storage, identity_id).await, Some(second));
    assert_login_machine(&storage, second, identity_id).await;
    assert!(machine(&storage, first).await.revoked);
}

#[tokio::test]
async fn recorded_machine_of_another_identity_is_refused() {
    let (service, storage) = service();
    let (victim, attacker, machine_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let auth = MachineKeyCapabilities::AUTHENTICATE;
    store_machine(&storage, machine_id, attacker, auth).await;
    storage
        .put(CF_LOGIN_VIRTUAL_MACHINES, &victim, &machine_id)
        .await
        .unwrap();

    let refused = service.create_virtual_machine(victim).await;
    assert!(matches!(
        refused,
        Err(AuthMethodsError::MachineNotOwned { machine_id: m, identity_id: i })
            if m == machine_id && i == victim
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_first_sign_ins_share_one_machine() {
    let (service, storage) = service();
    let identity_id = Uuid::new_v4();
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let service = Arc::clone(&service);
        tasks.spawn(async move { service.create_virtual_machine(identity_id).await });
    }
    let mut ids = std::collections::BTreeSet::new();
    while let Some(joined) = tasks.join_next().await {
        ids.insert(joined.unwrap().unwrap());
    }
    let ids: Vec<Uuid> = ids.into_iter().collect();
    assert_eq!(ids.len(), 1, "{ids:?}");
    assert_eq!(recorded(&storage, identity_id).await, Some(ids[0]));
}

fn start_registration(password: &str) -> ClientRegistrationStartResult<ZeroAuthOpaque> {
    ClientRegistration::<ZeroAuthOpaque>::start(&mut rand::rngs::OsRng, password.as_bytes())
        .unwrap()
}

async fn email_sign_up(service: &Service, email: &str, password: &str) -> Uuid {
    let start = start_registration(password);
    let init = service
        .create_identity_via_email_init(EmailRegisterInitRequest {
            email: email.to_string(),
            registration_request: start.message.serialize().to_vec(),
        })
        .await
        .unwrap();
    let response = serde_json::from_slice(&init.registration_response).unwrap();
    let params = ClientRegistrationFinishParameters::default();
    let finish = start
        .state
        .finish(
            &mut rand::rngs::OsRng,
            password.as_bytes(),
            response,
            params,
        )
        .unwrap();
    let started = service
        .start_email_sign_up(EmailRegisterFinishRequest {
            email: email.to_string(),
            registration_upload: finish.message.serialize().to_vec(),
            namespace_name: None,
        })
        .await
        .unwrap();
    let (link, secret) = (started.email.unwrap(), started.pending_secret);
    service
        .verify_email(&link.token, Some(secret.expose()))
        .await
        .unwrap()
        .identity_id
}

async fn email_login(service: &Service, email: &str, password: &str) -> AuthResult {
    let mut rng = rand::rngs::OsRng;
    let start = ClientLogin::<ZeroAuthOpaque>::start(&mut rng, password.as_bytes()).unwrap();
    let init = service
        .email_login_init(
            EmailLoginInitRequest {
                email: email.to_string(),
                credential_request: start.message.serialize().to_vec(),
            },
            TEST_CLIENT_IP,
        )
        .await
        .unwrap();
    let response = serde_json::from_slice(&init.credential_response).unwrap();
    let params = ClientLoginFinishParameters::default();
    let finish = start
        .state
        .finish(&mut rng, password.as_bytes(), response, params)
        .unwrap();
    let request = EmailLoginFinishRequest {
        login_state_id: init.login_state_id,
        credential_finalization: finish.message.serialize().to_vec(),
    };
    let ip = "127.0.0.1".to_string();
    service
        .email_login_finish(request, ip, "test".into())
        .await
        .unwrap()
}

/// Email sign-in always lands on the identity's own login machine, even
/// when someone pre-created a machine under the legacy id.
#[tokio::test(flavor = "multi_thread")]
async fn email_login_uses_the_identitys_own_login_machine() {
    let (service, storage) = service();
    let identity_id = email_sign_up(&service, "vm@example.com", "vm password 1").await;
    let legacy_id = legacy_virtual_machine_id(identity_id).unwrap();
    let auth = MachineKeyCapabilities::AUTHENTICATE;
    store_machine(&storage, legacy_id, Uuid::new_v4(), auth).await;

    let first = email_login(&service, "vm@example.com", "vm password 1").await;
    let second = email_login(&service, "vm@example.com", "vm password 1").await;
    assert_eq!(first.identity_id, identity_id);
    assert_eq!(first.machine_id, second.machine_id);
    assert_ne!(first.machine_id, legacy_id);
    assert_login_machine(&storage, first.machine_id, identity_id).await;
}
