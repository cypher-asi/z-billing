//! Identity Core service implementation.

mod ceremonies;
mod identity;
mod machine;
mod managed;
mod managed_key_store;
mod namespace;
mod namespace_invites;
mod namespace_members;
mod profile;
mod recovery;
mod revocation;
mod upgrade;

#[cfg(test)]
mod identity_tests;
#[cfg(test)]
mod namespace_invite_tests;
#[cfg(test)]
mod namespace_member_tests;
#[cfg(test)]
mod namespace_tests;
#[cfg(test)]
mod profile_tests;
#[cfg(test)]
mod revocation_tests;
#[cfg(test)]
mod test_support;

// Re-export managed identity types
pub use managed::{CreateManagedIdentityRequest, CreateManagedIdentityResponse};
pub use managed_key_store::ManagedKeyMigrationReport;
pub use namespace_invites::NAMESPACE_INVITE_TTL_SECS;

// Re-export upgrade ceremony types
pub use upgrade::{
    TierStatusResponse, UpgradeIdentityRequest, UpgradeIdentityResponse, REAUTH_MAX_AGE_SECS,
};

use crate::{errors::*, traits::*, types::*};
use async_trait::async_trait;
use std::sync::Arc;
use uuid::Uuid;
use zid_policy::PolicyEngine;
use zid_storage::{Storage, CF_MACHINE_KEYS, CF_MACHINE_KEYS_BY_IDENTITY};

/// Identity Core service implementation
pub struct IdentityCoreService<P, E, S>
where
    P: PolicyEngine,
    E: EventPublisher,
    S: Storage,
{
    pub(super) policy: Arc<P>,
    pub(super) event_publisher: Arc<E>,
    pub(super) storage: Arc<S>,
    /// Wrap keys of managed identity signing keys; see [`Self::with_managed_keys`].
    pub(super) managed_keys: Option<Arc<crate::ManagedKeyring>>,
}

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine,
    E: EventPublisher,
    S: Storage,
{
    /// Create a new Identity Core service
    pub fn new(policy: Arc<P>, event_publisher: Arc<E>, storage: Arc<S>) -> Self {
        Self {
            policy,
            event_publisher,
            storage,
            managed_keys: None,
        }
    }

    /// Seal managed identity signing keys with `keyring`.
    ///
    /// Required before managed identities are created, migrated or asked
    /// for their signing key; without it those calls fail.
    pub fn with_managed_keys(mut self, keyring: crate::ManagedKeyring) -> Self {
        self.managed_keys = Some(Arc::new(keyring));
        self
    }

    /// The managed identity keyring, or an error naming the missing setup.
    pub(super) fn managed_keyring(&self) -> Result<&crate::ManagedKeyring> {
        self.managed_keys.as_deref().ok_or_else(|| {
            IdentityCoreError::Other("managed identity keyring is not configured".to_string())
        })
    }

    /// List active machines for an identity
    pub(super) async fn list_active_machines(&self, identity_id: Uuid) -> Result<Vec<MachineKey>> {
        let prefix = identity_id;
        let machines_index: Vec<(Vec<u8>, ())> = self
            .storage
            .get_by_prefix(CF_MACHINE_KEYS_BY_IDENTITY, &prefix)
            .await?;

        let mut active_machines = Vec::new();

        for (key_bytes, _) in machines_index {
            // Key format with bincode serialization:
            // - 8 bytes: length prefix for first Uuid (always 16)
            // - 16 bytes: identity_id
            // - 8 bytes: length prefix for second Uuid (always 16)
            // - 16 bytes: machine_id
            // Total: 48 bytes
            if key_bytes.len() >= 48 {
                let machine_id_bytes = &key_bytes[32..48];
                let machine_id = Uuid::from_slice(machine_id_bytes).map_err(|e| {
                    IdentityCoreError::Storage(zid_storage::StorageError::Deserialization(
                        e.to_string(),
                    ))
                })?;

                if let Some(machine) = self.storage.get(CF_MACHINE_KEYS, &machine_id).await? {
                    let machine: MachineKey = machine;
                    if !machine.revoked {
                        active_machines.push(machine);
                    }
                }
            }
        }

        Ok(active_machines)
    }

    /// Generate next event sequence number for a namespace
    pub(super) async fn next_event_sequence(&self, _namespace_id: Uuid) -> Result<u64> {
        Ok(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| IdentityCoreError::Other(format!("Time error: {}", e)))?
            .as_nanos() as u64)
    }

    /// Verify approval signatures for a ceremony
    pub(super) fn verify_approval_signatures(
        &self,
        purpose: zid_crypto::SignaturePurpose,
        message: &[u8],
        approvals: &[Approval],
        active_machines: &[MachineKey],
    ) -> Result<()> {
        // Each approval must come from a different machine, or one machine
        // could meet a two-approval threshold alone.
        let mut approvers = std::collections::HashSet::with_capacity(approvals.len());
        for approval in approvals {
            if !approvers.insert(approval.machine_id) {
                return Err(IdentityCoreError::DuplicateApproval(approval.machine_id));
            }
        }

        for approval in approvals {
            let machine = active_machines
                .iter()
                .find(|m| m.machine_id == approval.machine_id)
                .ok_or(IdentityCoreError::InvalidApprovingMachine)?;

            zid_crypto::verify_machine_signature(
                &machine.public_key,
                purpose,
                message,
                &approval.signature,
            )
            .map_err(|_| IdentityCoreError::InvalidApprovalSignature)?;

            check_approval_timestamp(approval.timestamp, current_timestamp())?;
        }

        Ok(())
    }
}

