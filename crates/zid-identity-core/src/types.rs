//! Identity Core type definitions.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zid_crypto::MachineKeyCapabilities;

/// Identity status
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdentityStatus {
    Active = 0x01,
    Disabled = 0x02,
    Frozen = 0x03,
    Deleted = 0x04,
}

/// Identity tier - distinguishes between managed and self-sovereign identities
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum IdentityTier {
    /// Managed identity: random signing key held (sealed) by the server.
    /// Created via OAuth, email+password, or wallet signature.
    /// Limited capabilities until upgraded.
    #[default]
    Managed = 0x01,
    /// Self-sovereign identity: Client-side Neural Key generation.
    /// Full Shamir shard backup and all ceremonies available.
    SelfSovereign = 0x02,
}

impl IdentityTier {
    /// Returns true if this is a self-sovereign identity
    pub fn is_self_sovereign(&self) -> bool {
        matches!(self, IdentityTier::SelfSovereign)
    }

    /// Returns true if this is a managed identity
    pub fn is_managed(&self) -> bool {
        matches!(self, IdentityTier::Managed)
    }

    /// Get tier as string for API responses
    pub fn as_str(&self) -> &'static str {
        match self {
            IdentityTier::Managed => "managed",
            IdentityTier::SelfSovereign => "self_sovereign",
        }
    }
}

/// Identity record
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Identity {
    pub identity_id: Uuid,
    pub identity_signing_public_key: Vec<u8>,
    pub status: IdentityStatus,
    /// Identity tier: Managed or SelfSovereign
    #[serde(default)]
    pub tier: IdentityTier,
    /// BLAKE3 hash of Neural Key (only present for self-sovereign identities)
    /// Used to verify Neural Key during upgrade and recovery ceremonies
    #[serde(default)]
    pub neural_key_commitment: Option<[u8; 32]>,
    pub created_at: u64,
    pub updated_at: u64,
    pub frozen_at: Option<u64>,
    pub frozen_reason: Option<String>,
}

/// Machine Key record
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineKey {
    pub machine_id: Uuid,
    pub identity_id: Uuid,
    pub namespace_id: Uuid,
    /// Encoded zid machine public key (ML-DSA-87 + ML-KEM-1024)
    pub public_key: Vec<u8>,
    pub capabilities: MachineKeyCapabilities,
    pub epoch: u64,
    pub created_at: u64,
    pub expires_at: Option<u64>,
    pub last_used_at: Option<u64>,
    pub device_name: String,
    pub device_platform: String,
    pub revoked: bool,
    pub revoked_at: Option<u64>,
}

/// Record of a completed managed-to-self-custody upgrade, keyed by identity.
///
/// It is the custody handover: the server-held managed key signed the
/// upgrade message naming the new key, and the new key signed it too. It is
/// inserted once, in the same batch that switches the identity's key, so an
/// identity is upgraded at most once.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentityUpgradeRecord {
    pub identity_id: Uuid,
    /// The managed identity signing public key that was replaced
    pub previous_public_key: Vec<u8>,
    /// The self-custody identity signing public key now in control
    pub new_public_key: Vec<u8>,
    /// BLAKE3 commitment to the client's Neural Key
    pub neural_key_commitment: [u8; 32],
    /// Signature of the upgrade message by the managed (previous) key
    pub handover_signature: Vec<u8>,
    /// Signature of the upgrade message by the new key
    pub new_key_signature: Vec<u8>,
    /// First self-custody machine, enrolled with the upgrade
    pub machine_id: Uuid,
    /// Unix seconds of the sign-in the upgrade was authorized by
    pub authenticated_at: u64,
    pub upgraded_at: u64,
}

/// Namespace record
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Namespace {
    pub namespace_id: Uuid,
    pub name: String,
    pub created_at: u64,
    pub owner_identity_id: Uuid,
    pub active: bool,
}

