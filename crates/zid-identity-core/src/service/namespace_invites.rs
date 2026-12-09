//! Namespace invites: a namespace owner or admin invites an identity, and
//! the membership is only created when that identity accepts.
//!
//! # Decisions
//!
//! - An invite answers the same whether or not the invited identity exists
//!   or is active: the identity record is never read when inviting, so the
//!   endpoint cannot be used to probe identities. Status is checked when
//!   the invitee accepts: only an `Active` identity can join.
//! - Invites expire after [`NAMESPACE_INVITE_TTL_SECS`] (7 days). Expired
//!   invites are treated as absent and removed by the cleanup job.
//! - One pending invite per identity and namespace; inviting again replaces
//!   it (new role, new inviter, new expiry).
//! - On accept the inviter must still be a member allowed to grant the
//!   role; an invite from someone since removed or demoted is void.
//! - Accept inserts the membership, then re-reads the namespace: if it was
//!   deactivated or deleted meanwhile the membership is removed again. This
//!   is what lets delete count members after deactivating (namespace.rs).

use crate::{errors::*, traits::EventPublisher, types::*};
use std::time::Instant;
use tracing::{info, warn};
use uuid::Uuid;
use zid_policy::PolicyEngine;
use zid_storage::{
    sweep::{sweep, SweepReport},
    traits::BatchExt,
    Storage, StorageError, CF_IDENTITY_NAMESPACE_MEMBERSHIPS, CF_NAMESPACES,
    CF_NAMESPACES_BY_IDENTITY, CF_NAMESPACE_INVITES,
};

use super::namespace::can_manage_members;
use super::IdentityCoreService;

/// How long an invite can be accepted, in seconds (7 days).
pub const NAMESPACE_INVITE_TTL_SECS: u64 = 7 * 24 * 60 * 60;

