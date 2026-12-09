//! The login virtual machine: the machine record that email, OAuth and
//! wallet sessions are bound to.
//!
//! Invariants:
//! - A login virtual machine belongs to the identity it serves; its
//!   `identity_id` is checked every time it is used.
//! - Its id is random (`Uuid::new_v4`) and recorded in
//!   `CF_LOGIN_VIRTUAL_MACHINES`, so nobody can claim it before the server
//!   creates it. It is created with inserts and never overwrites a machine.
//! - Its key is random and its private half is discarded: it never signs
//!   anything and only carries `AUTHENTICATE`.
//!
//! Migration: earlier builds derived the id from the identity id
//! ([`legacy_virtual_machine_id`]), which anyone can compute, and reused any
//! machine stored under it. With no recorded machine, the legacy record is
//! adopted only if it exists, belongs to the identity, is not revoked and
//! carries only `AUTHENTICATE`; otherwise a fresh machine is created.
//! Sessions issued earlier keep the machine they were issued on.

use tracing::{info, warn};
use uuid::Uuid;
use zid_crypto::{current_timestamp, hkdf_derive_32, MachineKeyCapabilities};
use zid_identity_core::{IdentityCore, MachineKey};
use zid_policy::PolicyEngine;
use zid_storage::column_families::{CF_LOGIN_VIRTUAL_MACHINES, CF_MACHINE_KEYS};
use zid_storage::traits::BatchExt;
use zid_storage::{Storage, StorageError};

use super::AuthMethodsService;
use crate::errors::{AuthMethodsError, Result};

/// How long a login virtual machine stays valid after its last use.
const VIRTUAL_MACHINE_TTL_SECS: u64 = 86_400;

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// The login virtual machine of `identity_id`, created on first use.
    ///
    /// SECURITY NOTE: virtual machines are a convenience for sign-in
    /// methods without a device key. Users should be encouraged to enroll
    /// real device-based machines for full security.
    pub(super) async fn create_virtual_machine(&self, identity_id: Uuid) -> Result<Uuid> {
        let recorded: Option<Uuid> = self
            .storage
            .get(CF_LOGIN_VIRTUAL_MACHINES, &identity_id)
            .await?;
        let machine_id = match recorded {
            Some(machine_id) => self.use_recorded_machine(identity_id, machine_id).await?,
            None => self.record_first_machine(identity_id).await?,
        };
        info!(%machine_id, %identity_id, "Using login virtual machine");
        Ok(machine_id)
    }

    /// The recorded machine, refreshed; replaced when revoked or missing.
    async fn use_recorded_machine(&self, identity_id: Uuid, machine_id: Uuid) -> Result<Uuid> {
        match self.load_machine(machine_id).await? {
            Some(machine) if machine.identity_id != identity_id => {
                Err(AuthMethodsError::MachineNotOwned {
                    machine_id,
                    identity_id,
                })
            }
            Some(machine) if !machine.revoked => {
                self.touch_machine(&machine).await?;
                Ok(machine_id)
            }
            _ => self.replace_machine(identity_id, machine_id).await,
        }
    }

    /// Create a fresh machine and record it in place of `old_machine_id`.
    async fn replace_machine(&self, identity_id: Uuid, old_machine_id: Uuid) -> Result<Uuid> {
        let machine = new_virtual_machine(identity_id, Uuid::new_v4())?;
        let mut batch = self.storage.batch();
        batch.insert(CF_MACHINE_KEYS, &machine.machine_id, &machine)?;
        batch.commit().await?;
        // A concurrent sign-in may have replaced it first. This machine
        // still belongs to the identity, so the session may use it.
        let recorded = self
            .storage
            .compare_and_swap(
                CF_LOGIN_VIRTUAL_MACHINES,
                &identity_id,
                &old_machine_id,
                &machine.machine_id,
            )
            .await?;
        info!(
            machine_id = %machine.machine_id,
            %old_machine_id,
            %identity_id,
            recorded,
            "Replaced revoked or missing login virtual machine"
        );
        Ok(machine.machine_id)
    }

    /// Record the identity's first login machine: an adoptable legacy
    /// machine, or a fresh one inserted in the same batch as the record.
    async fn record_first_machine(&self, identity_id: Uuid) -> Result<Uuid> {
        let adopted = self.adoptable_legacy_machine(identity_id).await?;
        let mut batch = self.storage.batch();
        let machine_id = match &adopted {
            Some(legacy) => legacy.machine_id,
            None => {
                let machine = new_virtual_machine(identity_id, Uuid::new_v4())?;
                batch.insert(CF_MACHINE_KEYS, &machine.machine_id, &machine)?;
                machine.machine_id
            }
        };
        batch.insert(CF_LOGIN_VIRTUAL_MACHINES, &identity_id, &machine_id)?;
        match batch.commit().await {
            Ok(()) => {
                if let Some(legacy) = &adopted {
                    self.touch_machine(legacy).await?;
                }
                Ok(machine_id)
            }
            // A concurrent first sign-in recorded its machine first.
            Err(StorageError::AlreadyExists) => {
                let recorded: Uuid = self
                    .storage
                    .get(CF_LOGIN_VIRTUAL_MACHINES, &identity_id)
                    .await?
                    .ok_or(AuthMethodsError::Storage(StorageError::AlreadyExists))?;
                self.use_recorded_machine(identity_id, recorded).await
            }
            Err(e) => Err(e.into()),
        }
    }

    /// The machine under the legacy derived id, if it is safe to keep using.
    async fn adoptable_legacy_machine(&self, identity_id: Uuid) -> Result<Option<MachineKey>> {
        let legacy_id = legacy_virtual_machine_id(identity_id)?;
        let Some(machine) = self.load_machine(legacy_id).await? else {
            return Ok(None);
        };
        if machine.identity_id != identity_id {
            warn!(
                machine_id = %legacy_id,
                %identity_id,
                owner = %machine.identity_id,
                "Legacy login virtual machine id is held by another identity; ignoring it"
            );
            return Ok(None);
        }
        let adoptable =
            !machine.revoked && machine.capabilities == MachineKeyCapabilities::AUTHENTICATE;
        Ok(adoptable.then_some(machine))
    }

    async fn load_machine(&self, machine_id: Uuid) -> Result<Option<MachineKey>> {
        Ok(self.storage.get(CF_MACHINE_KEYS, &machine_id).await?)
    }

    /// Extend the machine's validity. Swapped rather than put, so a
    /// revocation landing in between is never undone; losing that race only
    /// skips the refresh.
    async fn touch_machine(&self, machine: &MachineKey) -> Result<()> {
        let now = current_timestamp();
        let mut touched = machine.clone();
        touched.last_used_at = Some(now);
        touched.expires_at = Some(now + VIRTUAL_MACHINE_TTL_SECS);
        self.storage
            .compare_and_swap(CF_MACHINE_KEYS, &machine.machine_id, machine, &touched)
            .await?;
        Ok(())
    }
}