/// How long an approval stays valid after its timestamp, in seconds.
pub const APPROVAL_EXPIRY_SECS: u64 = 900;

/// How far in the future an approval timestamp may be, in seconds (clock
/// skew). Without a bound a future-dated approval would never expire.
pub const APPROVAL_MAX_FUTURE_SKEW_SECS: u64 = 300;

fn check_approval_timestamp(timestamp: u64, now: u64) -> Result<()> {
    if now > timestamp.saturating_add(APPROVAL_EXPIRY_SECS) {
        return Err(IdentityCoreError::ApprovalExpired);
    }
    if timestamp > now.saturating_add(APPROVAL_MAX_FUTURE_SKEW_SECS) {
        return Err(IdentityCoreError::ApprovalNotYetValid);
    }
    Ok(())
}

#[async_trait]
impl<P, E, S> IdentityCore for IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    async fn create_identity(&self, request: CreateIdentityRequest) -> Result<Identity> {
        self.create_identity_internal(request).await
    }

    fn stage_managed_identity(
        &self,
        params: crate::traits::CreateManagedIdentityParams,
        batch: &mut dyn zid_storage::Batch,
    ) -> Result<crate::traits::CreateManagedIdentityResult> {
        let request = CreateManagedIdentityRequest {
            method_type: params.method_type,
            namespace_name: params.namespace_name,
        };
        let response = self.stage_managed_identity(request, batch)?;
        Ok(crate::traits::CreateManagedIdentityResult {
            identity: response.identity,
            machine_id: response.machine_id,
            namespace_id: response.namespace_id,
        })
    }

    async fn get_identity(&self, identity_id: Uuid) -> Result<Identity> {
        self.get_identity_internal(identity_id).await
    }

    async fn disable_identity(&self, identity_id: Uuid) -> Result<()> {
        self.disable_identity_internal(identity_id).await
    }

    async fn enable_identity(&self, identity_id: Uuid) -> Result<()> {
        self.enable_identity_internal(identity_id).await
    }

    async fn freeze_identity(
        &self,
        identity_id: Uuid,
        reason: FreezeReason,
        approvals: Vec<Approval>,
    ) -> Result<()> {
        self.freeze_identity_internal(identity_id, reason, approvals)
            .await
    }

    async fn unfreeze_identity(&self, identity_id: Uuid, approvals: Vec<Approval>) -> Result<()> {
        self.unfreeze_identity_internal(identity_id, approvals)
            .await
    }

    async fn enroll_machine_key(
        &self,
        identity_id: Uuid,
        machine_key: MachineKey,
        authorization_signature: Vec<u8>,
        ip_address: String,
        user_agent: String,
    ) -> Result<Uuid> {
        self.enroll_machine_key_internal(
            identity_id,
            machine_key,
            authorization_signature,
            ip_address,
            user_agent,
        )
        .await
    }

    async fn get_machine_key(&self, machine_id: Uuid) -> Result<MachineKey> {
        self.get_machine_key_internal(machine_id).await
    }

    async fn list_machines(
        &self,
        identity_id: Uuid,
        namespace_id: Uuid,
    ) -> Result<Vec<MachineKey>> {
        self.list_machines_internal(identity_id, namespace_id).await
    }

    async fn revoke_machine_key(
        &self,
        machine_id: Uuid,
        requested_by: Uuid,
        acting_machine_id: Uuid,
        reason: String,
        ip_address: String,
        user_agent: String,
    ) -> Result<()> {
        self.revoke_machine_key_internal(
            machine_id,
            requested_by,
            acting_machine_id,
            reason,
            ip_address,
            user_agent,
        )
        .await
    }

    async fn rotate_neural_key(&self, request: RotationRequest) -> Result<()> {
        self.rotate_neural_key_internal(request).await
    }

    async fn recover_identity(&self, request: RecoveryRequest) -> Result<Uuid> {
        self.recover_identity_internal(request).await
    }

    async fn create_namespace(&self, name: String, owner_identity_id: Uuid) -> Result<Namespace> {
        self.create_namespace_internal(name, owner_identity_id)
            .await
    }

    async fn get_namespace(&self, namespace_id: Uuid) -> Result<Namespace> {
        self.get_namespace_internal(namespace_id).await
    }

    async fn get_namespace_as_member(
        &self,
        namespace_id: Uuid,
        requester_id: Uuid,
    ) -> Result<Namespace> {
        self.get_namespace_as_member_internal(namespace_id, requester_id)
            .await
    }

    async fn get_namespace_membership(
        &self,
        identity_id: Uuid,
        namespace_id: Uuid,
    ) -> Result<Option<IdentityNamespaceMembership>> {
        self.get_namespace_membership_internal(identity_id, namespace_id)
            .await
    }

    // ========================================================================
    // Namespace Management
    // ========================================================================

    async fn list_namespaces(&self, identity_id: Uuid) -> Result<Vec<Namespace>> {
        self.list_namespaces_internal(identity_id).await
    }

    async fn update_namespace(
        &self,
        namespace_id: Uuid,
        name: String,
        requester_id: Uuid,
    ) -> Result<Namespace> {
        self.update_namespace_internal(namespace_id, name, requester_id)
            .await
    }

    async fn deactivate_namespace(&self, namespace_id: Uuid, requester_id: Uuid) -> Result<()> {
        self.deactivate_namespace_internal(namespace_id, requester_id)
            .await
    }

    async fn reactivate_namespace(&self, namespace_id: Uuid, requester_id: Uuid) -> Result<()> {
        self.reactivate_namespace_internal(namespace_id, requester_id)
            .await
    }

    async fn delete_namespace(&self, namespace_id: Uuid, requester_id: Uuid) -> Result<()> {
        self.delete_namespace_internal(namespace_id, requester_id)
            .await
    }

    // ========================================================================
    // Namespace Membership Management
    // ========================================================================

    async fn list_namespace_members(
        &self,
        namespace_id: Uuid,
        requester_id: Uuid,
    ) -> Result<Vec<IdentityNamespaceMembership>> {
        self.list_namespace_members_internal(namespace_id, requester_id)
            .await
    }

    async fn invite_namespace_member(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
        role: NamespaceRole,
        requester_id: Uuid,
    ) -> Result<NamespaceInvite> {
        self.invite_namespace_member_internal(namespace_id, identity_id, role, requester_id)
            .await
    }

    async fn list_namespace_invites(
        &self,
        identity_id: Uuid,
    ) -> Result<Vec<(NamespaceInvite, Namespace)>> {
        self.list_namespace_invites_internal(identity_id).await
    }

    async fn accept_namespace_invite(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
    ) -> Result<IdentityNamespaceMembership> {
        self.accept_namespace_invite_internal(namespace_id, identity_id)
            .await
    }

    async fn decline_namespace_invite(&self, namespace_id: Uuid, identity_id: Uuid) -> Result<()> {
        self.decline_namespace_invite_internal(namespace_id, identity_id)
            .await
    }

    async fn update_namespace_member(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
        role: NamespaceRole,
        requester_id: Uuid,
    ) -> Result<IdentityNamespaceMembership> {
        self.update_namespace_member_internal(namespace_id, identity_id, role, requester_id)
            .await
    }

    async fn remove_namespace_member(
        &self,
        namespace_id: Uuid,
        identity_id: Uuid,
        requester_id: Uuid,
    ) -> Result<()> {
        self.remove_namespace_member_internal(namespace_id, identity_id, requester_id)
            .await
    }
}

