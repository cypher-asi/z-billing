//! Identity Core error types.

use thiserror::Error;
use uuid::Uuid;

/// Identity Core errors
#[derive(Debug, Error)]
pub enum IdentityCoreError {
    /// Identity not found
    #[error("Identity not found: {0}")]
    NotFound(Uuid),

    /// An identity with this ID already exists
    #[error("Identity already exists: {0}")]
    IdentityAlreadyExists(Uuid),

    /// Identity not active
    #[error("Identity not active: status={status:?}, reason={reason}")]
    IdentityNotActive {
        status: crate::types::IdentityStatus,
        reason: String,
    },

    /// Invalid authorization signature
    #[error("Invalid authorization signature")]
    InvalidAuthorizationSignature,

    /// The machine public key is not a valid encoded zid machine key
    #[error("Invalid machine public key")]
    InvalidMachinePublicKey,

    /// The operation needs a self-sovereign identity
    #[error("Identity {0} is not self-sovereign")]
    SelfSovereignRequired(Uuid),

    /// The identity is already self-sovereign, so there is nothing to upgrade
    #[error("Identity {0} is already self-sovereign")]
    AlreadySelfSovereign(Uuid),

    /// The caller did not sign in recently enough for this operation
    #[error("Sign in again: this needs a sign-in from the last {max_age_secs} seconds")]
    ReauthenticationRequired { max_age_secs: u64 },

    /// An upgrade request that can never succeed as sent
    #[error("Invalid upgrade request: {0}")]
    InvalidUpgradeRequest(String),

    /// Recovery request timestamp is outside the accepted window
    #[error("Recovery request expired or not yet valid")]
    RecoveryRequestExpired,

    /// Recovery request nonce was already used
    #[error("Recovery request replayed")]
    RecoveryRequestReplayed,

    /// Machine already exists
    #[error("Machine already exists: {0}")]
    MachineAlreadyExists(Uuid),

    /// Machine not found
    #[error("Machine not found: {0}")]
    MachineNotFound(Uuid),

    /// Insufficient approvals
    #[error("Insufficient approvals: required={required}, provided={provided}")]
    InsufficientApprovals { required: usize, provided: usize },

    /// Approval expired
    #[error("Approval expired")]
    ApprovalExpired,

    /// Approval timestamp too far in the future
    #[error("Approval timestamp is in the future")]
    ApprovalNotYetValid,

    /// A ceremony request (same identity, kind and timestamp) was already
    /// accepted once
    #[error("Ceremony request already used: {0}")]
    CeremonyReplayed(Uuid),

    /// Invalid approval signature
    #[error("Invalid approval signature")]
    InvalidApprovalSignature,

    /// Invalid approving machine
    #[error("Invalid approving machine")]
    InvalidApprovingMachine,

    /// Duplicate approval
    #[error("Duplicate approval from machine: {0}")]
    DuplicateApproval(Uuid),

    /// Policy denied
    #[error("Policy denied: {0}")]
    PolicyDenied(String),

    /// Not a namespace member
    #[error("Identity {identity_id} is not a member of namespace {namespace_id}")]
    NotNamespaceMember {
        identity_id: Uuid,
        namespace_id: Uuid,
    },

    /// Namespace not found
    #[error("Namespace not found: {0}")]
    NamespaceNotFound(Uuid),

    /// Namespace already exists
    #[error("Namespace already exists: {0}")]
    NamespaceAlreadyExists(Uuid),

    /// Insufficient permissions for namespace operation
    #[error("Insufficient permissions: {role:?} cannot {action}")]
    InsufficientPermissions {
        role: crate::types::NamespaceRole,
        action: String,
    },

    /// Cannot remove namespace owner
    #[error("Cannot remove namespace owner")]
    CannotRemoveOwner,

    /// Member already exists in namespace
    #[error("Member already exists: identity {identity_id} in namespace {namespace_id}")]
    MemberAlreadyExists {
        identity_id: Uuid,
        namespace_id: Uuid,
    },

    /// Member not found in namespace
    #[error("Member not found: identity {identity_id} in namespace {namespace_id}")]
    MemberNotFound {
        identity_id: Uuid,
        namespace_id: Uuid,
    },

    /// Namespace has active members, cannot delete
    #[error("Namespace has active members, cannot delete: {0}")]
    NamespaceHasMembers(Uuid),

    /// Namespace is not active
    #[error("Namespace is not active: {0}")]
    NamespaceNotActive(Uuid),

    /// A personal namespace (ID = owner's identity ID) cannot be deleted
    /// or deactivated: sessions of the identity are issued for it.
    #[error("Personal namespace cannot be deleted or deactivated: {0}")]
    PersonalNamespace(Uuid),

    /// No pending, unexpired invite for this identity and namespace
    #[error("Invite not found: identity {identity_id} to namespace {namespace_id}")]
    InviteNotFound {
        identity_id: Uuid,
        namespace_id: Uuid,
    },

    /// The record changed between read and write; nothing was written
    #[error("Concurrent update of {what} {id}; retry")]
    ConcurrentUpdate { what: &'static str, id: Uuid },

    /// Insufficient machines for unfreeze
    #[error("Insufficient machines for unfreeze: available={available}, message={message}")]
    InsufficientMachinesForUnfreeze { available: usize, message: String },

    /// No machines for unfreeze
    #[error("No machines for unfreeze: {message}")]
    NoMachinesForUnfreeze { message: String },

    /// Identity frozen
    #[error("Identity frozen: {0}")]
    IdentityFrozen(Uuid),

    /// Already frozen
    #[error("Identity already frozen: {0}")]
    AlreadyFrozen(Uuid),

    /// Not frozen
    #[error("Identity not frozen: {0}")]
    NotFrozen(Uuid),

    /// Already revoked
    #[error("Machine already revoked: {0}")]
    AlreadyRevoked(Uuid),

    /// A profile change was refused (see [`crate::ProfileError`])
    #[error("Invalid profile: {0}")]
    Profile(#[from] crate::profile::ProfileError),

    /// Storage error
    #[error("Storage error: {0}")]
    Storage(#[from] zid_storage::StorageError),

    /// Cryptographic error
    #[error("Cryptographic error: {0}")]
    Crypto(#[from] zid_crypto::CryptoError),

    /// Policy error
    #[error("Policy error: {0}")]
    Policy(#[from] zid_policy::PolicyError),

    /// Other error
    #[error("Other error: {0}")]
    Other(String),
}

/// Result type for Identity Core operations
pub type Result<T> = std::result::Result<T, IdentityCoreError>;
