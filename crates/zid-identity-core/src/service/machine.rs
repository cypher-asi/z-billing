//! Machine key operations: enroll, get, list.

use crate::{errors::*, traits::EventPublisher, types::*};
use tracing::info;
use uuid::Uuid;
use zid_crypto::{
    canonicalize_enrollment_message, decode_machine_public_key, verify_identity_signature,
    SignaturePurpose,
};
use zid_policy::PolicyEngine;
use zid_storage::{
    traits::BatchExt, Batch, Storage, StorageError, CF_IDENTITIES, CF_MACHINE_KEYS,
    CF_MACHINE_KEYS_BY_IDENTITY, CF_NAMESPACES,
};

use super::IdentityCoreService;

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    /// Enroll a new machine key for an identity
    pub(crate) async fn enroll_machine_key_internal(
        &self,
        identity_id: Uuid,
        machine_key: MachineKey,
        authorization_signature: Vec<u8>,
        ip_address: String,
        user_agent: String,
    ) -> Result<Uuid> {
        let reputation_score = self.policy.get_reputation(identity_id).await.unwrap_or(50);

        // Fetch identity for status check
        let identity: Option<Identity> = self.storage.get(CF_IDENTITIES, &identity_id).await?;
        let namespace: Option<Namespace> = self
            .storage
            .get(CF_NAMESPACES, &machine_key.namespace_id)
            .await?;

        let policy_context = zid_policy::PolicyContext {
            identity_id,
            machine_id: Some(machine_key.machine_id),
            namespace_id: machine_key.namespace_id,
            auth_method: zid_policy::AuthMethod::MachineKey,
            operation: zid_policy::Operation::EnrollMachine,
            resource: Some(zid_policy::Resource::Machine(machine_key.machine_id)),
            ip_address,
            user_agent,
            timestamp: machine_key.created_at,
            reputation_score,
            recent_failed_attempts: 0,
            identity_status: identity.as_ref().map(|i| match i.status {
                IdentityStatus::Active => zid_policy::IdentityStatus::Active,
                IdentityStatus::Disabled => zid_policy::IdentityStatus::Disabled,
                IdentityStatus::Frozen => zid_policy::IdentityStatus::Frozen,
                IdentityStatus::Deleted => zid_policy::IdentityStatus::Deleted,
            }),
            machine_revoked: None, // New machine being enrolled
            // Enrollment is authorized by the identity signature checked
            // below; the new machine is the target of the operation, and a
            // target's capabilities are never checked.
            machine_capabilities: None,
            namespace_active: namespace.as_ref().map(|n| n.active),
        };

        let decision =
            self.policy.evaluate(policy_context).await.map_err(|e| {
                IdentityCoreError::Other(format!("Policy evaluation failed: {}", e))
            })?;

        super::ensure_policy_allows(&decision, identity_id)?;

        let identity = self.get_identity_internal(identity_id).await?;

        if identity.status != IdentityStatus::Active {
            return Err(IdentityCoreError::IdentityNotActive {
                status: identity.status,
                reason: "Cannot enroll machines for non-active identity".to_string(),
            });
        }

        self.ensure_namespace_member(identity_id, machine_key.namespace_id)
            .await?;

        // Verify authorization signature
        let message = canonicalize_enrollment_message(
            &machine_key.machine_id,
            &machine_key.namespace_id,
            &machine_key.public_key,
            machine_key.capabilities.bits(),
            machine_key.created_at,
        );

        decode_machine_public_key(&machine_key.public_key)
            .map_err(|_| IdentityCoreError::InvalidMachinePublicKey)?;
        verify_identity_signature(
            &identity.identity_signing_public_key,
            SignaturePurpose::MachineEnrollment,
            &message,
            &authorization_signature,
        )
        .map_err(|_| IdentityCoreError::InvalidAuthorizationSignature)?;

        self.store_enrolled_machine(identity_id, &machine_key)
            .await?;

        info!("Machine key enrolled: {}", machine_key.machine_id);
        Ok(machine_key.machine_id)
    }

    /// Store a newly enrolled machine. The record is an insert, so a
    /// machine_id that is already taken (by this identity or another one)
    /// fails with `MachineAlreadyExists` and nothing is written; a check
    /// before a put would leave a race in which two requests both pass.
    async fn store_enrolled_machine(
        &self,
        identity_id: Uuid,
        machine_key: &MachineKey,
    ) -> Result<()> {
        let mut batch = self.storage.batch();
        batch.insert(CF_MACHINE_KEYS, &machine_key.machine_id, machine_key)?;
        // Keyed under the machine just inserted, so an existing row is stale.
        let index_key = (identity_id, machine_key.machine_id);
        batch.put(CF_MACHINE_KEYS_BY_IDENTITY, &index_key, &())?;
        commit_new_machines(batch, machine_key.machine_id).await
    }

    /// A machine may only be enrolled into a namespace its identity belongs
    /// to (the personal namespace has the identity's ID).
    async fn ensure_namespace_member(&self, identity_id: Uuid, namespace_id: Uuid) -> Result<()> {
        match self
            .get_namespace_membership_internal(identity_id, namespace_id)
            .await?
        {
            Some(_) => Ok(()),
            None => Err(IdentityCoreError::NotNamespaceMember {
                identity_id,
                namespace_id,
            }),
        }
    }

    /// Get a machine key by ID
    pub(crate) async fn get_machine_key_internal(&self, machine_id: Uuid) -> Result<MachineKey> {
        self.storage
            .get(CF_MACHINE_KEYS, &machine_id)
            .await?
            .ok_or(IdentityCoreError::MachineNotFound(machine_id))
    }

    /// List machines for an identity in a specific namespace
    pub(crate) async fn list_machines_internal(
        &self,
        identity_id: Uuid,
        namespace_id: Uuid,
    ) -> Result<Vec<MachineKey>> {
        let all_machines = self.list_active_machines(identity_id).await?;

        let machines: Vec<MachineKey> = all_machines
            .into_iter()
            .filter(|m| m.namespace_id == namespace_id)
            .collect();

        Ok(machines)
    }
}

/// Commit a batch whose machine records are inserts: a taken machine_id
/// fails the whole batch with `MachineAlreadyExists` and writes nothing.
pub(super) async fn commit_new_machines(batch: Box<dyn Batch>, machine_id: Uuid) -> Result<()> {
    match batch.commit().await {
        Ok(()) => Ok(()),
        Err(StorageError::AlreadyExists) => {
            Err(IdentityCoreError::MachineAlreadyExists(machine_id))
        }
        Err(e) => Err(e.into()),
    }
}
