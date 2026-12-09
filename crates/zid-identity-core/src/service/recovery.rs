//! Session-less identity recovery.
//!
//! # Decision
//!
//! Recovery must work when every device is lost, so it does not need a
//! session or approvals from existing machines. It is authorized by proof of
//! the identity key: the client rebuilds that key from its Neural Shards and
//! signs [`canonicalize_recovery_message`] under
//! [`SignaturePurpose::IdentityRecovery`], covering the new machine's public
//! key (derived from a fresh device root on the new machine), a timestamp and
//! a random nonce. Recovery keeps the existing identity ID.
//!
//! # Invariants
//!
//! - Only self-sovereign identities that are active or frozen can be
//!   recovered; recovery keeps a freeze in place.
//! - The timestamp must be within [`RECOVERY_MAX_SKEW_SECS`] of server time.
//! - Each nonce is accepted once, across every server instance: it is
//!   claimed in `used_nonces` with [`Storage::put_if_absent`], which the
//!   shared database makes atomic, before anything else is written. Of
//!   concurrent copies of one request only the claimant proceeds; the rest
//!   fail with [`IdentityCoreError::RecoveryRequestReplayed`]. The claim
//!   expires past the timestamp window, after which the timestamp check
//!   alone rejects the request.
//! - A claimed nonce stays spent even if the recovery then fails (the machine
//!   already exists, or the batch fails): releasing it could let a copy of a
//!   request whose batch did commit run again. The client retries with a
//!   fresh nonce and signature.
//! - The batch enrolls the new machine and revokes every other active machine
//!   of the identity, all or nothing: the lost device may be in someone
//!   else's hands.

use tracing::info;
use uuid::Uuid;
use zid_crypto::{
    canonicalize_recovery_message, decode_machine_public_key, verify_identity_signature,
    SignaturePurpose,
};
use zid_policy::PolicyEngine;
use zid_storage::{
    traits::BatchExt, Storage, CF_MACHINE_KEYS, CF_MACHINE_KEYS_BY_IDENTITY, CF_USED_NONCES,
};

use super::{EventPublisher, IdentityCoreService};
use crate::{errors::*, types::*};

/// How far a recovery timestamp may be from server time, in seconds.
pub const RECOVERY_MAX_SKEW_SECS: u64 = 300;

