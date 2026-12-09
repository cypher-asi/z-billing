//! Managed identity creation service.
//!
//! This module handles the creation of managed identities - identities where the
//! Identity Signing Key (ISK) is derived from the service master key rather than
//! a client-generated Neural Key.
//!
//! Managed identities can be created via:
//! - Email + password
//! - OAuth providers (Google, X, Epic Games)
//! - Wallet signatures (Ethereum, Solana)
//!
//! Managed identities have limited capabilities and should be upgraded to
//! self-sovereign identities for full functionality.

use crate::{errors::*, traits::EventPublisher, types::*};
use tracing::info;
use uuid::Uuid;
use zid_crypto::{
    current_timestamp, derive_managed_identity_signing_keypair, MachineKeyCapabilities,
};
use zid_policy::PolicyEngine;
use zid_storage::{
    traits::{Batch, BatchExt},
    Storage, CF_IDENTITIES, CF_IDENTITY_NAMESPACE_MEMBERSHIPS, CF_MACHINE_KEYS,
    CF_MACHINE_KEYS_BY_IDENTITY, CF_NAMESPACES, CF_NAMESPACES_BY_IDENTITY,
};

use super::IdentityCoreService;

/// Request to create a managed identity
#[derive(Debug, Clone)]
pub struct CreateManagedIdentityRequest {
    /// Service master key (used to derive ISK)
    pub service_master_key: [u8; 32],
    /// Authentication method type (e.g., "oauth:google", "email", "wallet:evm")
    pub method_type: String,
    /// Optional namespace name for the personal namespace
    pub namespace_name: Option<String>,
}

