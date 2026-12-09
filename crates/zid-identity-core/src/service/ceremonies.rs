//! Identity ceremonies: freeze, unfreeze and rotate.
//! Recovery lives in `recovery.rs`, machine revocation in `revocation.rs`.
//!
//! # Decision: freeze is cheap, unfreeze is not, and neither is a dead end
//!
//! - Freeze is the panic button: one approval from any active machine of
//!   the identity is enough, so a user who still holds one device can lock
//!   the identity at once.
//! - Unfreeze needs approvals from two different active machines when the
//!   identity has two or more, else from its only one. It needs no session:
//!   a frozen identity cannot have one, and the machine signatures are the
//!   authorization. A frozen identity with no usable machines (a lost or
//!   stolen device among them) recovers first: recovery works on frozen
//!   identities, revokes every other machine and keeps the freeze, and the
//!   recovered machine, now the only active one, approves the unfreeze.
//! - Approvals sign a client-chosen timestamp (see
//!   [`freeze_approval_message`] and [`unfreeze_approval_message`]); it must
//!   be within the approval window, and each signed request is accepted once,
//!   claimed in `used_nonces` before the state changes.

use crate::{errors::*, traits::IdentityCore, types::*};
use tracing::info;
use uuid::Uuid;
use zid_crypto::SignaturePurpose;
use zid_policy::PolicyEngine;
use zid_storage::{
    traits::BatchExt, Storage, CF_MACHINE_KEYS, CF_MACHINE_KEYS_BY_IDENTITY, CF_USED_NONCES,
};

use super::{EventPublisher, IdentityCoreService, APPROVAL_EXPIRY_SECS};

/// Approvals an unfreeze needs from an identity with `active` machines.
fn unfreeze_threshold(active: usize) -> usize {
    if active >= 2 {
        2
    } else {
        1
    }
}

