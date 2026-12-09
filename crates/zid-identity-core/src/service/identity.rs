//! Identity CRUD operations.

use crate::{errors::*, traits::EventPublisher, types::*};
use tracing::info;
use uuid::Uuid;
use zid_crypto::{
    canonicalize_identity_creation_message, decode_machine_public_key, verify_identity_signature,
    SignaturePurpose,
};
use zid_policy::PolicyEngine;
use zid_storage::{
    traits::BatchExt, Storage, StorageError, CF_IDENTITIES, CF_IDENTITY_NAMESPACE_MEMBERSHIPS,
    CF_MACHINE_KEYS, CF_MACHINE_KEYS_BY_IDENTITY, CF_NAMESPACES, CF_NAMESPACES_BY_IDENTITY,
};

use super::IdentityCoreService;

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    /// Create a new identity with its default personal namespace and initial machine key
    pub(crate) async fn create_identity_internal(
        &self,
        request: CreateIdentityRequest,
    ) -> Result<Identity> {
        info!("Creating identity: {}", request.identity_id);
        self.validate_identity_creation_policy(&request).await?;
        Self::verify_identity_authorization(&request)?;
        let (identity, namespace, membership) = Self::build_identity_entities(&request);
        self.persist_identity_batch(&identity, &namespace, &membership, &request.machine_key)
            .await?;

        info!("Identity created successfully: {}", identity.identity_id);
        Ok(identity)
    }

    /// Get an identity by ID
    pub(crate) async fn get_identity_internal(&self, identity_id: Uuid) -> Result<Identity> {
        self.storage
            .get(CF_IDENTITIES, &identity_id)
            .await?
            .ok_or(IdentityCoreError::NotFound(identity_id))
    }

    /// Disable an identity. Its sessions are revoked by the caller (the
    /// server), which owns the session service.
    pub(crate) async fn disable_identity_internal(&self, identity_id: Uuid) -> Result<()> {
        let identity = self.get_identity_internal(identity_id).await?;
        let updated = Identity {
            status: IdentityStatus::Disabled,
            updated_at: current_timestamp(),
            ..identity.clone()
        };
        self.swap_identity(&identity, &updated).await?;

        let sequence = self.next_event_sequence(identity_id).await?;
        self.event_publisher
            .publish(RevocationEvent {
                event_id: Uuid::new_v4(),
                event_type: EventType::IdentityDisabled,
                namespace_id: identity_id,
                identity_id,
                machine_id: None,
                session_id: None,
                sequence,
                timestamp: current_timestamp(),
                reason: "Identity disabled".to_string(),
            })
            .await?;

        info!("Identity disabled: {}", identity_id);
        Ok(())
    }

    /// Enable a disabled identity
    pub(crate) async fn enable_identity_internal(&self, identity_id: Uuid) -> Result<()> {
        let identity = self.get_identity_internal(identity_id).await?;

        if identity.status != IdentityStatus::Disabled {
            return Err(IdentityCoreError::IdentityNotActive {
                status: identity.status,
                reason: "Only disabled identities can be re-enabled".to_string(),
            });
        }

        let updated = Identity {
            status: IdentityStatus::Active,
            updated_at: current_timestamp(),
            ..identity.clone()
        };
        self.swap_identity(&identity, &updated).await?;

        info!("Identity re-enabled: {}", identity_id);
        Ok(())
    }

    /// Replace `current` with `updated` in `CF_IDENTITIES` only if the
    /// stored record is still `current`, the record the caller read.
    ///
    /// Every status or key change goes through here, so a change computed
    /// from a stale read (a rotation, upgrade or disable racing a freeze)
    /// fails with `ConcurrentUpdate` instead of overwriting the newer
    /// state. Callers fail rather than retry: the caller re-reads and
    /// re-checks if it wants to try again.
    pub(super) async fn swap_identity(&self, current: &Identity, updated: &Identity) -> Result<()> {
        let identity_id = current.identity_id;
        if self
            .storage
            .compare_and_swap(CF_IDENTITIES, &identity_id, current, updated)
            .await?
        {
            return Ok(());
        }
        Err(IdentityCoreError::ConcurrentUpdate {
            what: "identity",
            id: identity_id,
        })
    }

    async fn validate_identity_creation_policy(
        &self,
        request: &CreateIdentityRequest,
    ) -> Result<()> {
        // For identity creation, entity states are not yet available
        let policy_context = zid_policy::PolicyContext {
            identity_id: request.identity_id,
            machine_id: Some(request.machine_key.machine_id),
            namespace_id: request.identity_id,
            auth_method: zid_policy::AuthMethod::MachineKey,
            operation: zid_policy::Operation::CreateIdentity,
            resource: Some(zid_policy::Resource::Identity(request.identity_id)),
            ip_address: "0.0.0.0".to_string(),
            user_agent: "zid-client".to_string(),
            timestamp: request.created_at,
            reputation_score: 50,
            recent_failed_attempts: 0,
            // Entity states not available for new identity
            identity_status: None,
            machine_revoked: None,
            machine_capabilities: None,
            namespace_active: None,
        };

        let decision =
            self.policy.evaluate(policy_context).await.map_err(|e| {
                IdentityCoreError::Other(format!("Policy evaluation failed: {}", e))
            })?;

        super::ensure_policy_allows(&decision, request.identity_id)?;

        Ok(())
    }

    /// Build an enriched PolicyContext with entity states loaded from storage
    ///
    /// This helper fetches the identity, machine, and namespace from storage
    /// and populates the PolicyContext with their current states.
    #[allow(clippy::too_many_arguments)]
    pub async fn build_policy_context(
        &self,
        identity_id: Uuid,
        machine_id: Option<Uuid>,
        namespace_id: Uuid,
        operation: zid_policy::Operation,
        auth_method: zid_policy::AuthMethod,
        ip_address: String,
        user_agent: String,
    ) -> Result<zid_policy::PolicyContext> {
        // Fetch entity states from storage
        let identity: Option<Identity> = self.storage.get(CF_IDENTITIES, &identity_id).await?;

        let machine: Option<MachineKey> = if let Some(mid) = machine_id {
            self.storage.get(CF_MACHINE_KEYS, &mid).await?
        } else {
            None
        };

        let namespace: Option<Namespace> = self.storage.get(CF_NAMESPACES, &namespace_id).await?;

        // Get reputation score from policy engine
        let reputation_score = self.policy.get_reputation(identity_id).await.unwrap_or(50);

        // Convert identity status to policy IdentityStatus
        let identity_status = identity.as_ref().map(|i| match i.status {
            IdentityStatus::Active => zid_policy::IdentityStatus::Active,
            IdentityStatus::Disabled => zid_policy::IdentityStatus::Disabled,
            IdentityStatus::Frozen => zid_policy::IdentityStatus::Frozen,
            IdentityStatus::Deleted => zid_policy::IdentityStatus::Deleted,
        });

        Ok(zid_policy::PolicyContext {
            identity_id,
            machine_id,
            namespace_id,
            auth_method,
            operation,
            resource: Some(zid_policy::Resource::Identity(identity_id)),
            ip_address,
            user_agent,
            timestamp: current_timestamp(),
            reputation_score,
            recent_failed_attempts: 0, // Could be tracked separately
            identity_status,
            machine_revoked: machine.as_ref().map(|m| m.revoked),
            machine_capabilities: machine.as_ref().map(|m| m.capabilities.bits()),
            namespace_active: namespace.as_ref().map(|n| n.active),
        })
    }

    fn verify_identity_authorization(request: &CreateIdentityRequest) -> Result<()> {
        let message = canonicalize_identity_creation_message(
            &request.identity_id,
            &request.identity_signing_public_key,
            &request.machine_key.machine_id,
            &request.machine_key.public_key,
            request.created_at,
        );

        decode_machine_public_key(&request.machine_key.public_key)
            .map_err(|_| IdentityCoreError::InvalidMachinePublicKey)?;
        verify_identity_signature(
            &request.identity_signing_public_key,
            SignaturePurpose::IdentityCreation,
            &message,
            &request.authorization_signature,
        )
        .map_err(|_| IdentityCoreError::InvalidAuthorizationSignature)
    }

    fn build_identity_entities(
        request: &CreateIdentityRequest,
    ) -> (Identity, Namespace, IdentityNamespaceMembership) {
        let identity = Identity {
            identity_id: request.identity_id,
            identity_signing_public_key: request.identity_signing_public_key.clone(),
            status: IdentityStatus::Active,
            tier: IdentityTier::SelfSovereign, // Traditional creation is self-sovereign
            neural_key_commitment: None,       // TODO: Accept commitment from request
            created_at: request.created_at,
            updated_at: request.created_at,
            frozen_at: None,
            frozen_reason: None,
        };

        let namespace = Namespace {
            namespace_id: request.identity_id,
            name: request
                .namespace_name
                .clone()
                .unwrap_or_else(|| format!("personal-{}", request.identity_id)),
            created_at: request.created_at,
            owner_identity_id: request.identity_id,
            active: true,
        };

        let membership = IdentityNamespaceMembership {
            identity_id: request.identity_id,
            namespace_id: namespace.namespace_id,
            role: NamespaceRole::Owner,
            joined_at: request.created_at,
        };

        (identity, namespace, membership)
    }

    /// Write every record of a new identity in one batch of inserts: if any
    /// key is taken (identity, personal namespace, machine or an index row)
    /// the whole batch fails and nothing is written. The creation signature
    /// is checked against a key from the same request, so it proves nothing
    /// about an existing identity; insert-only is what stops a request from
    /// overwriting someone else's identity or machine.
    async fn persist_identity_batch(
        &self,
        identity: &Identity,
        namespace: &Namespace,
        membership: &IdentityNamespaceMembership,
        machine_key: &MachineKey,
    ) -> Result<()> {
        let mut batch = self.storage.batch();

        batch.insert(CF_IDENTITIES, &identity.identity_id, identity)?;
        batch.insert(CF_NAMESPACES, &namespace.namespace_id, namespace)?;

        let membership_key = (identity.identity_id, namespace.namespace_id);
        batch.insert(
            CF_IDENTITY_NAMESPACE_MEMBERSHIPS,
            &membership_key,
            membership,
        )?;

        // Add namespaces-by-identity index for efficient list_namespaces queries
        let ns_index_key = (identity.identity_id, namespace.namespace_id);
        batch.insert(CF_NAMESPACES_BY_IDENTITY, &ns_index_key, &())?;

        batch.insert(CF_MACHINE_KEYS, &machine_key.machine_id, machine_key)?;

        let index_key = (identity.identity_id, machine_key.machine_id);
        batch.insert(CF_MACHINE_KEYS_BY_IDENTITY, &index_key, &())?;

        match batch.commit().await {
            Ok(()) => Ok(()),
            Err(StorageError::AlreadyExists) => {
                Err(self.creation_conflict(identity, machine_key).await)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Why the creation batch found a key taken.
    async fn creation_conflict(
        &self,
        identity: &Identity,
        machine_key: &MachineKey,
    ) -> IdentityCoreError {
        match self.find_creation_conflict(identity, machine_key).await {
            Ok(conflict) | Err(conflict) => conflict,
        }
    }

    async fn find_creation_conflict(
        &self,
        identity: &Identity,
        machine_key: &MachineKey,
    ) -> Result<IdentityCoreError> {
        let identity_id = identity.identity_id;
        let machine_id = machine_key.machine_id;
        if self.storage.exists(CF_IDENTITIES, &identity_id).await? {
            return Ok(IdentityCoreError::IdentityAlreadyExists(identity_id));
        }
        if self.storage.exists(CF_MACHINE_KEYS, &machine_id).await? {
            return Ok(IdentityCoreError::MachineAlreadyExists(machine_id));
        }
        if self.storage.exists(CF_NAMESPACES, &identity_id).await? {
            return Ok(IdentityCoreError::NamespaceAlreadyExists(identity_id));
        }
        // A stale index row: still a conflict, still nothing written.
        Ok(StorageError::AlreadyExists.into())
    }
}
