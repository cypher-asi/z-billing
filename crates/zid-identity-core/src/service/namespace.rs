//! Namespace operations: create, get, list, rename, (de/re)activate, delete.
//! Members and invites live in `namespace_members.rs`.
//!
//! # Invariants
//!
//! - Visibility: every operation on a namespace starts from the requester's
//!   own membership ([`IdentityCoreService::namespace_for_member`]). A
//!   missing namespace, a deleted one, an inactive one seen by a non-owner
//!   and a requester who is not a member all answer `NamespaceNotFound`, so
//!   nobody learns anything about namespaces they do not belong to.
//! - IDs: namespace IDs are chosen by the server (`Uuid::new_v4`), and a
//!   deleted namespace keeps a tombstone in `CF_NAMESPACES`
//!   ([`Namespace::tombstone`]), so an ID is never reused.
//! - Writes: the namespace record only changes by compare-and-swap against
//!   the record read, so a stale write cannot resurrect a deleted namespace
//!   or undo a concurrent change; a lost race fails with `ConcurrentUpdate`.
//! - Personal namespaces (ID = owner's identity ID) cannot be deleted or
//!   deactivated: the identity's sessions are issued for them.

use crate::{errors::*, traits::EventPublisher, types::*};
use tracing::{info, warn};
use uuid::Uuid;
use zid_policy::PolicyEngine;
use zid_storage::{
    traits::BatchExt, Storage, StorageError, CF_IDENTITY_NAMESPACE_MEMBERSHIPS, CF_NAMESPACES,
    CF_NAMESPACES_BY_IDENTITY,
};

use super::IdentityCoreService;

/// Whether a role can manage members (invite/update/remove).
pub(super) fn can_manage_members(role: NamespaceRole) -> bool {
    matches!(role, NamespaceRole::Owner | NamespaceRole::Admin)
}

/// Refuse unless the requester's membership is the owner's.
fn require_owner(membership: &IdentityNamespaceMembership, action: &str) -> Result<()> {
    if membership.role == NamespaceRole::Owner {
        return Ok(());
    }
    Err(IdentityCoreError::InsufficientPermissions {
        role: membership.role,
        action: action.to_string(),
    })
}