impl Namespace {
    /// The record a deleted namespace leaves in `CF_NAMESPACES`, so its ID
    /// is never handed out again (tokens issued for it may still be live).
    ///
    /// Records are bincode, which cannot grow a field without a migration,
    /// so a tombstone is a regular record with a nil owner (no identity has
    /// the nil ID), an empty name and `active: false`. Readers that only
    /// look at `active` therefore treat it as an inactive namespace.
    pub fn tombstone(namespace_id: Uuid, created_at: u64) -> Self {
        Self {
            namespace_id,
            name: String::new(),
            created_at,
            owner_identity_id: Uuid::nil(),
            active: false,
        }
    }

    /// Whether this record is the tombstone of a deleted namespace.
    pub fn is_deleted(&self) -> bool {
        self.owner_identity_id.is_nil()
    }

    /// Whether this is an identity's personal namespace (its ID is the
    /// owner's identity ID). Personal namespaces cannot be deleted or
    /// deactivated.
    pub fn is_personal(&self) -> bool {
        self.namespace_id == self.owner_identity_id
    }
}

/// A pending invitation to join a namespace, stored under
/// `(identity_id, namespace_id)`. The membership is only created when the
/// invitee accepts, so nobody is made a member without consent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamespaceInvite {
    pub namespace_id: Uuid,
    pub identity_id: Uuid,
    pub role: NamespaceRole,
    /// Identity that sent the invite; it must still be allowed to grant
    /// `role` when the invite is accepted.
    pub invited_by: Uuid,
    pub created_at: u64,
    /// Unix seconds after which the invite can no longer be accepted.
    pub expires_at: u64,
}

impl NamespaceInvite {
    /// Whether the invite can no longer be accepted at `now`.
    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }
}

/// Namespace role
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NamespaceRole {
    Owner = 0x01,
    Admin = 0x02,
    Member = 0x03,
}

/// Identity namespace membership
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentityNamespaceMembership {
    pub identity_id: Uuid,
    pub namespace_id: Uuid,
    pub role: NamespaceRole,
    pub joined_at: u64,
}

/// Create identity request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateIdentityRequest {
    pub identity_id: Uuid,
    pub identity_signing_public_key: Vec<u8>,
    pub machine_key: MachineKey,
    pub authorization_signature: Vec<u8>,
    pub namespace_name: Option<String>,
    pub created_at: u64,
}

/// Approval for sensitive operations
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approval {
    pub machine_id: Uuid,
    pub signature: Vec<u8>,
    pub timestamp: u64,
}

/// Session-less recovery of an identity onto a new machine.
///
/// Authorized only by `signature`, made by the identity key over
/// [`zid_crypto::canonicalize_recovery_message`] with
/// [`zid_crypto::SignaturePurpose::IdentityRecovery`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryRequest {
    /// The identity being recovered; it keeps this ID.
    pub identity_id: Uuid,
    /// The new machine, keyed from a fresh device root.
    pub machine_key: MachineKey,
    /// Unix time the client signed at.
    pub timestamp: u64,
    /// Random nonce; each is accepted once.
    pub nonce: [u8; 32],
    /// Identity signature over the recovery message.
    pub signature: Vec<u8>,
}

/// Rotation request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RotationRequest {
    pub identity_id: Uuid,
    pub new_identity_signing_public_key: Vec<u8>,
    pub approvals: Vec<Approval>,
    pub new_machines: Vec<MachineKey>,
}

/// Freeze reason
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FreezeReason {
    SecurityIncident,
    SuspiciousActivity,
    UserRequested,
    Administrative,
}

impl std::fmt::Display for FreezeReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            FreezeReason::SecurityIncident => "security_incident",
            FreezeReason::SuspiciousActivity => "suspicious_activity",
            FreezeReason::UserRequested => "user_requested",
            FreezeReason::Administrative => "administrative",
        };
        write!(f, "{}", s)
    }
}

/// Message each freeze approval signs, under
/// `SignaturePurpose::FreezeApproval`: `"freeze" || identity_id ||
/// reason || timestamp (u64 big-endian)`. Every approval of one request
/// signs the same timestamp, which the client chooses and sends.
pub fn freeze_approval_message(
    identity_id: Uuid,
    reason: &FreezeReason,
    timestamp: u64,
) -> Vec<u8> {
    let reason = reason.to_string();
    let mut message = Vec::with_capacity(6 + 16 + reason.len() + 8);
    message.extend_from_slice(b"freeze");
    message.extend_from_slice(identity_id.as_bytes());
    message.extend_from_slice(reason.as_bytes());
    message.extend_from_slice(&timestamp.to_be_bytes());
    message
}

