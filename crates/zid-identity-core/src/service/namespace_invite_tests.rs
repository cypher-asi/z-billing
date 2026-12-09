//! Tests for namespace invites (Low 9a): nobody becomes a member without
//! accepting, and inviting reveals nothing about the invited identity.

use super::namespace_tests::{create_ns, create_test_identity, create_test_service, join};
use super::*;
use std::time::{Duration, Instant};
use uuid::Uuid;
use zid_storage::CF_NAMESPACE_INVITES;

async fn membership(
    service: &super::namespace_tests::Service,
    identity_id: Uuid,
    namespace_id: Uuid,
) -> Option<IdentityNamespaceMembership> {
    service
        .get_namespace_membership_internal(identity_id, namespace_id)
        .await
        .unwrap()
}

#[tokio::test]
async fn member_is_only_created_on_accept() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let invitee = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;

    let invite = service
        .invite_namespace_member_internal(namespace_id, invitee, NamespaceRole::Admin, owner_id)
        .await
        .unwrap();
    assert_eq!(invite.invited_by, owner_id);
    assert_eq!(
        invite.expires_at - invite.created_at,
        NAMESPACE_INVITE_TTL_SECS
    );
    assert!(membership(&service, invitee, namespace_id).await.is_none());
    let pending = service
        .list_namespace_invites_internal(invitee)
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].0, invite);

    let joined = service
        .accept_namespace_invite_internal(namespace_id, invitee)
        .await
        .unwrap();

    assert_eq!(joined.role, NamespaceRole::Admin);
    assert!(membership(&service, invitee, namespace_id).await.is_some());
    assert!(service
        .list_namespace_invites_internal(invitee)
        .await
        .unwrap()
        .is_empty());
}

/// Inviting an identity that does not exist answers like inviting one that
/// does, and stores nothing that makes anyone a member.
#[tokio::test]
async fn unknown_targets_are_answered_like_known_ones() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let known = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;

    for target in [known, Uuid::new_v4()] {
        let invite = service
            .invite_namespace_member_internal(namespace_id, target, NamespaceRole::Member, owner_id)
            .await
            .unwrap();
        assert_eq!(invite.identity_id, target);
        assert!(membership(&service, target, namespace_id).await.is_none());
    }
}

/// A non-member gets the same answer for an existing and a missing target,
/// and for an existing and a missing namespace.
#[tokio::test]
async fn non_member_gets_the_same_answer_for_any_target() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let outsider = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;

    for ns in [namespace_id, Uuid::new_v4()] {
        for target in [owner_id, Uuid::new_v4()] {
            let result = service
                .invite_namespace_member_internal(ns, target, NamespaceRole::Member, outsider)
                .await;
            assert!(
                matches!(result, Err(IdentityCoreError::NamespaceNotFound(id)) if id == ns),
                "{result:?}"
            );
        }
    }
}

#[tokio::test]
async fn invite_rights_follow_the_role() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let admin_id = create_test_identity(&service).await;
    let member_id = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;
    join(
        &service,
        namespace_id,
        admin_id,
        NamespaceRole::Admin,
        owner_id,
    )
    .await;
    join(
        &service,
        namespace_id,
        member_id,
        NamespaceRole::Member,
        owner_id,
    )
    .await;
    let target = Uuid::new_v4();

    let cases = [
        (member_id, NamespaceRole::Member, false),
        (admin_id, NamespaceRole::Admin, false),
        (owner_id, NamespaceRole::Owner, false),
        (admin_id, NamespaceRole::Member, true),
        (owner_id, NamespaceRole::Admin, true),
    ];
    for (requester, role, allowed) in cases {
        let result = service
            .invite_namespace_member_internal(namespace_id, target, role, requester)
            .await;
        assert_eq!(
            result.is_ok(),
            allowed,
            "{role:?} by {requester}: {result:?}"
        );
        if !allowed {
            assert!(matches!(
                result,
                Err(IdentityCoreError::InsufficientPermissions { .. })
            ));
        }
    }
}

#[tokio::test]
async fn inviting_an_existing_member_is_refused() {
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

    let existing = service
        .invite_namespace_member_internal(namespace_id, member_id, NamespaceRole::Member, owner_id)
        .await;
    assert!(matches!(
        existing,
        Err(IdentityCoreError::MemberAlreadyExists { .. })
    ));
}