/// Response from managed identity creation
#[derive(Debug, Clone)]
pub struct CreateManagedIdentityResponse {
    /// Created identity
    pub identity: Identity,
    /// Virtual machine ID for this identity
    pub machine_id: Uuid,
    /// Personal namespace ID (same as identity_id)
    pub namespace_id: Uuid,
}

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    /// Stage a new managed identity into `batch`; nothing is written until
    /// the caller commits it.
    ///
    /// The identity id is random: it is never derived from the sign-up
    /// method, so a sign-up can never resolve to someone else's identity.
    /// The identity record is staged as an insert, so the commit fails with
    /// `StorageError::AlreadyExists` instead of overwriting an identity.
    /// The Identity Signing Key is derived from the service master key, the
    /// method type and the identity id.
    pub fn stage_managed_identity(
        &self,
        request: CreateManagedIdentityRequest,
        batch: &mut dyn Batch,
    ) -> Result<CreateManagedIdentityResponse> {
        let identity_id = Uuid::new_v4();
        info!(identity_id = %identity_id, method = %request.method_type, "Staging managed identity");

        let (identity_signing_public_key, _keypair) = derive_managed_identity_signing_keypair(
            &request.service_master_key,
            &request.method_type,
            &identity_id.to_string(),
        )?;
        let timestamp = current_timestamp();
        let identity = Identity {
            identity_id,
            identity_signing_public_key,
            status: IdentityStatus::Active,
            tier: IdentityTier::Managed,
            neural_key_commitment: None, // Only present for self-sovereign
            created_at: timestamp,
            updated_at: timestamp,
            frozen_at: None,
            frozen_reason: None,
        };
        let namespace = Namespace {
            namespace_id: identity_id,
            name: request
                .namespace_name
                .unwrap_or_else(|| format!("personal-{}", identity_id)),
            created_at: timestamp,
            owner_identity_id: identity_id,
            active: true,
        };
        let machine_id = Self::derive_virtual_machine_id(identity_id);
        let virtual_machine = Self::build_virtual_machine_for_managed(
            identity_id,
            machine_id,
            &request.service_master_key,
            timestamp,
        )?;
        stage_managed_records(batch, &identity, &namespace, &virtual_machine, timestamp)?;

        Ok(CreateManagedIdentityResponse {
            identity,
            machine_id,
            namespace_id: identity_id,
        })
    }

    /// Derive a deterministic virtual machine ID for a managed identity
    fn derive_virtual_machine_id(identity_id: Uuid) -> Uuid {
        use zid_crypto::hkdf_derive_32;

        let hash = hkdf_derive_32(
            identity_id.as_bytes(),
            b"cypher:managed:virtual-machine-id:v1",
        )
        .unwrap_or_else(|_| {
            // Deterministic fallback using BLAKE3 if HKDF fails
            zid_crypto::blake3_hash(identity_id.as_bytes())
        });

        let mut uuid_bytes = [0u8; 16];
        uuid_bytes.copy_from_slice(&hash[..16]);
        Uuid::from_bytes(uuid_bytes)
    }

    /// Build a virtual machine for managed identity authentication
    fn build_virtual_machine_for_managed(
        identity_id: Uuid,
        machine_id: Uuid,
        service_master_key: &[u8; 32],
        timestamp: u64,
    ) -> Result<MachineKey> {
        use zid_crypto::hkdf_derive_32;

        let mut ikm = Vec::with_capacity(48);
        ikm.extend_from_slice(service_master_key);
        ikm.extend_from_slice(identity_id.as_bytes());

        let vm_seed = zeroize::Zeroizing::new(hkdf_derive_32(&ikm, b"cypher:managed:vm-seed:v1")?);
        let nk = zid_crypto::NeuralKey::from_bytes(&vm_seed);
        let keypair = zid_crypto::derive_machine_keypair(
            &nk,
            &identity_id,
            &machine_id,
            0,
            MachineKeyCapabilities::AUTHENTICATE,
        )?;

        Ok(MachineKey {
            machine_id,
            identity_id,
            namespace_id: identity_id,
            public_key: keypair.public_key().to_bytes(),
            capabilities: MachineKeyCapabilities::AUTHENTICATE,
            epoch: 0,
            created_at: timestamp,
            expires_at: None,
            last_used_at: Some(timestamp),
            device_name: "Virtual Machine (Managed Identity)".to_string(),
            device_platform: "managed".to_string(),
            revoked: false,
            revoked_at: None,
        })
    }

    /// Get identity tier
    pub async fn get_identity_tier(&self, identity_id: Uuid) -> Result<IdentityTier> {
        let identity = self.get_identity_internal(identity_id).await?;
        Ok(identity.tier)
    }

    /// Check if identity can perform ceremony operations
    ///
    /// Returns Ok(()) if allowed, Err with reason if not.
    pub fn check_ceremony_allowed(identity: &Identity, ceremony_type: &str) -> Result<()> {
        if identity.tier.is_managed() {
            return Err(IdentityCoreError::Other(format!(
                "Ceremony '{}' requires self-sovereign identity. Current tier: managed. \
                 Please upgrade your identity to perform this operation.",
                ceremony_type
            )));
        }
        Ok(())
    }
}

