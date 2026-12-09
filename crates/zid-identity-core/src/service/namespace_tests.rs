//! Tests for namespace CRUD and member management (Low 9a, 9c, 9d).

use super::*;
use crate::traits::mocks::MockEventPublisher;
use std::sync::Arc;
use uuid::Uuid;
use zid_policy::PolicyEngineImpl;
use zid_storage::{EncryptedStorage, CF_NAMESPACES};

pub(super) type Service =
    IdentityCoreService<PolicyEngineImpl<EncryptedStorage>, MockEventPublisher, EncryptedStorage>;

pub(super) fn create_test_service() -> Service {
    let storage = Arc::new(EncryptedStorage::open_test().unwrap());
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    IdentityCoreService::new(policy, Arc::new(MockEventPublisher), storage)
}

pub(super) async fn create_test_identity(service: &Service) -> Uuid {
    let request = super::test_support::create_identity_request();
    let identity_id = request.identity_id;
    service.create_identity_internal(request).await.unwrap();
    identity_id
}

/// A new namespace owned by `owner`; returns its ID.
pub(super) async fn create_ns(service: &Service, owner: Uuid) -> Uuid {
    service
        .create_namespace_internal("Test".to_string(), owner)
        .await
        .unwrap()
        .namespace_id
}

/// Invite `identity_id` with `role` on behalf of `inviter` and accept.
pub(super) async fn join(
    service: &Service,
    namespace_id: Uuid,
    identity_id: Uuid,
    role: NamespaceRole,
    inviter: Uuid,
) {
    service
        .invite_namespace_member_internal(namespace_id, identity_id, role, inviter)
        .await
        .unwrap();
    service
        .accept_namespace_invite_internal(namespace_id, identity_id)
        .await
        .unwrap();
}

fn is_not_found(result: &Result<impl std::fmt::Debug>, namespace_id: Uuid) -> bool {
    matches!(result, Err(IdentityCoreError::NamespaceNotFound(id)) if *id == namespace_id)
}

// ========================================================================
// Namespace CRUD
// ========================================================================

#[tokio::test]
async fn create_picks_a_fresh_id_and_makes_the_owner_a_member() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;

    let first = service
        .create_namespace_internal("Team".to_string(), owner_id)
        .await
        .unwrap();
    let second = service
        .create_namespace_internal("Team".to_string(), owner_id)
        .await
        .unwrap();

    assert_ne!(first.namespace_id, second.namespace_id);
    assert_ne!(first.namespace_id, owner_id);
    assert_eq!(first.owner_identity_id, owner_id);
    assert!(first.active);
    let membership = service
        .get_namespace_membership_internal(owner_id, first.namespace_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(membership.role, NamespaceRole::Owner);
}

#[tokio::test]
async fn list_namespaces_returns_personal_and_created() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    create_ns(&service, owner_id).await;
    create_ns(&service, owner_id).await;

    let namespaces = service.list_namespaces_internal(owner_id).await.unwrap();

    assert_eq!(namespaces.len(), 3);
    assert!(namespaces.iter().any(|ns| ns.namespace_id == owner_id));
}

#[tokio::test]
async fn only_the_owner_renames() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let admin_id = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;
    join(
        &service,
        namespace_id,
        admin_id,
        NamespaceRole::Admin,
        owner_id,
    )
    .await;

    let renamed = service
        .update_namespace_internal(namespace_id, "New".to_string(), owner_id)
        .await
        .unwrap();
    let by_admin = service
        .update_namespace_internal(namespace_id, "Mine".to_string(), admin_id)
        .await;

    assert_eq!(renamed.name, "New");
    assert!(matches!(
        by_admin,
        Err(IdentityCoreError::InsufficientPermissions { .. })
    ));
}

#[tokio::test]
async fn deactivate_and_reactivate() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;

    service
        .deactivate_namespace_internal(namespace_id, owner_id)
        .await
        .unwrap();
    assert!(
        !service
            .get_namespace_internal(namespace_id)
            .await
            .unwrap()
            .active
    );

    service
        .reactivate_namespace_internal(namespace_id, owner_id)
        .await
        .unwrap();
    assert!(
        service
            .get_namespace_internal(namespace_id)
            .await
            .unwrap()
            .active
    );
}

