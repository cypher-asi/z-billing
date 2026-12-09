//! Identity upgrade ceremony: managed -> self-sovereign (self-custody).
//!
//! A managed identity's signing key is held by the server (see
//! [`crate::managed_keys`]), so the client cannot sign the upgrade with it.
//! The upgrade instead runs like this:
//! 1. The client generates a Neural Key, derives its new Identity Signing
//!    Key (ISK) and a first machine key, and signs both the upgrade message
//!    and that machine's enrollment message with the new ISK.
//! 2. The caller passes when the user last signed in; the upgrade is refused
//!    unless that sign-in is at most [`REAUTH_MAX_AGE_SECS`] old.
//! 3. The server signs the same upgrade message with the managed key, on the
//!    user's behalf: the handover signature.
//! 4. One batch switches the identity to the new key and the self-sovereign
//!    tier, deletes the sealed managed key, enrolls the machine and stores
//!    the [`IdentityUpgradeRecord`].
//!
//! Invariants and failure modes:
//! - Nothing is written unless the re-authentication is fresh and every
//!   signature verifies.
//! - After the commit the server holds no key that signs for the identity:
//!   the managed key record is deleted, and `managed_signing_key` refuses
//!   any identity that is not managed.
//! - An identity is upgraded at most once: the upgrade record is inserted
//!   insert-only in the same batch, so of two racing upgrades one fails.

use crate::{errors::*, traits::EventPublisher, types::*};
use tracing::info;
use uuid::Uuid;
use zid_crypto::{
    canonicalize_enrollment_message, current_timestamp, decode_machine_public_key,
    sign_as_identity, verify_identity_signature, MachineKeyCapabilities, SignaturePurpose,
};
use zid_policy::PolicyEngine;
use zid_storage::{
    traits::BatchExt, Storage, StorageError, CF_IDENTITY_UPGRADES, CF_MACHINE_KEYS,
    CF_MACHINE_KEYS_BY_IDENTITY, CF_MANAGED_IDENTITY_KEYS,
};

use super::IdentityCoreService;

/// Oldest sign-in, in seconds, that may authorize an upgrade.
pub const REAUTH_MAX_AGE_SECS: u64 = 300;
/// Sign-in times this far ahead of the local clock still count (instances
/// of one deployment may disagree slightly about the time).
const MAX_CLOCK_SKEW_SECS: u64 = 30;

/// Request to upgrade identity from managed to self-sovereign
#[derive(Debug, Clone)]
pub struct UpgradeIdentityRequest {
    /// Identity to upgrade
    pub identity_id: Uuid,
    /// New identity signing public key (derived from the client's Neural Key)
    pub new_identity_signing_public_key: Vec<u8>,
    /// BLAKE3 hash commitment of the Neural Key
    pub neural_key_commitment: [u8; 32],
    /// Signature of the upgrade message by the NEW identity signing key
    pub new_key_signature: Vec<u8>,
    /// First self-custody machine (identity and namespace: `identity_id`)
    pub machine_key: MachineKey,
    /// Enrollment signature of `machine_key` by the NEW identity signing key
    pub machine_authorization_signature: Vec<u8>,
    /// Unix seconds when the user last signed in (start of their session)
    pub authenticated_at: u64,
}

/// Response from upgrade ceremony
#[derive(Debug, Clone)]
pub struct UpgradeIdentityResponse {
    /// The identity as stored after the upgrade
    pub identity: Identity,
    /// The stored handover record
    pub record: IdentityUpgradeRecord,
}

