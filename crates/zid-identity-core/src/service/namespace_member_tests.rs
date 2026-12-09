//! Tests for namespace member management (Low 9a, 9c): requester rights
//! come before any target is read, and membership rows only change by
//! compare-and-swap.

use super::namespace_tests::{create_ns, create_test_identity, create_test_service, join};
use super::*;
use uuid::Uuid;

fn is_not_found(result: &Result<impl std::fmt::Debug>, namespace_id: Uuid) -> bool {
    matches!(result, Err(IdentityCoreError::NamespaceNotFound(id)) if *id == namespace_id)
}

#[tokio::test]
async fn owner_changes_a_role_but_not_its_own() {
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

    let updated = service
        .update_namespace_member_internal(namespace_id, member_id, NamespaceRole::Admin, owner_id)
        .await
        .unwrap();
    let own = service
        .update_namespace_member_internal(namespace_id, owner_id, NamespaceRole::Admin, owner_id)
        .await;

    assert_eq!(updated.role, NamespaceRole::Admin);
    assert!(matches!(own, Err(IdentityCoreError::CannotRemoveOwner)));
}

#[tokio::test]
async fn admin_cannot_promote_or_remove_admins() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let admin1 = create_test_identity(&service).await;
    let admin2 = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;
    join(
        &service,
        namespace_id,
        admin1,
        NamespaceRole::Admin,
        owner_id,
    )
    .await;
    join(
        &service,
        namespace_id,
        admin2,
        NamespaceRole::Admin,
        owner_id,
    )
    .await;

    let demote = service
        .update_namespace_member_internal(namespace_id, admin2, NamespaceRole::Member, admin1)
        .await;
    let remove = service
        .remove_namespace_member_internal(namespace_id, admin2, admin1)
        .await;

    for result in [demote.map(|_| ()), remove] {
        assert!(matches!(
            result,
            Err(IdentityCoreError::InsufficientPermissions { .. })
        ));
    }
}

#[tokio::test]
async fn members_are_removed_or_leave_but_the_owner_stays() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let removed = create_test_identity(&service).await;
    let leaver = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;
    join(
        &service,
        namespace_id,
        removed,
        NamespaceRole::Member,
        owner_id,
    )
    .await;
    join(
        &service,
        namespace_id,
        leaver,
        NamespaceRole::Member,
        owner_id,
    )
    .await;

    service
        .remove_namespace_member_internal(namespace_id, removed, owner_id)
        .await
        .unwrap();
    service
        .remove_namespace_member_internal(namespace_id, leaver, leaver)
        .await
        .unwrap();
    let owner = service
        .remove_namespace_member_internal(namespace_id, owner_id, owner_id)
        .await;

    for id in [removed, leaver] {
        let membership = service
            .get_namespace_membership_internal(id, namespace_id)
            .await
            .unwrap();
        assert!(membership.is_none());
        let listed = service.list_namespaces_internal(id).await.unwrap();
        assert!(listed.iter().all(|ns| ns.namespace_id != namespace_id));
    }
    assert!(matches!(owner, Err(IdentityCoreError::CannotRemoveOwner)));
}

/// 9a: a non-member gets the same answer for a target that is a member and
/// one that is not; a plain member is refused before any target is read.
#[tokio::test]
async fn requester_rights_are_checked_before_the_target() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let member_id = create_test_identity(&service).await;
    let outsider = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;
    join(
        &service,
        namespace_id,
        member_id,
        NamespaceRole::Member,
        owner_id,
    )
    .await;

    for target in [owner_id, Uuid::new_v4()] {
        let update = service
            .update_namespace_member_internal(namespace_id, target, NamespaceRole::Admin, outsider)
            .await;
        let remove = service
            .remove_namespace_member_internal(namespace_id, target, outsider)
            .await;
        assert!(is_not_found(&update, namespace_id), "{update:?}");
        assert!(is_not_found(&remove, namespace_id), "{remove:?}");

        let by_member = service
            .update_namespace_member_internal(
                namespace_id,
                target,
                NamespaceRole::Member,
                member_id,
            )
            .await;
        assert!(matches!(
            by_member,
            Err(IdentityCoreError::InsufficientPermissions { .. })
        ));
    }
}

/// 9c: a role change computed before a concurrent removal fails and does
/// not bring the membership back.
#[tokio::test]
async fn update_racing_remove_leaves_no_membership() {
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
    let read_by_update = service
        .get_namespace_membership_internal(member_id, namespace_id)
        .await
        .unwrap()
        .unwrap();

    service
        .remove_namespace_member_internal(namespace_id, member_id, owner_id)
        .await
        .unwrap();
    let promoted = IdentityNamespaceMembership {
        role: NamespaceRole::Admin,
        ..read_by_update.clone()
    };
    let result = service
        .swap_membership(&read_by_update, Some(&promoted))
        .await;

    assert!(matches!(
        result,
        Err(IdentityCoreError::ConcurrentUpdate { .. })
    ));
    let membership = service
        .get_namespace_membership_internal(member_id, namespace_id)
        .await
        .unwrap();
    assert!(membership.is_none());
}