/// Stage the records of a new managed identity: the identity itself as an
/// insert (a taken id fails the whole batch), everything else as puts.
fn stage_managed_records(
    batch: &mut dyn Batch,
    identity: &Identity,
    namespace: &Namespace,
    machine_key: &MachineKey,
    timestamp: u64,
) -> Result<()> {
    let identity_id = identity.identity_id;
    let namespace_id = namespace.namespace_id;
    let membership = IdentityNamespaceMembership {
        identity_id,
        namespace_id,
        role: NamespaceRole::Owner,
        joined_at: timestamp,
    };
    batch.insert(CF_IDENTITIES, &identity_id, identity)?;
    batch.put(CF_NAMESPACES, &namespace_id, namespace)?;
    let membership_key = (identity_id, namespace_id);
    batch.put(
        CF_IDENTITY_NAMESPACE_MEMBERSHIPS,
        &membership_key,
        &membership,
    )?;
    batch.put(CF_NAMESPACES_BY_IDENTITY, &membership_key, &())?;
    batch.put(CF_MACHINE_KEYS, &machine_key.machine_id, machine_key)?;
    let index_key = (identity_id, machine_key.machine_id);
    batch.put(CF_MACHINE_KEYS_BY_IDENTITY, &index_key, &())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestService = IdentityCoreService<
        zid_policy::PolicyEngineImpl<zid_storage::EncryptedStorage>,
        crate::traits::mocks::MockEventPublisher,
        zid_storage::EncryptedStorage,
    >;

    fn service() -> (TestService, std::sync::Arc<zid_storage::EncryptedStorage>) {
        let storage = std::sync::Arc::new(zid_storage::EncryptedStorage::open_test().unwrap());
        let policy = std::sync::Arc::new(zid_policy::PolicyEngineImpl::new(storage.clone()));
        let events = std::sync::Arc::new(crate::traits::mocks::MockEventPublisher);
        (
            IdentityCoreService::new(policy, events, storage.clone()),
            storage,
        )
    }

    fn request() -> CreateManagedIdentityRequest {
        CreateManagedIdentityRequest {
            service_master_key: [3u8; 32],
            method_type: "email".to_string(),
            namespace_name: None,
        }
    }

    #[tokio::test]
    async fn staged_identity_is_written_only_on_commit() {
        let (service, storage) = service();
        let mut batch = storage.batch();
        let staged = service
            .stage_managed_identity(request(), batch.as_mut())
            .unwrap();
        let id = staged.identity.identity_id;
        assert!(service.get_identity_internal(id).await.is_err());
        batch.commit().await.unwrap();
        assert_eq!(
            service.get_identity_internal(id).await.unwrap().tier,
            IdentityTier::Managed
        );
        let machine: Option<MachineKey> = storage
            .get(CF_MACHINE_KEYS, &staged.machine_id)
            .await
            .unwrap();
        assert_eq!(machine.map(|m| m.identity_id), Some(id));
    }

    #[tokio::test]
    async fn same_method_never_resolves_to_an_existing_identity() {
        let (service, storage) = service();
        let mut ids = Vec::new();
        for _ in 0..2 {
            let mut batch = storage.batch();
            let staged = service
                .stage_managed_identity(request(), batch.as_mut())
                .unwrap();
            batch.commit().await.unwrap();
            ids.push(staged.identity.identity_id);
        }
        assert_ne!(ids[0], ids[1]);
    }

    #[test]
    fn test_check_ceremony_allowed_managed() {
        let identity = Identity {
            identity_id: Uuid::new_v4(),
            identity_signing_public_key: vec![0u8; 32],
            status: IdentityStatus::Active,
            tier: IdentityTier::Managed,
            neural_key_commitment: None,
            created_at: 1000,
            updated_at: 1000,
            frozen_at: None,
            frozen_reason: None,
        };

        let result = IdentityCoreService::<
            zid_policy::PolicyEngineImpl<zid_storage::EncryptedStorage>,
            crate::traits::mocks::MockEventPublisher,
            zid_storage::EncryptedStorage,
        >::check_ceremony_allowed(&identity, "freeze");

        assert!(result.is_err());
    }

    #[test]
    fn test_check_ceremony_allowed_self_sovereign() {
        let identity = Identity {
            identity_id: Uuid::new_v4(),
            identity_signing_public_key: vec![0u8; 32],
            status: IdentityStatus::Active,
            tier: IdentityTier::SelfSovereign,
            neural_key_commitment: Some([1u8; 32]),
            created_at: 1000,
            updated_at: 1000,
            frozen_at: None,
            frozen_reason: None,
        };

        let result = IdentityCoreService::<
            zid_policy::PolicyEngineImpl<zid_storage::EncryptedStorage>,
            crate::traits::mocks::MockEventPublisher,
            zid_storage::EncryptedStorage,
        >::check_ceremony_allowed(&identity, "freeze");

        assert!(result.is_ok());
    }
}