/// The timestamp every approval of a request signs (the first one's).
fn signed_timestamp(approvals: &[Approval]) -> Result<u64> {
    approvals.first().map(|approval| approval.timestamp).ok_or(
        IdentityCoreError::InsufficientApprovals {
            required: 1,
            provided: 0,
        },
    )
}

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    /// Freeze an identity (internal implementation)
    pub(super) async fn freeze_identity_internal(
        &self,
        identity_id: Uuid,
        reason: FreezeReason,
        approvals: Vec<Approval>,
    ) -> Result<()> {
        let identity = self.get_identity(identity_id).await?;

        if identity.status == IdentityStatus::Frozen {
            return Err(IdentityCoreError::AlreadyFrozen(identity_id));
        }

        let active_machines = self.list_active_machines(identity_id).await?;
        let timestamp = signed_timestamp(&approvals)?;
        let message = freeze_approval_message(identity_id, &reason, timestamp);
        self.verify_approval_signatures(
            SignaturePurpose::FreezeApproval,
            &message,
            &approvals,
            &active_machines,
        )?;
        self.claim_ceremony("freeze", identity_id, timestamp)
            .await?;

        self.persist_freeze(identity_id, identity, &reason).await
    }

    /// Unfreeze an identity (internal implementation). See the module docs.
    pub(super) async fn unfreeze_identity_internal(
        &self,
        identity_id: Uuid,
        approvals: Vec<Approval>,
    ) -> Result<()> {
        let identity = self.get_identity(identity_id).await?;

        if identity.status != IdentityStatus::Frozen {
            return Err(IdentityCoreError::NotFrozen(identity_id));
        }

        let active_machines = self.list_active_machines(identity_id).await?;
        if active_machines.is_empty() {
            return Err(IdentityCoreError::NoMachinesForUnfreeze {
                message: "No active machine can approve; recover the identity first".to_string(),
            });
        }

        let required = unfreeze_threshold(active_machines.len());
        if approvals.len() < required {
            return Err(IdentityCoreError::InsufficientApprovals {
                required,
                provided: approvals.len(),
            });
        }

        let timestamp = signed_timestamp(&approvals)?;
        let message = unfreeze_approval_message(identity_id, timestamp);
        self.verify_approval_signatures(
            SignaturePurpose::UnfreezeApproval,
            &message,
            &approvals,
            &active_machines,
        )?;
        self.claim_ceremony("unfreeze", identity_id, timestamp)
            .await?;

        self.persist_unfreeze(identity).await
    }

    /// Mark a signed ceremony request as used, failing if it already was.
    /// Runs after the signatures are verified, so only a valid request can
    /// spend its key. The claim outlives the approval window.
    async fn claim_ceremony(&self, kind: &str, identity_id: Uuid, timestamp: u64) -> Result<()> {
        let key = format!("ceremony:{kind}:{identity_id}:{timestamp}");
        let expiry = timestamp.saturating_add(APPROVAL_EXPIRY_SECS + 60);
        if !self
            .storage
            .put_if_absent(CF_USED_NONCES, &key, &expiry)
            .await?
        {
            return Err(IdentityCoreError::CeremonyReplayed(identity_id));
        }
        Ok(())
    }

    async fn persist_unfreeze(&self, identity: Identity) -> Result<()> {
        let identity_id = identity.identity_id;
        let updated = Identity {
            status: IdentityStatus::Active,
            frozen_at: None,
            frozen_reason: None,
            updated_at: current_timestamp(),
            ..identity.clone()
        };
        self.swap_identity(&identity, &updated).await?;

        info!("Identity unfrozen: {}", identity_id);
        Ok(())
    }

    /// Rotate neural key (internal implementation)
    pub(super) async fn rotate_neural_key_internal(&self, request: RotationRequest) -> Result<()> {
        let identity = self.get_identity(request.identity_id).await?;

        if request.approvals.len() < 2 {
            return Err(IdentityCoreError::InsufficientApprovals {
                required: 2,
                provided: request.approvals.len(),
            });
        }

        let active_machines = self.list_active_machines(request.identity_id).await?;

        let RotationRequest {
            identity_id,
            new_identity_signing_public_key,
            new_machines,
            approvals,
        } = request;

        self.validate_rotation_approvals(
            identity_id,
            &new_identity_signing_public_key,
            &approvals,
            &active_machines,
        )?;
        self.execute_rotation_batch(
            identity,
            identity_id,
            new_identity_signing_public_key,
            new_machines,
            active_machines,
        )
        .await
    }

    async fn persist_freeze(
        &self,
        identity_id: Uuid,
        identity: Identity,
        reason: &FreezeReason,
    ) -> Result<()> {
        let now = current_timestamp();
        let updated = Identity {
            status: IdentityStatus::Frozen,
            frozen_at: Some(now),
            frozen_reason: Some(reason.to_string()),
            updated_at: now,
            ..identity.clone()
        };
        self.swap_identity(&identity, &updated).await?;

        let sequence = self.next_event_sequence(identity_id).await?;
        self.event_publisher
            .publish(RevocationEvent {
                event_id: Uuid::new_v4(),
                event_type: EventType::IdentityFrozen,
                namespace_id: identity_id,
                identity_id,
                machine_id: None,
                session_id: None,
                sequence,
                timestamp: current_timestamp(),
                reason: reason.to_string(),
            })
            .await?;

        info!("Identity frozen: {}", identity_id);
        Ok(())
    }

    fn validate_rotation_approvals(
        &self,
        identity_id: Uuid,
        new_identity_signing_public_key: &[u8],
        approvals: &[Approval],
        active_machines: &[MachineKey],
    ) -> Result<()> {
        let mut message = Vec::with_capacity(6 + 16 + 32 + 8);
        message.extend_from_slice(b"rotate");
        message.extend_from_slice(identity_id.as_bytes());
        message.extend_from_slice(new_identity_signing_public_key);

        if let Some(first_approval) = approvals.first() {
            message.extend_from_slice(&first_approval.timestamp.to_be_bytes());
        }

        self.verify_approval_signatures(
            SignaturePurpose::RotationApproval,
            &message,
            approvals,
            active_machines,
        )?;
        Ok(())
    }

    /// Swap the identity to its new key (against the record read at the
    /// start, so a freeze or disable since then makes the rotation fail),
    /// then write the machines in one batch. A batch failure puts the old
    /// key back.
    async fn execute_rotation_batch(
        &self,
        identity: Identity,
        identity_id: Uuid,
        new_identity_signing_public_key: Vec<u8>,
        new_machines: Vec<MachineKey>,
        active_machines: Vec<MachineKey>,
    ) -> Result<()> {
        let updated = Identity {
            identity_signing_public_key: new_identity_signing_public_key,
            updated_at: current_timestamp(),
            ..identity.clone()
        };
        self.swap_identity(&identity, &updated).await?;
        if let Err(error) = self
            .commit_rotated_machines(identity_id, new_machines, active_machines)
            .await
        {
            self.revert_identity(&updated, &identity).await;
            return Err(error);
        }
        info!("Neural key rotated for identity: {}", identity_id);
        Ok(())
    }

    /// Put `previous` back after a failed write that followed the swap to
    /// `updated`. If the record changed again meanwhile it is left alone.
    pub(super) async fn revert_identity(&self, updated: &Identity, previous: &Identity) {
        if let Err(error) = self.swap_identity(updated, previous).await {
            tracing::error!(
                identity_id = %previous.identity_id,
                %error,
                "Could not revert identity after a failed write"
            );
        }
    }

    /// Revoke the old machines and insert the new ones in one batch.
    async fn commit_rotated_machines(
        &self,
        identity_id: Uuid,
        new_machines: Vec<MachineKey>,
        active_machines: Vec<MachineKey>,
    ) -> Result<()> {
        let mut batch = self.storage.batch();
        for machine in active_machines {
            let mut revoked_machine = machine;
            revoked_machine.revoked = true;
            revoked_machine.revoked_at = Some(current_timestamp());
            batch.put(
                CF_MACHINE_KEYS,
                &revoked_machine.machine_id,
                &revoked_machine,
            )?;
        }

        // New machines are inserts: a machine_id that is already taken (by
        // any identity) fails the whole rotation and changes nothing.
        for new_machine in new_machines {
            batch.insert(CF_MACHINE_KEYS, &new_machine.machine_id, &new_machine)?;
            let index_key = (identity_id, new_machine.machine_id);
            batch.put(CF_MACHINE_KEYS_BY_IDENTITY, &index_key, &())?;
        }

        batch.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "ceremonies_tests.rs"]
mod tests;