/// 9a: a non-member gets the same answer for a namespace that exists and
/// one that does not, whatever it tries.
#[tokio::test]
async fn non_member_cannot_tell_a_namespace_exists() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let outsider = create_test_identity(&service).await;
    let existing = create_ns(&service, owner_id).await;
    let missing = Uuid::new_v4();

    for ns in [existing, missing] {
        let s = &service;
        assert!(is_not_found(
            &s.get_namespace_as_member_internal(ns, outsider).await,
            ns
        ));
        assert!(is_not_found(
            &s.update_namespace_internal(ns, "x".into(), outsider).await,
            ns
        ));
        assert!(is_not_found(
            &s.deactivate_namespace_internal(ns, outsider).await,
            ns
        ));
        assert!(is_not_found(
            &s.reactivate_namespace_internal(ns, outsider).await,
            ns
        ));
        assert!(is_not_found(
            &s.delete_namespace_internal(ns, outsider).await,
            ns
        ));
        assert!(is_not_found(
            &s.list_namespace_members_internal(ns, outsider).await,
            ns
        ));
    }
}

/// 9a: an inactive namespace is invisible to members other than its owner.
#[tokio::test]
async fn inactive_namespace_is_only_visible_to_its_owner() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let member_id = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;
    join(
        &service,
        namespace_id,
        member_id,
        NamespaceRole::Member,
        owner_id,
    )
    .await;
    service
        .deactivate_namespace_internal(namespace_id, owner_id)
        .await
        .unwrap();

    let member_view = service
        .get_namespace_as_member_internal(namespace_id, member_id)
        .await;
    let member_list = service.list_namespaces_internal(member_id).await.unwrap();
    let owner_members = service
        .list_namespace_members_internal(namespace_id, owner_id)
        .await;

    assert!(is_not_found(&member_view, namespace_id));
    assert!(member_list.iter().all(|ns| ns.namespace_id != namespace_id));
    assert!(matches!(
        owner_members,
        Err(IdentityCoreError::NamespaceNotActive(_))
    ));
}

/// 9d: delete leaves a tombstone; the namespace is gone for everyone and
/// its ID can never be taken again, not even as a personal namespace.
#[tokio::test]
async fn deleted_namespace_leaves_a_tombstone_and_its_id_is_never_reused() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;

    service
        .delete_namespace_internal(namespace_id, owner_id)
        .await
        .unwrap();

    let stored: Namespace = service
        .storage
        .get(CF_NAMESPACES, &namespace_id)
        .await
        .unwrap()
        .unwrap();
    assert!(stored.is_deleted() && !stored.active);
    assert!(is_not_found(
        &service.get_namespace_internal(namespace_id).await,
        namespace_id
    ));
    let listed = service.list_namespaces_internal(owner_id).await.unwrap();
    assert!(listed.iter().all(|ns| ns.namespace_id != namespace_id));

    let (request, _) =
        super::test_support::create_identity_request_for(namespace_id, Uuid::new_v4());
    let reuse = service.create_identity_internal(request).await;
    assert!(matches!(
        reuse,
        Err(IdentityCoreError::NamespaceAlreadyExists(id)) if id == namespace_id
    ));
}

#[tokio::test]
async fn delete_with_members_is_refused_and_keeps_the_namespace_active() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let member_id = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;
    join(
        &service,
        namespace_id,
        member_id,
        NamespaceRole::Member,
        owner_id,
    )
    .await;

    let result = service
        .delete_namespace_internal(namespace_id, owner_id)
        .await;

    assert!(matches!(
        result,
        Err(IdentityCoreError::NamespaceHasMembers(_))
    ));
    assert!(
        service
            .get_namespace_internal(namespace_id)
            .await
            .unwrap()
            .active
    );
}

/// 9d: the personal namespace can be neither deleted nor deactivated.
#[tokio::test]
async fn personal_namespace_cannot_be_deleted_or_deactivated() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;

    let delete = service.delete_namespace_internal(owner_id, owner_id).await;
    let deactivate = service
        .deactivate_namespace_internal(owner_id, owner_id)
        .await;

    assert!(matches!(delete, Err(IdentityCoreError::PersonalNamespace(id)) if id == owner_id));
    assert!(matches!(deactivate, Err(IdentityCoreError::PersonalNamespace(id)) if id == owner_id));
    let personal = service.get_namespace_internal(owner_id).await.unwrap();
    assert!(personal.active && !personal.is_deleted());
}
