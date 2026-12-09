//! Machine revocation: removing a device of an identity.
//!
//! Decision (device removal answered 500 for CLI and web devices):
//! - Authority is ownership. The caller's identity must own the target
//!   machine; a machine of another identity is reported as not found, so
//!   machine IDs cannot be probed.
//! - Policy is evaluated for the *acting* machine, the one the caller's
//!   session was issued to, never for the target. The target is often a lost
//!   device, and its capability bits say nothing about whether its owner may
//!   remove it. The old check required a `REVOKE` bit (0x10) on the target;
//!   zid assigns 0x10 to `MLS_MESSAGING`, so only MLS devices could be
//!   removed. The policy now requires `AUTHENTICATE` of the acting machine
//!   (see `zid_policy::Operation::required_capabilities`) and refuses an
//!   acting machine that is revoked or belongs to another identity.
//! - A refusal is `IdentityCoreError::PolicyDenied` (403 at the API), never
//!   an internal error.

use crate::{errors::*, traits::IdentityCore, types::*};
use tracing::info;
use uuid::Uuid;
use zid_policy::PolicyEngine;
use zid_storage::{Storage, CF_IDENTITIES, CF_MACHINE_KEYS, CF_NAMESPACES};

use super::{ensure_policy_allows, EventPublisher, IdentityCoreService};

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    /// Revoke a machine key (internal implementation)
    pub(super) async fn revoke_machine_key_internal(
        &self,
        machine_id: Uuid,
        requested_by: Uuid,
        acting_machine_id: Uuid,
        reason: String,
        ip_address: String,
        user_agent: String,
    ) -> Result<()> {
        let mut machine = self.get_machine_key(machine_id).await?;

        // Ownership first, so another identity learns nothing about the
        // machine, not even whether it is already revoked.
        Self::validate_revocation_permission(&machine, requested_by)?;

        if machine.revoked {
            return Err(IdentityCoreError::AlreadyRevoked(machine_id));
        }

        let acting = self
            .acting_machine(requested_by, acting_machine_id, &machine)
            .await?;
        self.evaluate_revocation_policy(&machine, &acting, ip_address, user_agent)
            .await?;
        self.persist_revocation(machine_id, &mut machine, &reason)
            .await
    }

    /// Any device of an identity may revoke any machine of that identity,
    /// itself included. A machine of another identity is reported as not
    /// found, so machine IDs cannot be probed through this call.
    fn validate_revocation_permission(machine: &MachineKey, requested_by: Uuid) -> Result<()> {
        if requested_by != machine.identity_id {
            return Err(IdentityCoreError::MachineNotFound(machine.machine_id));
        }

        Ok(())
    }

    /// The machine the caller's session was issued to. It must be a machine
    /// of the requesting identity; sessions are only issued to stored
    /// machines, so anything else is a refusal, not a lookup miss.
    async fn acting_machine(
        &self,
        requested_by: Uuid,
        acting_machine_id: Uuid,
        target: &MachineKey,
    ) -> Result<MachineKey> {
        if acting_machine_id == target.machine_id {
            return Ok(target.clone());
        }
        let acting: Option<MachineKey> = self
            .storage
            .get(CF_MACHINE_KEYS, &acting_machine_id)
            .await?;
        match acting {
            Some(machine) if machine.identity_id == requested_by => Ok(machine),
            _ => Err(IdentityCoreError::PolicyDenied(format!(
                "acting machine {acting_machine_id} is not a machine of identity {requested_by}"
            ))),
        }
    }

    async fn evaluate_revocation_policy(
        &self,
        target: &MachineKey,
        acting: &MachineKey,
        ip_address: String,
        user_agent: String,
    ) -> Result<()> {
        let identity_id = acting.identity_id;
        let reputation_score = self.policy.get_reputation(identity_id).await.unwrap_or(50);
        let identity: Option<Identity> = self.storage.get(CF_IDENTITIES, &identity_id).await?;
        let namespace: Option<Namespace> = self
            .storage
            .get(CF_NAMESPACES, &target.namespace_id)
            .await?;

        let policy_context = zid_policy::PolicyContext {
            identity_id,
            machine_id: Some(acting.machine_id),
            namespace_id: target.namespace_id,
            auth_method: zid_policy::AuthMethod::MachineKey,
            operation: zid_policy::Operation::RevokeMachine,
            resource: Some(zid_policy::Resource::Machine(target.machine_id)),
            ip_address,
            user_agent,
            timestamp: current_timestamp(),
            reputation_score,
            recent_failed_attempts: 0,
            identity_status: identity.as_ref().map(|i| policy_identity_status(i.status)),
            machine_revoked: Some(acting.revoked),
            machine_capabilities: Some(acting.capabilities.bits()),
            namespace_active: namespace.as_ref().map(|n| n.active),
        };

        let decision = self
            .policy
            .evaluate(policy_context)
            .await
            .map_err(|e| IdentityCoreError::Other(format!("Policy evaluation failed: {e}")))?;
        ensure_policy_allows(&decision, identity_id)
    }

    async fn persist_revocation(
        &self,
        machine_id: Uuid,
        machine: &mut MachineKey,
        reason: &str,
    ) -> Result<()> {
        machine.revoked = true;
        machine.revoked_at = Some(current_timestamp());

        self.storage
            .put(CF_MACHINE_KEYS, &machine_id, machine)
            .await?;

        let sequence = self.next_event_sequence(machine.namespace_id).await?;
        self.event_publisher
            .publish(RevocationEvent {
                event_id: Uuid::new_v4(),
                event_type: EventType::MachineRevoked,
                namespace_id: machine.namespace_id,
                identity_id: machine.identity_id,
                machine_id: Some(machine_id),
                session_id: None,
                sequence,
                timestamp: current_timestamp(),
                reason: reason.to_string(),
            })
            .await?;

        info!("Machine key revoked: {}, reason: {}", machine_id, reason);
        Ok(())
    }
}

fn policy_identity_status(status: IdentityStatus) -> zid_policy::IdentityStatus {
    match status {
        IdentityStatus::Active => zid_policy::IdentityStatus::Active,
        IdentityStatus::Disabled => zid_policy::IdentityStatus::Disabled,
        IdentityStatus::Frozen => zid_policy::IdentityStatus::Frozen,
        IdentityStatus::Deleted => zid_policy::IdentityStatus::Deleted,
    }
}