/// Whether a member with `role` may see `namespace`: deleted namespaces are
/// gone for everyone, inactive ones are only visible to their owner.
fn is_visible(namespace: &Namespace, role: NamespaceRole) -> bool {
    !namespace.is_deleted() && (namespace.active || role == NamespaceRole::Owner)
}

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    /// Create a namespace under a fresh server-chosen ID, owned by
    /// `owner_identity_id`.
    pub(crate) async fn create_namespace_internal(
        &self,
        name: String,
        owner_identity_id: Uuid,
    ) -> Result<Namespace> {
        self.get_identity_internal(owner_identity_id).await?;

        let now = current_timestamp();
        let namespace = Namespace {
            namespace_id: Uuid::new_v4(),
            name,
            created_at: now,
            owner_identity_id,
            active: true,
        };
        let membership = IdentityNamespaceMembership {
            identity_id: owner_identity_id,
            namespace_id: namespace.namespace_id,
            role: NamespaceRole::Owner,
            joined_at: now,
        };
        self.store_new_namespace(&namespace, &membership).await?;

        info!(
            namespace_id = %namespace.namespace_id,
            owner = %owner_identity_id,
            "Namespace created"
        );
        Ok(namespace)
    }

    /// Persist namespace, owner membership and index as inserts in one
    /// batch: if any key is taken nothing is written.
    async fn store_new_namespace(
        &self,
        namespace: &Namespace,
        membership: &IdentityNamespaceMembership,
    ) -> Result<()> {
        let namespace_id = namespace.namespace_id;
        let membership_key = (membership.identity_id, namespace_id);
        let mut batch = self.storage.batch();
        batch.insert(CF_NAMESPACES, &namespace_id, namespace)?;
        batch.insert(
            CF_IDENTITY_NAMESPACE_MEMBERSHIPS,
            &membership_key,
            membership,
        )?;
        batch.insert(CF_NAMESPACES_BY_IDENTITY, &membership_key, &())?;

        match batch.commit().await {
            Ok(()) => Ok(()),
            Err(StorageError::AlreadyExists) => {
                Err(IdentityCoreError::NamespaceAlreadyExists(namespace_id))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Get a namespace by ID; a deleted namespace is not found.
    pub(crate) async fn get_namespace_internal(&self, namespace_id: Uuid) -> Result<Namespace> {
        let namespace: Option<Namespace> = self.storage.get(CF_NAMESPACES, &namespace_id).await?;
        namespace
            .filter(|namespace| !namespace.is_deleted())
            .ok_or(IdentityCoreError::NamespaceNotFound(namespace_id))
    }

    /// Get namespace membership for an identity
    pub(crate) async fn get_namespace_membership_internal(
        &self,
        identity_id: Uuid,
        namespace_id: Uuid,
    ) -> Result<Option<IdentityNamespaceMembership>> {
        let key = (identity_id, namespace_id);
        Ok(self
            .storage
            .get(CF_IDENTITY_NAMESPACE_MEMBERSHIPS, &key)
            .await?)
    }

    /// The namespace and the requester's membership in it, if the requester
    /// may see it; `NamespaceNotFound` otherwise (see the module docs). The
    /// requester's membership is read before anything else.
    pub(super) async fn namespace_for_member(
        &self,
        namespace_id: Uuid,
        requester_id: Uuid,
    ) -> Result<(Namespace, IdentityNamespaceMembership)> {
        let not_found = IdentityCoreError::NamespaceNotFound(namespace_id);
        let Some(membership) = self
            .get_namespace_membership_internal(requester_id, namespace_id)
            .await?
        else {
            return Err(not_found);
        };
        let namespace: Option<Namespace> = self.storage.get(CF_NAMESPACES, &namespace_id).await?;
        match namespace {
            Some(namespace) if is_visible(&namespace, membership.role) => {
                Ok((namespace, membership))
            }
            _ => Err(not_found),
        }
    }

    /// Like [`Self::namespace_for_member`], also requiring the namespace to
    /// be active (only its owner gets `NamespaceNotActive`; others cannot
    /// see an inactive namespace at all).
    pub(super) async fn active_namespace_for_member(
        &self,
        namespace_id: Uuid,
        requester_id: Uuid,
    ) -> Result<(Namespace, IdentityNamespaceMembership)> {
        let (namespace, membership) = self
            .namespace_for_member(namespace_id, requester_id)
            .await?;
        if !namespace.active {
            return Err(IdentityCoreError::NamespaceNotActive(namespace_id));
        }
        Ok((namespace, membership))
    }

    /// Get a namespace as `requester_id` may see it.
    pub(crate) async fn get_namespace_as_member_internal(
        &self,
        namespace_id: Uuid,
        requester_id: Uuid,
    ) -> Result<Namespace> {
        let (namespace, _) = self
            .namespace_for_member(namespace_id, requester_id)
            .await?;
        Ok(namespace)
    }

    /// List the namespaces an identity can see. Reads its memberships
    /// directly, so a stale index row cannot list a namespace it left.
    pub(crate) async fn list_namespaces_internal(
        &self,
        identity_id: Uuid,
    ) -> Result<Vec<Namespace>> {
        let memberships: Vec<(Vec<u8>, IdentityNamespaceMembership)> = self
            .storage
            .get_by_prefix(CF_IDENTITY_NAMESPACE_MEMBERSHIPS, &identity_id)
            .await?;

        let mut namespaces = Vec::with_capacity(memberships.len());
        for (_, membership) in memberships {
            let namespace: Option<Namespace> = self
                .storage
                .get(CF_NAMESPACES, &membership.namespace_id)
                .await?;
            if let Some(namespace) = namespace {
                if is_visible(&namespace, membership.role) {
                    namespaces.push(namespace);
                }
            }
        }
        Ok(namespaces)
    }

    /// Rename a namespace (owner only).
    pub(crate) async fn update_namespace_internal(
        &self,
        namespace_id: Uuid,
        name: String,
        requester_id: Uuid,
    ) -> Result<Namespace> {
        let (namespace, membership) = self
            .namespace_for_member(namespace_id, requester_id)
            .await?;
        require_owner(&membership, "update namespace")?;

        let updated = Namespace {
            name,
            ..namespace.clone()
        };
        self.swap_namespace(&namespace, &updated).await?;

        info!(%namespace_id, %requester_id, "Namespace renamed");
        Ok(updated)
    }

    /// Deactivate a namespace (owner only; not the personal namespace).
    pub(crate) async fn deactivate_namespace_internal(
        &self,
        namespace_id: Uuid,
        requester_id: Uuid,
    ) -> Result<()> {
        let (namespace, membership) = self
            .namespace_for_member(namespace_id, requester_id)
            .await?;
        require_owner(&membership, "deactivate namespace")?;
        if namespace.is_personal() {
            return Err(IdentityCoreError::PersonalNamespace(namespace_id));
        }
        self.set_namespace_active(&namespace, false).await?;
        info!(%namespace_id, %requester_id, "Namespace deactivated");
        Ok(())
    }

    /// Reactivate a namespace (owner only).
    pub(crate) async fn reactivate_namespace_internal(
        &self,
        namespace_id: Uuid,
        requester_id: Uuid,
    ) -> Result<()> {
        let (namespace, membership) = self
            .namespace_for_member(namespace_id, requester_id)
            .await?;
        require_owner(&membership, "reactivate namespace")?;
        self.set_namespace_active(&namespace, true).await?;
        info!(%namespace_id, %requester_id, "Namespace reactivated");
        Ok(())
    }

    /// Delete a namespace that has no member but its owner, leaving a
    /// tombstone so its ID is never reused.
    ///
    /// The namespace is first swapped to inactive: from then on no invite
    /// is accepted into it (accepts re-check after writing and roll back),
    /// so the member count read next cannot grow behind this call. The
    /// tombstone and the owner's rows are then written in one batch.
    pub(crate) async fn delete_namespace_internal(
        &self,
        namespace_id: Uuid,
        requester_id: Uuid,
    ) -> Result<()> {
        let (namespace, membership) = self
            .namespace_for_member(namespace_id, requester_id)
            .await?;
        require_owner(&membership, "delete namespace")?;
        if namespace.is_personal() {
            return Err(IdentityCoreError::PersonalNamespace(namespace_id));
        }

        let inactive = self.set_namespace_active(&namespace, false).await?;
        let members = self.scan_namespace_members(namespace_id).await?;
        let owner = namespace.owner_identity_id;
        if members.iter().any(|member| member.identity_id != owner) {
            if let Err(error) = self.swap_namespace(&inactive, &namespace).await {
                warn!(%namespace_id, %error, "Could not restore namespace after refused delete");
            }
            return Err(IdentityCoreError::NamespaceHasMembers(namespace_id));
        }

        let owner_key = (owner, namespace_id);
        let tombstone = Namespace::tombstone(namespace_id, namespace.created_at);
        let mut batch = self.storage.batch();
        batch.put(CF_NAMESPACES, &namespace_id, &tombstone)?;
        batch.delete(CF_IDENTITY_NAMESPACE_MEMBERSHIPS, &owner_key)?;
        batch.delete(CF_NAMESPACES_BY_IDENTITY, &owner_key)?;
        batch.commit().await?;

        info!(%namespace_id, %requester_id, "Namespace deleted");
        Ok(())
    }

    /// Swap `namespace` to one with `active`; returns the stored record.
    async fn set_namespace_active(&self, namespace: &Namespace, active: bool) -> Result<Namespace> {
        let updated = Namespace {
            active,
            ..namespace.clone()
        };
        self.swap_namespace(namespace, &updated).await?;
        Ok(updated)
    }

    /// Replace `current` with `updated` only if the stored record is still
    /// `current`.
    async fn swap_namespace(&self, current: &Namespace, updated: &Namespace) -> Result<()> {
        let namespace_id = current.namespace_id;
        if self
            .storage
            .compare_and_swap(CF_NAMESPACES, &namespace_id, current, updated)
            .await?
        {
            return Ok(());
        }
        Err(IdentityCoreError::ConcurrentUpdate {
            what: "namespace",
            id: namespace_id,
        })
    }

    /// Every membership of a namespace. Memberships are keyed by identity
    /// first, so this scans the whole family.
    pub(super) async fn scan_namespace_members(
        &self,
        namespace_id: Uuid,
    ) -> Result<Vec<IdentityNamespaceMembership>> {
        let all: Vec<(Vec<u8>, IdentityNamespaceMembership)> = self
            .storage
            .scan_all(CF_IDENTITY_NAMESPACE_MEMBERSHIPS)
            .await?;
        Ok(all
            .into_iter()
            .map(|(_, membership)| membership)
            .filter(|membership| membership.namespace_id == namespace_id)
            .collect())
    }
}