/// Tier status response
#[derive(Debug, Clone)]
pub struct TierStatusResponse {
    /// Current tier
    pub tier: IdentityTier,
    /// Number of linked auth methods
    pub auth_methods_count: usize,
    /// Whether identity can be upgraded
    pub can_upgrade: bool,
    /// Requirements for upgrade (if any)
    pub upgrade_requirements: Vec<String>,
}

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    /// Upgrade a managed identity to self-sovereign; see the module docs.
    pub async fn upgrade_identity(
        &self,
        request: UpgradeIdentityRequest,
    ) -> Result<UpgradeIdentityResponse> {
        let identity_id = request.identity_id;
        ensure_upgradable(&self.get_identity_internal(identity_id).await?)?;
        ensure_fresh_authentication(request.authenticated_at, current_timestamp())?;
        let message = upgrade_message(&request);
        verify_new_key_signature(&request, &message)?;
        verify_first_machine(&request)?;
        self.ensure_machine_id_free(request.machine_key.machine_id)
            .await?;

        let handover_signature = self.sign_handover(identity_id, &message).await?;
        // Re-read: loading the managed key may have repaired its public key.
        let identity = self.get_identity_internal(identity_id).await?;
        ensure_upgradable(&identity)?;
        verify_identity_signature(
            &identity.identity_signing_public_key,
            SignaturePurpose::IdentityUpgrade,
            &message,
            &handover_signature,
        )
        .map_err(|_| {
            IdentityCoreError::Other(format!(
                "managed key of {identity_id} does not match its identity record"
            ))
        })?;

        let record = upgrade_record(&identity, &request, handover_signature);
        let identity = self.commit_upgrade(identity, &request, &record).await?;
        info!(
            identity_id = %identity_id,
            machine_id = %record.machine_id,
            "Identity upgraded to self-sovereign; managed key deleted"
        );
        Ok(UpgradeIdentityResponse { identity, record })
    }

    /// Get tier status for an identity.
    ///
    /// `auth_methods_count` is reported, not required: a self-sovereign
    /// identity is recovered with its Neural Key, not with linked methods.
    pub async fn get_tier_status(
        &self,
        identity_id: Uuid,
        auth_methods_count: usize,
    ) -> Result<TierStatusResponse> {
        let identity = self.get_identity_internal(identity_id).await?;
        let mut requirements = Vec::new();
        if identity.tier.is_managed() && identity.status != IdentityStatus::Active {
            requirements.push("Identity must be active".to_string());
        }
        Ok(TierStatusResponse {
            tier: identity.tier,
            auth_methods_count,
            can_upgrade: identity.tier.is_managed() && requirements.is_empty(),
            upgrade_requirements: requirements,
        })
    }

    /// Sign `message` with the identity's managed key, on the user's behalf.
    async fn sign_handover(&self, identity_id: Uuid, message: &[u8]) -> Result<Vec<u8>> {
        let managed_key = self.managed_signing_key(identity_id).await?;
        Ok(sign_as_identity(
            &managed_key,
            SignaturePurpose::IdentityUpgrade,
            message,
        )?)
    }

    async fn ensure_machine_id_free(&self, machine_id: Uuid) -> Result<()> {
        if self.storage.exists(CF_MACHINE_KEYS, &machine_id).await? {
            return Err(IdentityCoreError::MachineAlreadyExists(machine_id));
        }
        Ok(())
    }

    /// Commit the upgrade; returns the upgraded identity.
    ///
    /// The identity is swapped first, against the record read and checked
    /// above, so a freeze or disable since then fails the upgrade with
    /// `ConcurrentUpdate` instead of being overwritten. The other records
    /// follow in one batch; if it fails the identity is put back.
    async fn commit_upgrade(
        &self,
        identity: Identity,
        request: &UpgradeIdentityRequest,
        record: &IdentityUpgradeRecord,
    ) -> Result<Identity> {
        let upgraded = Identity {
            identity_signing_public_key: record.new_public_key.clone(),
            tier: IdentityTier::SelfSovereign,
            neural_key_commitment: Some(record.neural_key_commitment),
            updated_at: record.upgraded_at,
            ..identity.clone()
        };
        self.swap_identity(&identity, &upgraded).await?;
        match self.commit_upgrade_records(request, record).await {
            Ok(()) => Ok(upgraded),
            Err(error) => {
                self.revert_identity(&upgraded, &identity).await;
                match error {
                    StorageError::AlreadyExists => Err(self.upgrade_conflict(request).await),
                    e => Err(e.into()),
                }
            }
        }
    }

    /// Write the upgrade record and first machine and delete the managed
    /// key, in one batch. The record is an insert, so an identity upgrades
    /// once.
    async fn commit_upgrade_records(
        &self,
        request: &UpgradeIdentityRequest,
        record: &IdentityUpgradeRecord,
    ) -> std::result::Result<(), StorageError> {
        let identity_id = request.identity_id;
        let machine = &request.machine_key;
        let mut batch = self.storage.batch();
        batch.insert(CF_IDENTITY_UPGRADES, &identity_id, record)?;
        batch.delete(CF_MANAGED_IDENTITY_KEYS, &identity_id)?;
        batch.insert(CF_MACHINE_KEYS, &machine.machine_id, machine)?;
        let index_key = (identity_id, machine.machine_id);
        batch.put(CF_MACHINE_KEYS_BY_IDENTITY, &index_key, &())?;
        batch.commit().await
    }

    /// Why an insert of the upgrade batch found its key taken.
    async fn upgrade_conflict(&self, request: &UpgradeIdentityRequest) -> IdentityCoreError {
        let identity_id = request.identity_id;
        match self.get_identity_internal(identity_id).await {
            Ok(identity) if !identity.tier.is_managed() => {
                IdentityCoreError::AlreadySelfSovereign(identity_id)
            }
            Ok(_) => IdentityCoreError::MachineAlreadyExists(request.machine_key.machine_id),
            Err(e) => e,
        }
    }
}