/// Reason recorded on machines revoked by a recovery.
const RECOVERY_REVOCATION_REASON: &str = "Revoked by identity recovery";

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    /// Recover an identity onto a new machine (see the module docs).
    pub(super) async fn recover_identity_internal(&self, request: RecoveryRequest) -> Result<Uuid> {
        let identity = self.get_identity_internal(request.identity_id).await?;
        Self::check_recoverable(&identity)?;
        check_timestamp(request.timestamp, current_timestamp())?;
        Self::verify_recovery_signature(&identity, &request)?;

        self.claim_recovery_nonce(&request).await?;
        let machine_id = request.machine_key.machine_id;
        let revoked = self.commit_recovery(&request).await?;
        self.publish_recovery_revocations(request.identity_id, &revoked)
            .await?;

        info!(
            identity_id = %request.identity_id,
            machine_id = %machine_id,
            revoked_machines = revoked.len(),
            "Identity recovered onto a new machine"
        );
        Ok(machine_id)
    }

    fn check_recoverable(identity: &Identity) -> Result<()> {
        if !identity.tier.is_self_sovereign() {
            return Err(IdentityCoreError::SelfSovereignRequired(
                identity.identity_id,
            ));
        }
        match identity.status {
            // A frozen identity may recover, and stays frozen: otherwise one
            // whose devices are lost or stolen could never be unfrozen (see
            // `ceremonies.rs`). The recovered machine approves the unfreeze.
            IdentityStatus::Active | IdentityStatus::Frozen => Ok(()),
            status => Err(IdentityCoreError::IdentityNotActive {
                status,
                reason: "Cannot recover a non-active identity".to_string(),
            }),
        }
    }

    fn verify_recovery_signature(identity: &Identity, request: &RecoveryRequest) -> Result<()> {
        let machine = &request.machine_key;
        if machine.identity_id != identity.identity_id {
            return Err(IdentityCoreError::InvalidAuthorizationSignature);
        }
        decode_machine_public_key(&machine.public_key)
            .map_err(|_| IdentityCoreError::InvalidMachinePublicKey)?;
        let message = canonicalize_recovery_message(
            &identity.identity_id,
            &machine.machine_id,
            &machine.public_key,
            machine.capabilities.bits(),
            request.timestamp,
            &request.nonce,
        );
        verify_identity_signature(
            &identity.identity_signing_public_key,
            SignaturePurpose::IdentityRecovery,
            &message,
            &request.signature,
        )
        .map_err(|_| IdentityCoreError::InvalidAuthorizationSignature)
    }

    /// Atomically mark the request's nonce as used, failing if any instance
    /// already has.
    async fn claim_recovery_nonce(&self, request: &RecoveryRequest) -> Result<()> {
        let nonce_key = nonce_storage_key(&request.nonce);
        let nonce_expiry = request.timestamp + 2 * RECOVERY_MAX_SKEW_SECS + 60;
        let claimed = self
            .storage
            .put_if_absent(CF_USED_NONCES, &nonce_key, &nonce_expiry)
            .await?;
        if !claimed {
            return Err(IdentityCoreError::RecoveryRequestReplayed);
        }
        Ok(())
    }

    /// Enroll the new machine and revoke the others in one batch. Returns the
    /// revoked machines. The new machine is an insert, so a taken machine_id
    /// fails the batch with `MachineAlreadyExists` and revokes nothing.
    async fn commit_recovery(&self, request: &RecoveryRequest) -> Result<Vec<MachineKey>> {
        let identity_id = request.identity_id;
        let new_machine = &request.machine_key;
        let now = current_timestamp();
        let revoked: Vec<MachineKey> = self
            .list_active_machines(identity_id)
            .await?
            .into_iter()
            .map(|mut machine| {
                machine.revoked = true;
                machine.revoked_at = Some(now);
                machine
            })
            .collect();

        let mut batch = self.storage.batch();
        for machine in &revoked {
            batch.put(CF_MACHINE_KEYS, &machine.machine_id, machine)?;
        }
        batch.insert(CF_MACHINE_KEYS, &new_machine.machine_id, new_machine)?;
        batch.put(
            CF_MACHINE_KEYS_BY_IDENTITY,
            &(identity_id, new_machine.machine_id),
            &(),
        )?;
        super::machine::commit_new_machines(batch, new_machine.machine_id).await?;
        Ok(revoked)
    }

    async fn publish_recovery_revocations(
        &self,
        identity_id: Uuid,
        revoked: &[MachineKey],
    ) -> Result<()> {
        for machine in revoked {
            let sequence = self.next_event_sequence(machine.namespace_id).await?;
            self.event_publisher
                .publish(RevocationEvent {
                    event_id: Uuid::new_v4(),
                    event_type: EventType::MachineRevoked,
                    namespace_id: machine.namespace_id,
                    identity_id,
                    machine_id: Some(machine.machine_id),
                    session_id: None,
                    sequence,
                    timestamp: current_timestamp(),
                    reason: RECOVERY_REVOCATION_REASON.to_string(),
                })
                .await?;
        }
        Ok(())
    }
}

fn check_timestamp(timestamp: u64, now: u64) -> Result<()> {
    if timestamp.abs_diff(now) > RECOVERY_MAX_SKEW_SECS {
        return Err(IdentityCoreError::RecoveryRequestExpired);
    }
    Ok(())
}

/// Key of a spent recovery nonce in `used_nonces`.
fn nonce_storage_key(nonce: &[u8; 32]) -> String {
    let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    format!("recovery:{hex}")
}

#[cfg(test)]
#[path = "recovery_tests.rs"]
mod tests;