/// Id earlier builds gave the login virtual machine of `identity_id`.
///
/// Anyone can compute it, so it is only read (see the module docs), never
/// used for a new machine.
pub(super) fn legacy_virtual_machine_id(identity_id: Uuid) -> Result<Uuid> {
    let hash = hkdf_derive_32(identity_id.as_bytes(), b"cypher:auth:virtual-machine-id:v1")?;
    let mut id_bytes = [0u8; 16];
    for (byte, source) in id_bytes.iter_mut().zip(hash) {
        *byte = source;
    }
    Ok(Uuid::from_bytes(id_bytes))
}

/// A virtual machine record with a fresh random key.
fn new_virtual_machine(identity_id: Uuid, machine_id: Uuid) -> Result<MachineKey> {
    let nk = zid_crypto::generate_neural_key()?;
    let keypair = zid_crypto::derive_machine_keypair(
        &nk,
        &identity_id,
        &machine_id,
        0,
        MachineKeyCapabilities::AUTHENTICATE,
    )?;
    let now = current_timestamp();
    Ok(MachineKey {
        machine_id,
        identity_id,
        namespace_id: identity_id,
        public_key: keypair.public_key().to_bytes(),
        capabilities: MachineKeyCapabilities::AUTHENTICATE,
        epoch: 0,
        created_at: now,
        expires_at: Some(now + VIRTUAL_MACHINE_TTL_SECS),
        last_used_at: Some(now),
        device_name: "Virtual Machine (Email+Password)".to_string(),
        device_platform: "web".to_string(),
        revoked: false,
        revoked_at: None,
    })
}
