//! API key issue, rotation and authentication.

use super::*;
use crate::traits::Integrations;
use crate::types::{RegisterServiceRequest, Scope};
use std::sync::Arc;
use zid_storage::EncryptedStorage;

async fn service_with_one_integration() -> (IntegrationsService<EncryptedStorage>, Uuid) {
    let service = IntegrationsService::new(Arc::new(EncryptedStorage::open_test().unwrap()));
    let request = RegisterServiceRequest {
        service_name: "api-key test".to_string(),
        namespace_filter: vec![],
        all_namespaces: true,
        scopes: vec![Scope::EventsMachineRevoked],
        webhook_config: None,
    };
    let service_id = service.register_service(request).await.unwrap();
    (service, service_id)
}

#[tokio::test]
async fn issued_key_authenticates_its_service() {
    let (service, service_id) = service_with_one_integration().await;
    let key = service.issue_api_key(service_id, 0).await.unwrap();
    assert!(key.starts_with(API_KEY_PREFIX));
    assert!(well_formed(&key));
    let found = service.authenticate_api_key(&key).await.unwrap();
    assert_eq!(found.service_id, service_id);
}

#[tokio::test]
async fn malformed_and_unknown_keys_are_refused() {
    let (service, service_id) = service_with_one_integration().await;
    let key = service.issue_api_key(service_id, 0).await.unwrap();
    let unknown = format!("{API_KEY_PREFIX}{}", base64_url_encode(&[7u8; 32]));
    let truncated = &key[..key.len() - 1];
    for presented in ["", "zid_sk_", "Bearer x", truncated, unknown.as_str()] {
        let err = service.authenticate_api_key(presented).await.unwrap_err();
        assert!(matches!(err, Error::InvalidApiKey), "{presented}: {err:?}");
    }
}

#[tokio::test]
async fn rotation_ends_the_old_key_after_the_grace() {
    let (service, service_id) = service_with_one_integration().await;
    let old = service.issue_api_key(service_id, 0).await.unwrap();
    let new = service.issue_api_key(service_id, 3600).await.unwrap();
    assert!(service.authenticate_api_key(&old).await.is_ok(), "in grace");
    assert!(service.authenticate_api_key(&new).await.is_ok());

    let newest = service.issue_api_key(service_id, 0).await.unwrap();
    for ended in [&old, &new] {
        let err = service.authenticate_api_key(ended).await.unwrap_err();
        assert!(matches!(err, Error::InvalidApiKey), "{err:?}");
    }
    assert!(service.authenticate_api_key(&newest).await.is_ok());
}

#[tokio::test]
async fn revoked_service_is_refused() {
    let (service, service_id) = service_with_one_integration().await;
    let key = service.issue_api_key(service_id, 0).await.unwrap();
    service.revoke_service(service_id).await.unwrap();
    let err = service.authenticate_api_key(&key).await.unwrap_err();
    assert!(matches!(err, Error::ServiceRevoked), "{err:?}");
    let err = service.issue_api_key(service_id, 0).await.unwrap_err();
    assert!(matches!(err, Error::ServiceRevoked), "{err:?}");
}

#[tokio::test]
async fn storage_never_holds_the_secret() {
    let (service, service_id) = service_with_one_integration().await;
    let key = service.issue_api_key(service_id, 0).await.unwrap();
    let rows: Vec<(Vec<u8>, ApiKeyRecord)> = service
        .storage
        .scan_all(CF_INTEGRATION_API_KEYS)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, bincode::serialize(&key_hash(&key)).unwrap());
}
