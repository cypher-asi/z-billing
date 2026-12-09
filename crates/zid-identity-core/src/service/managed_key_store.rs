//! Loading and migrating the signing keys of managed identities.
//!
//! Managed identities created before keys were random carry an Identity
//! Signing Key derived from the service master key and public data, and have
//! no key record. Their private halves were never used to sign anything, so
//! the migration gives each such identity a fresh random key (see
//! [`crate::managed_keys`]) and points the identity's public key at it.
//!
//! Invariants and failure modes:
//! - Idempotent and safe under concurrent instances: a key record is inserted
//!   with `put_if_absent`, every instance adopts the stored record, and the
//!   identity's public key is changed with compare-and-swap.
//! - A record that does not open fails the call instead of being replaced:
//!   replacing it would silently change the identity's key.
//! - An interrupted run leaves at worst a record whose identity still names
//!   the old public key; the next run (or the next key request) repairs it.
//! - A completion marker in [`CF_STORAGE_MIGRATIONS`] turns later starts into
//!   one lookup. An identity created later by an older instance during a
//!   rolling deploy is migrated when its key is first requested.
//! - Self-sovereign identities are never touched.

use crate::{errors::*, managed_keys::ManagedIdentityKey, traits::EventPublisher, types::*};
use tracing::info;
use uuid::Uuid;
use zid_crypto::{current_timestamp, IdentitySigningKey};
use zid_policy::PolicyEngine;
use zid_storage::{Storage, CF_IDENTITIES, CF_MANAGED_IDENTITY_KEYS, CF_STORAGE_MIGRATIONS};

use super::IdentityCoreService;

/// Completion marker of the migration in [`CF_STORAGE_MIGRATIONS`].
const MIGRATION_MARKER: &str = "managed-identity-keys:v1";
/// Swaps of the identity record retried when another writer changed it.
const MAX_SWAP_ATTEMPTS: usize = 5;

/// What a managed key migration run did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ManagedKeyMigrationReport {
    /// The completion marker was present, so nothing was scanned.
    pub already_complete: bool,
    /// Managed identities examined.
    pub managed_identities: usize,
    /// Managed identities that got a new key or had their public key repaired.
    pub migrated: usize,
}

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    /// The server-held signing key of the managed identity `identity_id`.
    ///
    /// A managed identity that has not been migrated yet gets its random key
    /// here. Fails for self-sovereign identities, whose key the server never
    /// holds.
    pub async fn managed_signing_key(&self, identity_id: Uuid) -> Result<IdentitySigningKey> {
        let identity = self.get_identity_internal(identity_id).await?;
        if !identity.tier.is_managed() {
            return Err(IdentityCoreError::Other(format!(
                "identity {identity_id} is not managed; the server holds no signing key for it"
            )));
        }
        let (record, _) = self.ensure_managed_key(&identity).await?;
        self.managed_keyring()?.open(&record)
    }

    /// Give every managed identity without a key record a random sealed key.
    ///
    /// Runs at server start; see the module docs for its guarantees.
    pub async fn migrate_managed_identity_keys(&self) -> Result<ManagedKeyMigrationReport> {
        self.managed_keyring()?;
        let marker = MIGRATION_MARKER.to_string();
        if self.storage.exists(CF_STORAGE_MIGRATIONS, &marker).await? {
            return Ok(ManagedKeyMigrationReport {
                already_complete: true,
                ..Default::default()
            });
        }
        let mut report = ManagedKeyMigrationReport::default();
        let identities = self.storage.scan_all::<Identity>(CF_IDENTITIES).await?;
        for (_, identity) in identities {
            if !identity.tier.is_managed() {
                continue;
            }
            report.managed_identities += 1;
            if self.ensure_managed_key(&identity).await?.1 {
                report.migrated += 1;
            }
        }
        self.storage
            .put(CF_STORAGE_MIGRATIONS, &marker, &current_timestamp())
            .await?;
        info!(
            managed_identities = report.managed_identities,
            migrated = report.migrated,
            "Managed identity key migration complete"
        );
        Ok(report)
    }

    /// The key record of the managed `identity`, created if missing, and
    /// whether this call changed any stored record.
    async fn ensure_managed_key(&self, identity: &Identity) -> Result<(ManagedIdentityKey, bool)> {
        let identity_id = identity.identity_id;
        let stored = self
            .storage
            .get::<_, ManagedIdentityKey>(CF_MANAGED_IDENTITY_KEYS, &identity_id)
            .await?;
        let (record, created) = match stored {
            Some(record) => (record, false),
            None => (self.insert_managed_key(identity_id).await?, true),
        };
        // Open before pointing the identity at it: never adopt a bad record.
        self.managed_keyring()?.open(&record)?;
        let repointed = if identity.identity_signing_public_key == record.public_key {
            false
        } else {
            self.point_identity_at(identity_id, &record.public_key)
                .await?
        };
        Ok((record, created || repointed))
    }

    /// Insert a fresh key for `identity_id` unless another writer was first;
    /// returns the stored record either way.
    async fn insert_managed_key(&self, identity_id: Uuid) -> Result<ManagedIdentityKey> {
        let keyring = self.managed_keyring()?;
        let (fresh, _) = keyring.generate(identity_id, current_timestamp())?;
        if self
            .storage
            .put_if_absent(CF_MANAGED_IDENTITY_KEYS, &identity_id, &fresh)
            .await?
        {
            info!(identity_id = %identity_id, "Generated managed identity signing key");
            return Ok(fresh);
        }
        self.storage
            .get(CF_MANAGED_IDENTITY_KEYS, &identity_id)
            .await?
            .ok_or_else(|| {
                IdentityCoreError::Other(format!(
                    "managed key of {identity_id} missing after a concurrent insert"
                ))
            })
    }

    /// Set the managed identity's public key to `public_key`; `false` if it
    /// already was, or the identity is no longer managed.
    async fn point_identity_at(&self, identity_id: Uuid, public_key: &[u8]) -> Result<bool> {
        for _ in 0..MAX_SWAP_ATTEMPTS {
            let current = self.get_identity_internal(identity_id).await?;
            if !current.tier.is_managed() || current.identity_signing_public_key == public_key {
                return Ok(false);
            }
            let mut updated = current.clone();
            updated.identity_signing_public_key = public_key.to_vec();
            updated.updated_at = current_timestamp();
            if self
                .storage
                .compare_and_swap(CF_IDENTITIES, &identity_id, &current, &updated)
                .await?
            {
                return Ok(true);
            }
        }
        Err(IdentityCoreError::Other(format!(
            "identity {identity_id} kept changing while its managed key was migrated"
        )))
    }
}

#[cfg(test)]
#[path = "managed_key_store_tests.rs"]
mod tests;