/// Refuse unless a member with role `granter` may grant `role`: owners
/// grant Admin or Member, admins only Member, nobody grants Owner.
fn ensure_can_grant(granter: NamespaceRole, role: NamespaceRole) -> Result<()> {
    let refuse = |action: String| IdentityCoreError::InsufficientPermissions {
        role: granter,
        action,
    };
    if !can_manage_members(granter) {
        return Err(refuse("add members".to_string()));
    }
    if role == NamespaceRole::Owner {
        return Err(refuse("add Owner role".to_string()));
    }
    if granter == NamespaceRole::Admin && role != NamespaceRole::Member {
        return Err(refuse(format!("add {role:?} role")));
    }
    Ok(())
}

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    /// Invite `identity_id` to a namespace with `role`.
    pub(crate) async fn invite_namespace_member_internal(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
        role: NamespaceRole,
        requester_id: Uuid,
    ) -> Result<NamespaceInvite> {
        let (_, requester) = self
            .active_namespace_for_member(namespace_id, requester_id)
            .await?;
        ensure_can_grant(requester.role, role)?;
        // Managers can list members anyway, so this tells them nothing new.
        if self
            .get_namespace_membership_internal(identity_id, namespace_id)
            .await?
            .is_some()
        {
            return Err(IdentityCoreError::MemberAlreadyExists {
                identity_id,
                namespace_id,
            });
        }

        let now = current_timestamp();
        let invite = NamespaceInvite {
            namespace_id,
            identity_id,
            role,
            invited_by: requester_id,
            created_at: now,
            expires_at: now.saturating_add(NAMESPACE_INVITE_TTL_SECS),
        };
        self.storage
            .put(CF_NAMESPACE_INVITES, &(identity_id, namespace_id), &invite)
            .await?;

        info!(%identity_id, %namespace_id, ?role, %requester_id, "Namespace invite sent");
        Ok(invite)
    }

    /// The pending, unexpired invites of an identity, with the namespace
    /// each one is for. Invites to namespaces that are gone or inactive
    /// are left out.
    pub(crate) async fn list_namespace_invites_internal(
        &self,
        identity_id: Uuid,
    ) -> Result<Vec<(NamespaceInvite, Namespace)>> {
        let rows: Vec<(Vec<u8>, NamespaceInvite)> = self
            .storage
            .get_by_prefix(CF_NAMESPACE_INVITES, &identity_id)
            .await?;
        let now = current_timestamp();
        let mut invites = Vec::with_capacity(rows.len());
        for (_, invite) in rows {
            if invite.is_expired(now) {
                continue;
            }
            let namespace: Option<Namespace> = self
                .storage
                .get(CF_NAMESPACES, &invite.namespace_id)
                .await?;
            if let Some(namespace) = namespace.filter(|ns| ns.active && !ns.is_deleted()) {
                invites.push((invite, namespace));
            }
        }
        Ok(invites)
    }

    /// Accept the caller's invite, creating the membership.
    pub(crate) async fn accept_namespace_invite_internal(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
    ) -> Result<IdentityNamespaceMembership> {
        let invite = self.pending_invite(identity_id, namespace_id).await?;
        self.ensure_identity_can_join(identity_id).await?;
        self.ensure_invite_still_granted(&invite).await?;

        let membership = IdentityNamespaceMembership {
            identity_id,
            namespace_id,
            role: invite.role,
            joined_at: current_timestamp(),
        };
        self.insert_membership(&membership).await?;
        self.confirm_namespace_still_active(&membership).await?;
        self.storage
            .delete(CF_NAMESPACE_INVITES, &(identity_id, namespace_id))
            .await?;

        info!(%identity_id, %namespace_id, role = ?invite.role, "Namespace invite accepted");
        Ok(membership)
    }

    /// Decline (delete) the caller's invite.
    pub(crate) async fn decline_namespace_invite_internal(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
    ) -> Result<()> {
        self.pending_invite(identity_id, namespace_id).await?;
        self.storage
            .delete(CF_NAMESPACE_INVITES, &(identity_id, namespace_id))
            .await?;
        info!(%identity_id, %namespace_id, "Namespace invite declined");
        Ok(())
    }

    /// Remove invites expired at `now`, stopping at `deadline`.
    ///
    /// A sweep deletes the row it read without re-checking it; an invite
    /// re-sent in that instant is lost and has to be sent again.
    pub async fn cleanup_expired_namespace_invites(
        &self,
        now: u64,
        deadline: Instant,
    ) -> Result<SweepReport> {
        let report = sweep(
            &*self.storage,
            CF_NAMESPACE_INVITES,
            deadline,
            |_, invite: &NamespaceInvite| invite.is_expired(now).then(Vec::new),
        )
        .await?;
        Ok(report)
    }

    /// The unexpired invite of `identity_id` to `namespace_id`.
    async fn pending_invite(
        &self,
        identity_id: Uuid,
        namespace_id: Uuid,
    ) -> Result<NamespaceInvite> {
        let invite: Option<NamespaceInvite> = self
            .storage
            .get(CF_NAMESPACE_INVITES, &(identity_id, namespace_id))
            .await?;
        invite
            .filter(|invite| !invite.is_expired(current_timestamp()))
            .ok_or(IdentityCoreError::InviteNotFound {
                identity_id,
                namespace_id,
            })
    }

    /// Only an active identity can join a namespace.
    async fn ensure_identity_can_join(&self, identity_id: Uuid) -> Result<()> {
        let identity = self.get_identity_internal(identity_id).await?;
        if identity.status != IdentityStatus::Active {
            return Err(IdentityCoreError::IdentityNotActive {
                status: identity.status,
                reason: "Only active identities can join a namespace".to_string(),
            });
        }
        Ok(())
    }

    /// The inviter must still be allowed to grant the invited role in an
    /// active namespace; otherwise the invite is void (`InviteNotFound`).
    async fn ensure_invite_still_granted(&self, invite: &NamespaceInvite) -> Result<()> {
        let void = || IdentityCoreError::InviteNotFound {
            identity_id: invite.identity_id,
            namespace_id: invite.namespace_id,
        };
        let inviter = match self
            .active_namespace_for_member(invite.namespace_id, invite.invited_by)
            .await
        {
            Ok((_, inviter)) => inviter,
            Err(error @ IdentityCoreError::Storage(_)) => return Err(error),
            Err(_) => return Err(void()),
        };
        ensure_can_grant(inviter.role, invite.role).map_err(|_| void())
    }

    /// Insert the membership; an existing one fails with
    /// `MemberAlreadyExists`. The index row is derived from the membership
    /// and written with `put`: the membership insert is the guard, and a
    /// stale index row left by an interrupted removal must not block a
    /// later join.
    pub(super) async fn insert_membership(
        &self,
        membership: &IdentityNamespaceMembership,
    ) -> Result<()> {
        let key = (membership.identity_id, membership.namespace_id);
        let mut batch = self.storage.batch();
        batch.insert(CF_IDENTITY_NAMESPACE_MEMBERSHIPS, &key, membership)?;
        batch.put(CF_NAMESPACES_BY_IDENTITY, &key, &())?;
        match batch.commit().await {
            Ok(()) => Ok(()),
            Err(StorageError::AlreadyExists) => Err(IdentityCoreError::MemberAlreadyExists {
                identity_id: membership.identity_id,
                namespace_id: membership.namespace_id,
            }),
            Err(e) => Err(e.into()),
        }
    }

    /// Re-read the namespace after the membership was written; if it was
    /// deactivated or deleted meanwhile, take the membership back out.
    pub(super) async fn confirm_namespace_still_active(
        &self,
        membership: &IdentityNamespaceMembership,
    ) -> Result<()> {
        let namespace_id = membership.namespace_id;
        let namespace: Option<Namespace> = self.storage.get(CF_NAMESPACES, &namespace_id).await?;
        let refusal = match namespace {
            Some(ns) if ns.active && !ns.is_deleted() => return Ok(()),
            Some(ns) if !ns.is_deleted() => IdentityCoreError::NamespaceNotActive(namespace_id),
            _ => IdentityCoreError::NamespaceNotFound(namespace_id),
        };
        if let Err(error) = self.swap_membership(membership, None).await {
            warn!(%namespace_id, %error, "Could not roll back membership on a closed namespace");
        }
        let key = (membership.identity_id, namespace_id);
        self.storage.delete(CF_NAMESPACES_BY_IDENTITY, &key).await?;
        Err(refusal)
    }
}