fn ensure_upgradable(identity: &Identity) -> Result<()> {
    if !identity.tier.is_managed() {
        return Err(IdentityCoreError::AlreadySelfSovereign(
            identity.identity_id,
        ));
    }
    if identity.status != IdentityStatus::Active {
        return Err(IdentityCoreError::IdentityNotActive {
            status: identity.status,
            reason: "Identity must be active to upgrade".to_string(),
        });
    }
    Ok(())
}

/// Refuse unless the sign-in at `authenticated_at` is recent at `now`.
fn ensure_fresh_authentication(authenticated_at: u64, now: u64) -> Result<()> {
    let too_old = now.saturating_sub(authenticated_at) > REAUTH_MAX_AGE_SECS;
    let from_future = authenticated_at > now.saturating_add(MAX_CLOCK_SKEW_SECS);
    if too_old || from_future {
        return Err(IdentityCoreError::ReauthenticationRequired {
            max_age_secs: REAUTH_MAX_AGE_SECS,
        });
    }
    Ok(())
}

fn upgrade_message(request: &UpgradeIdentityRequest) -> Vec<u8> {
    zid_crypto::canonicalize_upgrade_message(
        &request.identity_id,
        &request.new_identity_signing_public_key,
        &request.neural_key_commitment,
    )
}

/// The new key must sign the upgrade itself: proof the client holds it.
fn verify_new_key_signature(request: &UpgradeIdentityRequest, message: &[u8]) -> Result<()> {
    verify_identity_signature(
        &request.new_identity_signing_public_key,
        SignaturePurpose::IdentityUpgrade,
        message,
        &request.new_key_signature,
    )
    .map_err(|_| IdentityCoreError::InvalidAuthorizationSignature)
}

/// The first machine belongs to the identity's personal namespace, can sign
/// in, and is enrolled by the new key.
fn verify_first_machine(request: &UpgradeIdentityRequest) -> Result<()> {
    let machine = &request.machine_key;
    if machine.identity_id != request.identity_id || machine.namespace_id != request.identity_id {
        return Err(IdentityCoreError::InvalidUpgradeRequest(
            "the machine must belong to the upgraded identity's personal namespace".to_string(),
        ));
    }
    if !machine
        .capabilities
        .contains(MachineKeyCapabilities::AUTHENTICATE)
    {
        return Err(IdentityCoreError::InvalidUpgradeRequest(
            "the machine needs the AUTHENTICATE capability to sign in".to_string(),
        ));
    }
    decode_machine_public_key(&machine.public_key)
        .map_err(|_| IdentityCoreError::InvalidMachinePublicKey)?;
    let message = canonicalize_enrollment_message(
        &machine.machine_id,
        &machine.namespace_id,
        &machine.public_key,
        machine.capabilities.bits(),
        machine.created_at,
    );
    verify_identity_signature(
        &request.new_identity_signing_public_key,
        SignaturePurpose::MachineEnrollment,
        &message,
        &request.machine_authorization_signature,
    )
    .map_err(|_| IdentityCoreError::InvalidAuthorizationSignature)
}

fn upgrade_record(
    identity: &Identity,
    request: &UpgradeIdentityRequest,
    handover_signature: Vec<u8>,
) -> IdentityUpgradeRecord {
    IdentityUpgradeRecord {
        identity_id: identity.identity_id,
        previous_public_key: identity.identity_signing_public_key.clone(),
        new_public_key: request.new_identity_signing_public_key.clone(),
        neural_key_commitment: request.neural_key_commitment,
        handover_signature,
        new_key_signature: request.new_key_signature.clone(),
        machine_id: request.machine_key.machine_id,
        authenticated_at: request.authenticated_at,
        upgraded_at: current_timestamp(),
    }
}

#[cfg(test)]
#[path = "upgrade_tests.rs"]
mod tests;
