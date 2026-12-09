//! Signing-key rotation across instances and cleanup of expired rows.

use super::helpers::*;
use crate::*;
use std::time::{Duration, Instant};
use zid_storage::{Storage, CF_REFRESH_TOKENS, CF_SESSIONS, CF_SIGNING_KEYS};

fn later() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

async fn access_token(
    service: &SessionService<
        zid_storage::EncryptedStorage,
        TestIdentityService,
        NoOpEventPublisher,
    >,
    identity_core: &TestIdentityService,
) -> SessionTokens {
    let (identity_id, machine_id, namespace_id) =
        create_test_identity_with_machine(identity_core).await;
    service
        .create_session(
            identity_id,
            machine_id,
            namespace_id,
            vec!["AUTHENTICATE".to_string()],
            vec!["default".to_string()],
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn rotation_is_a_no_op_until_due() {
    let (storage, _dir) = create_test_storage();
    let identity_core = create_test_identity_service(storage.clone());
    let service = create_test_session_service(storage, identity_core).await;
    assert_eq!(service.rotate_signing_key_if_due(3600).await.unwrap(), None);
    let rotated = service.rotate_signing_key_if_due(0).await.unwrap();
    assert_eq!(rotated.as_deref(), Some("key_epoch_1"));
}

#[tokio::test]
async fn another_instance_sees_a_rotation_and_keeps_old_tokens_valid() {
    let (storage, _dir) = create_test_storage();
    let identity_core = create_test_identity_service(storage.clone());
    let first = create_test_session_service(storage.clone(), identity_core.clone()).await;
    let second = create_test_session_service(storage, identity_core.clone()).await;

    let old_tokens = access_token(&second, &identity_core).await;
    let new_kid = first.rotate_signing_key_if_due(0).await.unwrap().unwrap();
    let new_tokens = access_token(&first, &identity_core).await;
    let header = jsonwebtoken::decode_header(&new_tokens.access_token).unwrap();
    assert_eq!(header.kid.as_deref(), Some(new_kid.as_str()));

    // `second` has not reloaded yet: the unknown kid makes it reload.
    let new = second
        .introspect_token(new_tokens.access_token, None)
        .await
        .unwrap();
    assert!(new.active, "token signed with the new key");
    let old = first
        .introspect_token(old_tokens.access_token, None)
        .await
        .unwrap();
    assert!(
        old.active,
        "token signed with the previous key, within grace"
    );
    let jwks = second.get_jwks().await.unwrap();
    assert_eq!(jwks.keys.len(), 2);
}

/// Age every stored signing key by `secs`, as if it were created earlier.
async fn age_signing_keys(storage: &zid_storage::EncryptedStorage, secs: u64) {
    let keys: Vec<(Vec<u8>, JwtSigningKey)> = storage.scan_all(CF_SIGNING_KEYS).await.unwrap();
    let mut batch = storage.batch();
    for (key_bytes, mut key) in keys {
        key.created_at -= secs;
        batch
            .put_raw(
                CF_SIGNING_KEYS,
                key_bytes,
                bincode::serialize(&key).unwrap(),
            )
            .unwrap();
    }
    batch.commit().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn racing_scheduled_rotations_store_one_epoch() {
    let (storage, _dir) = create_test_storage();
    let identity_core = create_test_identity_service(storage.clone());
    let first = create_test_session_service(storage.clone(), identity_core.clone()).await;
    let second = create_test_session_service(storage.clone(), identity_core).await;
    age_signing_keys(&storage, 2 * 86_400).await;

    let (a, b) = tokio::join!(
        first.rotate_signing_key_if_due(86_400),
        second.rotate_signing_key_if_due(86_400)
    );
    let winners: Vec<String> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
    assert_eq!(winners, vec!["key_epoch_1".to_string()]);
    let keys: Vec<(Vec<u8>, JwtSigningKey)> = storage.scan_all(CF_SIGNING_KEYS).await.unwrap();
    let mut epochs: Vec<u64> = keys.iter().map(|(_, key)| key.epoch).collect();
    epochs.sort();
    assert_eq!(epochs, vec![0, 1]);
}

#[tokio::test]
async fn cleanup_removes_expired_rows_with_their_indexes() {
    let (storage, _dir) = create_test_storage();
    let identity_core = create_test_identity_service(storage.clone());
    let service = create_test_session_service(storage.clone(), identity_core.clone()).await;
    let live = access_token(&service, &identity_core).await;
    let revoked = access_token(&service, &identity_core).await;
    let family = service.get_session(revoked.session_id).await.unwrap();
    service
        .revoke_token_family(family.token_family_id)
        .await
        .unwrap();

    let now = current_timestamp();
    let stats = service.cleanup_expired(now, later(), 3600).await.unwrap();
    assert_eq!(
        (stats.sessions_removed, stats.refresh_tokens_removed),
        (0, 0)
    );
    assert!(stats.complete);

    // An hour on, the revoked token is past retention; a month on, all expire.
    let stats = service
        .cleanup_expired(now + 3601, later(), 3600)
        .await
        .unwrap();
    assert_eq!(
        (stats.sessions_removed, stats.refresh_tokens_removed),
        (0, 1)
    );
    let stats = service
        .cleanup_expired(now + 40 * 86_400, later(), 3600)
        .await
        .unwrap();
    assert_eq!(
        (stats.sessions_removed, stats.refresh_tokens_removed),
        (2, 1)
    );

    let sessions: Vec<(Vec<u8>, Session)> = storage.scan_all(CF_SESSIONS).await.unwrap();
    assert!(sessions.is_empty());
    let tokens: Vec<(Vec<u8>, RefreshTokenRecord)> =
        storage.scan_all(CF_REFRESH_TOKENS).await.unwrap();
    assert!(tokens.is_empty());
    for cf in [
        zid_storage::CF_SESSIONS_BY_IDENTITY,
        zid_storage::CF_REFRESH_TOKENS_BY_FAMILY,
    ] {
        let rows: Vec<(Vec<u8>, Vec<u8>)> = storage.scan_all(cf).await.unwrap();
        assert!(rows.is_empty(), "{cf} keeps {} rows", rows.len());
    }
    assert!(service.get_session(live.session_id).await.is_err());
}

#[tokio::test]
async fn cleanup_removes_signing_keys_past_their_grace() {
    let (storage, _dir) = create_test_storage();
    let identity_core = create_test_identity_service(storage.clone());
    let service = create_test_session_service(storage.clone(), identity_core).await;
    service.rotate_signing_key_if_due(0).await.unwrap();

    let now = current_timestamp();
    let stats = service.cleanup_expired(now, later(), 0).await.unwrap();
    assert_eq!(stats.signing_keys_removed, 0, "previous key still in grace");
    let stats = service
        .cleanup_expired(now + 86_400, later(), 0)
        .await
        .unwrap();
    assert_eq!(stats.signing_keys_removed, 1);
    let keys: Vec<(Vec<u8>, JwtSigningKey)> = storage.scan_all(CF_SIGNING_KEYS).await.unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].1.epoch, 1);
}
