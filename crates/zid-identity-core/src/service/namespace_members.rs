//! Namespace members: list, change role, remove.
//!
//! Every operation first loads the requester's own membership (see
//! `namespace.rs`), then checks the requester's role, and only then reads
//! the target, so a non-member learns nothing about who belongs to a
//! namespace. Membership rows change only by compare-and-swap against the
//! row read, so a role change racing a removal cannot bring the removed
//! membership back.

use crate::{errors::*, traits::EventPublisher, types::*};
use tracing::info;
use uuid::Uuid;
use zid_policy::PolicyEngine;
use zid_storage::{Storage, CF_IDENTITY_NAMESPACE_MEMBERSHIPS, CF_NAMESPACES_BY_IDENTITY};

use super::namespace::can_manage_members;
use super::IdentityCoreService;

fn insufficient(role: NamespaceRole, action: &str) -> IdentityCoreError {
    IdentityCoreError::InsufficientPermissions {
        role,
        action: action.to_string(),
    }
}

/// Refuse a role change by `requester` to `new_role`, before any target is
/// read.
fn check_role_change(requester: NamespaceRole, new_role: NamespaceRole) -> Result<()> {
    if !can_manage_members(requester) {
        return Err(insufficient(requester, "update member role"));
    }
    if new_role == NamespaceRole::Owner {
        return Err(insufficient(requester, "promote to Owner"));
    }
    if requester == NamespaceRole::Admin && new_role == NamespaceRole::Admin {
        return Err(insufficient(requester, "promote to Admin"));
    }
    Ok(())
}

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    /// List all members of a namespace the requester belongs to.
    pub(crate) async fn list_namespace_members_internal(
        &self,
        namespace_id: Uuid,
        requester_id: Uuid,
    ) -> Result<Vec<IdentityNamespaceMembership>> {
        self.active_namespace_for_member(namespace_id, requester_id)
            .await?;
        self.scan_namespace_members(namespace_id).await
    }

    /// Change a member's role (owner, or admin for plain members).
    pub(crate) async fn update_namespace_member_internal(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
        new_role: NamespaceRole,
        requester_id: Uuid,
    ) -> Result<IdentityNamespaceMembership> {
        let (_, requester) = self
            .active_namespace_for_member(namespace_id, requester_id)
            .await?;
        check_role_change(requester.role, new_role)?;

        let current = self.member(identity_id, namespace_id).await?;
        if current.role == NamespaceRole::Owner {
            return Err(IdentityCoreError::CannotRemoveOwner);
        }
        if requester.role == NamespaceRole::Admin && current.role == NamespaceRole::Admin {
            return Err(insufficient(requester.role, "modify Admin role"));
        }

        let updated = IdentityNamespaceMembership {
            role: new_role,
            ..current.clone()
        };
        self.swap_membership(&current, Some(&updated)).await?;

        info!(%identity_id, %namespace_id, role = ?new_role, %requester_id, "Member role updated");
        Ok(updated)
    }

    /// Remove a member (owner/admin), or leave a namespace (any member but
    /// the owner).
    pub(crate) async fn remove_namespace_member_internal(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
        requester_id: Uuid,
    ) -> Result<()> {
        let (_, requester) = self
            .active_namespace_for_member(namespace_id, requester_id)
            .await?;
        let leaving = identity_id == requester_id;
        if !leaving && !can_manage_members(requester.role) {
            return Err(insufficient(requester.role, "remove members"));
        }

        let target = if leaving {
            requester.clone()
        } else {
            self.member(identity_id, namespace_id).await?
        };
        if target.role == NamespaceRole::Owner {
            return Err(IdentityCoreError::CannotRemoveOwner);
        }
        if !leaving && requester.role == NamespaceRole::Admin && target.role == NamespaceRole::Admin
        {
            return Err(insufficient(requester.role, "remove Admin"));
        }

        self.swap_membership(&target, None).await?;
        // The membership row is the source of truth; the index row is
        // derived, so removing it second cannot leave anyone a member.
        self.storage
            .delete(CF_NAMESPACES_BY_IDENTITY, &(identity_id, namespace_id))
            .await?;

        info!(%identity_id, %namespace_id, %requester_id, "Member removed");
        Ok(())
    }

    /// The membership of a target identity, or `MemberNotFound`.
    async fn member(
        &self,
        identity_id: Uuid,
        namespace_id: Uuid,
    ) -> Result<IdentityNamespaceMembership> {
        self.get_namespace_membership_internal(identity_id, namespace_id)
            .await?
            .ok_or(IdentityCoreError::MemberNotFound {
                identity_id,
                namespace_id,
            })
    }

    /// Replace (`Some`) or delete (`None`) `current` only if the stored row
    /// is still `current`; `ConcurrentUpdate` otherwise, writing nothing.
    pub(super) async fn swap_membership(
        &self,
        current: &IdentityNamespaceMembership,
        updated: Option<&IdentityNamespaceMembership>,
    ) -> Result<()> {
        let key = (current.identity_id, current.namespace_id);
        if self
            .storage
            .compare_and_swap_entry(
                CF_IDENTITY_NAMESPACE_MEMBERSHIPS,
                &key,
                Some(current),
                updated,
            )
            .await?
        {
            return Ok(());
        }
        Err(IdentityCoreError::ConcurrentUpdate {
            what: "namespace membership",
            id: current.identity_id,
        })
    }
}