/// Message each unfreeze approval signs, under
/// `SignaturePurpose::UnfreezeApproval`: `"unfreeze" || identity_id ||
/// timestamp (u64 big-endian)`.
pub fn unfreeze_approval_message(identity_id: Uuid, timestamp: u64) -> Vec<u8> {
    let mut message = Vec::with_capacity(8 + 16 + 8);
    message.extend_from_slice(b"unfreeze");
    message.extend_from_slice(identity_id.as_bytes());
    message.extend_from_slice(&timestamp.to_be_bytes());
    message
}

impl From<IdentityStatus> for zid_policy::IdentityStatus {
    fn from(status: IdentityStatus) -> Self {
        match status {
            IdentityStatus::Active => Self::Active,
            IdentityStatus::Disabled => Self::Disabled,
            IdentityStatus::Frozen => Self::Frozen,
            IdentityStatus::Deleted => Self::Deleted,
        }
    }
}

/// Revocation event type
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventType {
    MachineRevoked = 0x01,
    SessionRevoked = 0x02,
    IdentityFrozen = 0x03,
    IdentityDisabled = 0x04,
}

/// Revocation event
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevocationEvent {
    pub event_id: Uuid,
    pub event_type: EventType,
    pub namespace_id: Uuid,
    pub identity_id: Uuid,
    pub machine_id: Option<Uuid>,
    pub session_id: Option<Uuid>,
    pub sequence: u64,
    pub timestamp: u64,
    pub reason: String,
}

// ============================================================================
// Namespace Management Request/Response Types
// ============================================================================

/// Request to create a namespace. The namespace ID is always chosen by the
/// server, so a client can neither probe nor squat on an ID.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateNamespaceRequest {
    pub name: String,
    pub owner_identity_id: Uuid,
}

/// Request to update a namespace
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateNamespaceRequest {
    pub name: Option<String>,
}

/// Request to add a member to a namespace
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddMemberRequest {
    pub identity_id: Uuid,
    pub role: NamespaceRole,
}

/// Request to update a member's role
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateMemberRequest {
    pub role: NamespaceRole,
}

// Re-export current_timestamp from zid-crypto
pub use zid_crypto::current_timestamp;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_identity_status_values() {
        assert_eq!(IdentityStatus::Active as u8, 0x01);
        assert_eq!(IdentityStatus::Disabled as u8, 0x02);
        assert_eq!(IdentityStatus::Frozen as u8, 0x03);
        assert_eq!(IdentityStatus::Deleted as u8, 0x04);
    }

    #[test]
    fn test_identity_tier_values() {
        assert_eq!(IdentityTier::Managed as u8, 0x01);
        assert_eq!(IdentityTier::SelfSovereign as u8, 0x02);
    }

    #[test]
    fn test_identity_tier_default() {
        let tier = IdentityTier::default();
        assert_eq!(tier, IdentityTier::Managed);
        assert!(tier.is_managed());
        assert!(!tier.is_self_sovereign());
    }

    #[test]
    fn test_identity_tier_as_str() {
        assert_eq!(IdentityTier::Managed.as_str(), "managed");
        assert_eq!(IdentityTier::SelfSovereign.as_str(), "self_sovereign");
    }

    #[test]
    fn test_namespace_role_values() {
        assert_eq!(NamespaceRole::Owner as u8, 0x01);
        assert_eq!(NamespaceRole::Admin as u8, 0x02);
        assert_eq!(NamespaceRole::Member as u8, 0x03);
    }

    #[test]
    fn test_freeze_reason_to_string() {
        assert_eq!(
            FreezeReason::SecurityIncident.to_string(),
            "security_incident"
        );
        assert_eq!(
            FreezeReason::SuspiciousActivity.to_string(),
            "suspicious_activity"
        );
    }

    #[test]
    fn test_current_timestamp() {
        let ts = current_timestamp();
        assert!(ts > 1700000000); // Should be after 2023
    }
}
