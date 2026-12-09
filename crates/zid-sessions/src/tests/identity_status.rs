//! M1 regression: a disabled identity gets no new tokens, by login or by
//! refresh, so verifiers that only check JWKS never see one.

use super::helpers::*;
use crate::*;
use zid_identity_core::IdentityCore;

fn caps() -> Vec<String> {
    vec!["AUTHENTICATE".to_string()]
}

fn scope() -> Vec<String> {
    vec!["default".to_string()]
}

#[tokio::test]
async fn disabled_identity_cannot_create_a_session() {
    let (storage, _temp_dir) = create_test_storage();
    let identity_core = create_test_identity_service(storage.clone());
    let sessions = create_test_session_service(storage.clone(), identity_core.clone()).await;
    let (identity_id, machine_id, namespace_id) =
        create_test_identity_with_machine(&identity_core).await;

    identity_core.disable_identity(identity_id).await.unwrap();

    let result = sessions
        .create_session(identity_id, machine_id, namespace_id, caps(), scope())
        .await;
    assert!(matches!(result, Err(SessionError::IdentityNotActive)));
}

#[tokio::test]
async fn disabled_identity_cannot_refresh_a_session() {
    let (storage, _temp_dir) = create_test_storage();
    let identity_core = create_test_identity_service(storage.clone());
    let sessions = create_test_session_service(storage.clone(), identity_core.clone()).await;
    let (identity_id, machine_id, namespace_id) =
        create_test_identity_with_machine(&identity_core).await;
    let tokens = sessions
        .create_session(identity_id, machine_id, namespace_id, caps(), scope())
        .await
        .unwrap();

    identity_core.disable_identity(identity_id).await.unwrap();

    let result = sessions
        .refresh_session(tokens.refresh_token, tokens.session_id, machine_id)
        .await;
    assert!(matches!(result, Err(SessionError::IdentityNotActive)));
}

#[tokio::test]
async fn re_enabled_identity_can_create_sessions_again() {
    let (storage, _temp_dir) = create_test_storage();
    let identity_core = create_test_identity_service(storage.clone());
    let sessions = create_test_session_service(storage.clone(), identity_core.clone()).await;
    let (identity_id, machine_id, namespace_id) =
        create_test_identity_with_machine(&identity_core).await;

    identity_core.disable_identity(identity_id).await.unwrap();
    identity_core.enable_identity(identity_id).await.unwrap();

    let result = sessions
        .create_session(identity_id, machine_id, namespace_id, caps(), scope())
        .await;
    assert!(result.is_ok(), "{result:?}");
}
