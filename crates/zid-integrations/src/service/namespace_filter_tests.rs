//! Registration refuses an implicit "every namespace" grant.

use super::*;
use zid_storage::EncryptedStorage;

fn integrations() -> IntegrationsService<EncryptedStorage> {
    IntegrationsService::new(Arc::new(EncryptedStorage::open_test().unwrap()))
}

fn request(namespace_filter: Vec<Uuid>, all_namespaces: bool) -> RegisterServiceRequest {
    RegisterServiceRequest {
        service_name: "filter test".to_string(),
        namespace_filter,
        all_namespaces,
        scopes: vec![Scope::EventsMachineRevoked],
        webhook_config: None,
    }
}

#[tokio::test]
async fn invalid_filters_are_refused_at_registration() {
    let service = integrations();
    let cases = [
        ("empty filter, no flag", request(vec![], false)),
        ("flag and a list", request(vec![Uuid::new_v4()], true)),
        ("nil namespace", request(vec![Uuid::nil()], false)),
        ("marker in a list", request(vec![ALL_NAMESPACES], false)),
    ];
    for (case, request) in cases {
        let result = service.register_service(request).await;
        assert!(
            matches!(result, Err(Error::InvalidNamespaceFilter)),
            "{case}: {result:?}"
        );
    }
}

#[tokio::test]
async fn explicit_flag_grants_every_namespace() {
    let service = integrations();
    let service_id = service
        .register_service(request(vec![], true))
        .await
        .unwrap();
    let stored = service.get_service(service_id).await.unwrap();
    assert_eq!(stored.namespace_filter, vec![ALL_NAMESPACES]);
    assert!(stored.covers_namespace(Uuid::new_v4()));
}

#[tokio::test]
async fn explicit_list_grants_only_its_namespaces() {
    let service = integrations();
    let namespace_id = Uuid::new_v4();
    let service_id = service
        .register_service(request(vec![namespace_id], false))
        .await
        .unwrap();
    let stored = service.get_service(service_id).await.unwrap();
    assert!(!stored.has_all_namespaces());
    assert!(stored.covers_namespace(namespace_id));
    assert!(!stored.covers_namespace(Uuid::new_v4()));
}
