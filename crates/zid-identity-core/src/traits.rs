//! Identity Core trait definitions.

use crate::{errors::Result, types::*};
use async_trait::async_trait;
use uuid::Uuid;

/// Event publisher trait for publishing revocation events
///
/// This trait is injected into Identity Core to avoid circular dependencies
/// with the Integrations subsystem.
#[async_trait]
pub trait EventPublisher: Send + Sync {
    /// Publish a revocation event
    async fn publish(&self, event: RevocationEvent) -> Result<()>;
}

/// Request to create a managed identity (for trait interface)
#[derive(Debug, Clone)]
pub struct CreateManagedIdentityParams {
    /// Authentication method type (e.g., "oauth:google", "email", "wallet:evm")
    pub method_type: String,
    /// Optional namespace name for the personal namespace
    pub namespace_name: Option<String>,
}

/// Response from managed identity creation (for trait interface)
#[derive(Debug, Clone)]
pub struct CreateManagedIdentityResult {
    /// Created identity
    pub identity: Identity,
    /// Virtual machine ID for this identity
    pub machine_id: Uuid,
    /// Personal namespace ID (same as identity_id)
    pub namespace_id: Uuid,
}

/// Identity Core subsystem trait
#[async_trait]
pub trait IdentityCore: Send + Sync {
    /// Create a new identity with Neural Key authorization (self-sovereign)
    async fn create_identity(&self, request: CreateIdentityRequest) -> Result<Identity>;

    /// Stage a managed identity with a server-held key into `batch`.
    ///
    /// The ISK is a random key the server keeps sealed, rather than one
    /// derived from a client-generated Neural Key. The identity id is random and its record
    /// is staged as an insert, so committing never overwrites or reuses an
    /// identity. Nothing is written until the caller commits `batch`, which
    /// lets sign-up claim its method in the same transaction.
    fn stage_managed_identity(
        &self,
        params: CreateManagedIdentityParams,
        batch: &mut dyn zid_storage::Batch,
    ) -> Result<CreateManagedIdentityResult>;

    /// Get identity by ID
    async fn get_identity(&self, identity_id: Uuid) -> Result<Identity>;

    /// Disable an identity (soft delete)
    async fn disable_identity(&self, identity_id: Uuid) -> Result<()>;

    /// Re-enable a disabled identity
    async fn enable_identity(&self, identity_id: Uuid) -> Result<()>;

    /// Freeze an identity (security lockdown, requires approvals)
    async fn freeze_identity(
        &self,
        identity_id: Uuid,
        reason: FreezeReason,
        approvals: Vec<Approval>,
    ) -> Result<()>;

    /// Unfreeze an identity (requires ceremony)
    async fn unfreeze_identity(&self, identity_id: Uuid, approvals: Vec<Approval>) -> Result<()>;

    /// Enroll a new Machine Key for an identity
    async fn enroll_machine_key(
        &self,
        identity_id: Uuid,
        machine_key: MachineKey,
        authorization_signature: Vec<u8>,
        ip_address: String,
        user_agent: String,
    ) -> Result<Uuid>;

    /// Get Machine Key by ID
    async fn get_machine_key(&self, machine_id: Uuid) -> Result<MachineKey>;

    /// List all Machine Keys for an identity in a namespace
    async fn list_machines(&self, identity_id: Uuid, namespace_id: Uuid)
        -> Result<Vec<MachineKey>>;

    /// Revoke a Machine Key on behalf of `requested_by`, the identity ID of
    /// the authenticated caller, acting from `acting_machine_id`, the machine
    /// its session was issued to. Any machine of that identity may be
    /// revoked; a machine of another identity fails with `MachineNotFound`.
    /// Policy is checked against the acting machine, not the target; a
    /// refusal fails with `PolicyDenied`.
    async fn revoke_machine_key(
        &self,
        machine_id: Uuid,
        requested_by: Uuid,
        acting_machine_id: Uuid,
        reason: String,
        ip_address: String,
        user_agent: String,
    ) -> Result<()>;

