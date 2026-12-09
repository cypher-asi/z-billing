//! JWT keys under the token-signing purpose key, and the move away from keys
//! sealed under the service master key.

use super::helpers::*;
use crate::*;
use std::sync::Arc;
use zid_storage::{EncryptedStorage, Storage, CF_SIGNING_KEYS};

/// Stands in for the service master key, which sealed JWT keys before the
/// token-signing purpose key existed.
const MASTER_KEY: [u8; 32] = [42u8; 32];
const TOKEN_SIGNING_KEY: [u8; 32] = [43u8; 32];

type Service = SessionService<EncryptedStorage, TestIdentityService, NoOpEventPublisher>;

struct World {
    storage: Arc<EncryptedStorage>,
    identity_core: Arc<TestIdentityService>,
    ids: (uuid::Uuid, uuid::Uuid, uuid::Uuid),
}

async fn world() -> World {
    let (storage, _dir) = create_test_storage();
    let identity_core = create_test_identity_service(storage.clone());
    let ids = create_test_identity_with_machine(&identity_core).await;
    World {
        storage,
        identity_core,
        ids,
    }
}

impl World {
    async fn service(&self, key: [u8; 32]) -> Service {
        create_session_service_with_key(self.storage.clone(), self.identity_core.clone(), key).await
    }

    async fn access_token(&self, service: &Service) -> String {
        let (identity_id, machine_id, namespace_id) = self.ids;
        service
            .create_session(identity_id, machine_id, namespace_id, vec![], vec![])
            .await
            .unwrap()
            .access_token
    }

    async fn stored_statuses(&self) -> Vec<(u64, KeyStatus)> {
        let mut keys: Vec<(u64, KeyStatus)> = self
            .storage
            .scan_all::<JwtSigningKey>(CF_SIGNING_KEYS)
            .await
            .unwrap()
            .into_iter()
            .map(|(_, key)| (key.epoch, key.status))
            .collect();
        keys.sort_by_key(|(epoch, _)| *epoch);
        keys
    }
}

fn kid(token: &str) -> String {
    jsonwebtoken::decode_header(token).unwrap().kid.unwrap()
}

async fn is_active(service: &Service, token: &str) -> bool {
    service
        .introspect_token(token.to_string(), None)
        .await
        .unwrap()
        .active
}

#[tokio::test]
async fn key_sealed_under_the_master_is_retired_and_its_tokens_still_verify() {
    let world = world().await;
    let legacy = world.service(MASTER_KEY).await;
    let old_token = world.access_token(&legacy).await;

    let current = world.service(TOKEN_SIGNING_KEY).await;
    assert!(is_active(&current, &old_token).await);
    let new_token = world.access_token(&current).await;
    assert_eq!(kid(&old_token), "key_epoch_0");
    assert_eq!(kid(&new_token), "key_epoch_1");
    assert!(is_active(&current, &new_token).await);
    assert_eq!(
        world.stored_statuses().await,
        vec![(0, KeyStatus::Rotating), (1, KeyStatus::Active)]
    );
}

#[tokio::test]
async fn restart_with_the_same_token_signing_key_keeps_the_key() {
    let world = world().await;
    let first = world.service(TOKEN_SIGNING_KEY).await;
    let token = world.access_token(&first).await;

    let restarted = world.service(TOKEN_SIGNING_KEY).await;
    assert!(is_active(&restarted, &token).await);
    assert_eq!(kid(&world.access_token(&restarted).await), "key_epoch_0");
    assert_eq!(world.stored_statuses().await, vec![(0, KeyStatus::Active)]);
}

#[tokio::test]
async fn instances_replacing_the_legacy_key_together_agree() {
    let world = world().await;
    world.service(MASTER_KEY).await;

    let (a, b) = tokio::join!(
        world.service(TOKEN_SIGNING_KEY),
        world.service(TOKEN_SIGNING_KEY)
    );
    let from_a = world.access_token(&a).await;
    let from_b = world.access_token(&b).await;
    assert!(is_active(&b, &from_a).await);
    assert!(is_active(&a, &from_b).await);
}