#[tokio::test]
async fn declined_missing_and_expired_invites_cannot_be_accepted() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let invitee = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;
    let invite = service
        .invite_namespace_member_internal(namespace_id, invitee, NamespaceRole::Member, owner_id)
        .await
        .unwrap();

    service
        .decline_namespace_invite_internal(namespace_id, invitee)
        .await
        .unwrap();
    let after_decline = service
        .accept_namespace_invite_internal(namespace_id, invitee)
        .await;

    let expired = NamespaceInvite {
        expires_at: current_timestamp() - 1,
        ..invite
    };
    let key = (invitee, namespace_id);
    service
        .storage
        .put(CF_NAMESPACE_INVITES, &key, &expired)
        .await
        .unwrap();
    let after_expiry = service
        .accept_namespace_invite_internal(namespace_id, invitee)
        .await;

    for result in [after_decline, after_expiry] {
        assert!(matches!(
            result,
            Err(IdentityCoreError::InviteNotFound { .. })
        ));
    }
    assert!(membership(&service, invitee, namespace_id).await.is_none());
}

/// A non-active identity cannot join, even with a valid invite.
#[tokio::test]
async fn non_active_identity_cannot_accept() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let invitee = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;
    service
        .invite_namespace_member_internal(namespace_id, invitee, NamespaceRole::Member, owner_id)
        .await
        .unwrap();
    service.disable_identity_internal(invitee).await.unwrap();

    let result = service
        .accept_namespace_invite_internal(namespace_id, invitee)
        .await;

    assert!(matches!(
        result,
        Err(IdentityCoreError::IdentityNotActive { .. })
    ));
    assert!(membership(&service, invitee, namespace_id).await.is_none());
}

/// An invite from an admin who has since been removed is void.
#[tokio::test]
async fn invite_from_a_removed_inviter_is_void() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let admin_id = create_test_identity(&service).await;
    let invitee = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;
    join(
        &service,
        namespace_id,
        admin_id,
        NamespaceRole::Admin,
        owner_id,
    )
    .await;
    service
        .invite_namespace_member_internal(namespace_id, invitee, NamespaceRole::Member, admin_id)
        .await
        .unwrap();
    service
        .remove_namespace_member_internal(namespace_id, admin_id, owner_id)
        .await
        .unwrap();

    let result = service
        .accept_namespace_invite_internal(namespace_id, invitee)
        .await;

    assert!(matches!(
        result,
        Err(IdentityCoreError::InviteNotFound { .. })
    ));
    assert!(membership(&service, invitee, namespace_id).await.is_none());
}

/// A membership written while the namespace was being deleted is taken
/// back out, so delete never leaves members on a deleted ID.
#[tokio::test]
async fn membership_written_into_a_closing_namespace_is_rolled_back() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let invitee = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;
    let joining = IdentityNamespaceMembership {
        identity_id: invitee,
        namespace_id,
        role: NamespaceRole::Member,
        joined_at: current_timestamp(),
    };

    service
        .delete_namespace_internal(namespace_id, owner_id)
        .await
        .unwrap();
    service.insert_membership(&joining).await.unwrap();
    let result = service.confirm_namespace_still_active(&joining).await;

    assert!(matches!(
        result,
        Err(IdentityCoreError::NamespaceNotFound(id)) if id == namespace_id
    ));
    assert!(membership(&service, invitee, namespace_id).await.is_none());
}

#[tokio::test]
async fn cleanup_removes_only_expired_invites() {
    let service = create_test_service();
    let owner_id = create_test_identity(&service).await;
    let namespace_id = create_ns(&service, owner_id).await;
    let (fresh, stale) = (Uuid::new_v4(), Uuid::new_v4());
    for target in [fresh, stale] {
        service
            .invite_namespace_member_internal(namespace_id, target, NamespaceRole::Member, owner_id)
            .await
            .unwrap();
    }
    let stale_key = (stale, namespace_id);
    let stale_invite: NamespaceInvite = service
        .storage
        .get(CF_NAMESPACE_INVITES, &stale_key)
        .await
        .unwrap()
        .unwrap();
    let expired = NamespaceInvite {
        expires_at: 1,
        ..stale_invite
    };
    service
        .storage
        .put(CF_NAMESPACE_INVITES, &stale_key, &expired)
        .await
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(30);
    let report = service
        .cleanup_expired_namespace_invites(current_timestamp(), deadline)
        .await
        .unwrap();

    assert_eq!(report.removed, 1);
    assert!(report.complete);
    let fresh_left: Option<NamespaceInvite> = service
        .storage
        .get(CF_NAMESPACE_INVITES, &(fresh, namespace_id))
        .await
        .unwrap();
    assert!(fresh_left.is_some());
}