    /// Rotate Neural Key (requires multi-machine approval)
    async fn rotate_neural_key(&self, request: RotationRequest) -> Result<()>;

    /// Recover an identity onto a new machine, authorized by an identity
    /// signature instead of a session. Keeps the identity ID, enrolls the new
    /// machine and revokes every other machine; returns the new machine ID.
    async fn recover_identity(&self, request: RecoveryRequest) -> Result<Uuid>;

    /// Create a namespace owned by `owner_identity_id`, under a fresh ID
    /// chosen by the service.
    async fn create_namespace(&self, name: String, owner_identity_id: Uuid) -> Result<Namespace>;

    /// Get namespace by ID (no access check; deleted namespaces are not
    /// found)
    async fn get_namespace(&self, namespace_id: Uuid) -> Result<Namespace>;

    /// Get a namespace as `requester_id` may see it: `NamespaceNotFound`
    /// unless the requester is a member (and, for an inactive namespace,
    /// its owner)
    async fn get_namespace_as_member(
        &self,
        namespace_id: Uuid,
        requester_id: Uuid,
    ) -> Result<Namespace>;

    /// Get namespace membership
    async fn get_namespace_membership(
        &self,
        identity_id: Uuid,
        namespace_id: Uuid,
    ) -> Result<Option<IdentityNamespaceMembership>>;

    // ========================================================================
    // Namespace Management
    // ========================================================================

    /// List all namespaces for an identity
    async fn list_namespaces(&self, identity_id: Uuid) -> Result<Vec<Namespace>>;

    /// Update a namespace (name)
    async fn update_namespace(
        &self,
        namespace_id: Uuid,
        name: String,
        requester_id: Uuid,
    ) -> Result<Namespace>;

    /// Deactivate a namespace
    async fn deactivate_namespace(&self, namespace_id: Uuid, requester_id: Uuid) -> Result<()>;

    /// Reactivate a namespace
    async fn reactivate_namespace(&self, namespace_id: Uuid, requester_id: Uuid) -> Result<()>;

    /// Delete a namespace (must have no other members)
    async fn delete_namespace(&self, namespace_id: Uuid, requester_id: Uuid) -> Result<()>;

    // ========================================================================
    // Namespace Membership Management
    // ========================================================================

    /// List all members of a namespace
    async fn list_namespace_members(
        &self,
        namespace_id: Uuid,
        requester_id: Uuid,
    ) -> Result<Vec<IdentityNamespaceMembership>>;

    /// Invite an identity to a namespace; it becomes a member only once it
    /// accepts. Answers the same whether or not the identity exists.
    async fn invite_namespace_member(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
        role: NamespaceRole,
        requester_id: Uuid,
    ) -> Result<NamespaceInvite>;

    /// Pending, unexpired invites of an identity, each with its namespace
    async fn list_namespace_invites(
        &self,
        identity_id: Uuid,
    ) -> Result<Vec<(NamespaceInvite, Namespace)>>;

    /// Accept an identity's own invite, creating its membership
    async fn accept_namespace_invite(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
    ) -> Result<IdentityNamespaceMembership>;

    /// Decline an identity's own invite
    async fn decline_namespace_invite(&self, namespace_id: Uuid, identity_id: Uuid) -> Result<()>;

    /// Update a member's role in a namespace
    async fn update_namespace_member(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
        role: NamespaceRole,
        requester_id: Uuid,
    ) -> Result<IdentityNamespaceMembership>;

    /// Remove a member from a namespace
    async fn remove_namespace_member(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
        requester_id: Uuid,
    ) -> Result<()>;
}

#[cfg(test)]
pub mod mocks {
    use super::*;

    /// Mock event publisher for testing
    pub struct MockEventPublisher;

    #[async_trait]
    impl EventPublisher for MockEventPublisher {
        async fn publish(&self, _event: RevocationEvent) -> Result<()> {
            Ok(())
        }
    }
}