/// Turns a policy decision into the service result. A refusal is the
/// caller's error (the API answers 4xx), never an internal one; a frozen
/// identity keeps its own error so clients can tell it apart.
pub(super) fn ensure_policy_allows(
    decision: &zid_policy::PolicyDecision,
    identity_id: Uuid,
) -> Result<()> {
    if decision.verdict == zid_policy::Verdict::Allow {
        return Ok(());
    }
    if decision
        .audit_tags
        .iter()
        .any(|tag| tag == "identity_frozen")
    {
        return Err(IdentityCoreError::IdentityFrozen(identity_id));
    }
    Err(IdentityCoreError::PolicyDenied(decision.reason.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::mocks::MockEventPublisher;
    use zid_policy::PolicyEngineImpl;
    use zid_storage::EncryptedStorage;

    #[tokio::test]
    async fn test_create_identity() {
        let storage: Arc<EncryptedStorage> = Arc::new(EncryptedStorage::open_test().unwrap());
        let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
        let events = Arc::new(MockEventPublisher);
        let service = IdentityCoreService::new(policy, events, storage);

        let request = test_support::create_identity_request();
        let identity_id = request.identity_id;

        let identity = service.create_identity(request).await.unwrap();
        assert_eq!(identity.identity_id, identity_id);
        assert_eq!(identity.status, IdentityStatus::Active);
    }

    #[tokio::test]
    async fn create_identity_rejects_a_signature_for_another_machine() {
        let storage: Arc<EncryptedStorage> = Arc::new(EncryptedStorage::open_test().unwrap());
        let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
        let service = IdentityCoreService::new(policy, Arc::new(MockEventPublisher), storage);

        let mut request = test_support::create_identity_request();
        let other = test_support::machine_key(request.identity_id, request.machine_key.machine_id);
        request.machine_key.public_key = other.public_key;

        assert!(matches!(
            service.create_identity(request).await,
            Err(IdentityCoreError::InvalidAuthorizationSignature)
        ));
    }
}
