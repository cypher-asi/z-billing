//! Policy engine type definitions.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Identity status for policy evaluation
///
/// Note: This mirrors the IdentityStatus in identity-core to avoid
/// circular dependencies. The caller must convert when building PolicyContext.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdentityStatus {
    Active = 0x01,
    Disabled = 0x02,
    Frozen = 0x03,
    Deleted = 0x04,
}

/// Policy evaluation context
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyContext {
    // Identity & Auth
    pub identity_id: Uuid,
    pub machine_id: Option<Uuid>,
    pub namespace_id: Uuid,
    pub auth_method: AuthMethod,

    // Operation
    pub operation: Operation,
    pub resource: Option<Resource>,

    // Request Context
    pub ip_address: String,
    pub user_agent: String,
    pub timestamp: u64,

    // Reputation
    pub reputation_score: i32, // -100 to +100
    pub recent_failed_attempts: u32,

    // Entity States (populated by caller via context enrichment)
    /// Identity status - if None, check is skipped
    pub identity_status: Option<IdentityStatus>,
    /// Whether the machine key has been revoked
    pub machine_revoked: Option<bool>,
    /// Machine key capabilities as bitflags
    pub machine_capabilities: Option<u32>,
    /// Whether the namespace is active
    pub namespace_active: Option<bool>,
}

/// Reputation record for persistent storage
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReputationRecord {
    pub identity_id: Uuid,
    pub score: i32,
    pub successful_attempts: u32,
    pub failed_attempts: u32,
    pub last_updated: u64,
}

/// Rate limit configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RateLimitConfig {
    /// IP rate limit window in seconds
    pub ip_window_seconds: u64,
    /// Maximum requests per IP window
    pub ip_max_requests: u32,
    /// Identity rate limit window in seconds
    pub identity_window_seconds: u64,
    /// Maximum requests per identity window
    pub identity_max_requests: u32,
    /// Failure tracking window in seconds
    pub failure_window_seconds: u64,
    /// Maximum failed attempts before lockout
    pub failure_max_attempts: u32,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            ip_window_seconds: 60,
            ip_max_requests: 100,
            identity_window_seconds: 3600,
            identity_max_requests: 1000,
            failure_window_seconds: 900, // 15 minutes
            failure_max_attempts: 5,
        }
    }
}

/// Policy decision
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyDecision {
    pub verdict: Verdict,
    pub required_factors: Vec<AuthFactor>,
    pub required_approvals: u8,
    pub rate_limit: Option<RateLimit>,
    pub audit_tags: Vec<String>,
    pub reason: String,
}

/// Policy verdict
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Allow = 0x01,
    Deny = 0x02,
    RequireAdditionalAuth = 0x03,
    RequireApproval = 0x04,
    RateLimited = 0x05,
}

/// Authentication method
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthMethod {
    MachineKey = 0x01,
    EmailPassword = 0x02,
    OAuth = 0x03,
    EvmWallet = 0x04,
}

/// Authentication factor
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthFactor {
    Password = 0x01,
    MachineKey = 0x04,
    WalletSignature = 0x05,
    EmailVerification = 0x06,
}

/// Operation types
#[repr(u16)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Operation {
    // Authentication
    Login = 0x0100,
    RefreshToken = 0x0101,

    // Identity Management
    CreateIdentity = 0x0200,
    DisableIdentity = 0x0201,
    FreezeIdentity = 0x0202,
    UnfreezeIdentity = 0x0203,

    // Machine Keys
    EnrollMachine = 0x0300,
    RevokeMachine = 0x0301,

    // Neural Key
    RotateNeuralKey = 0x0400,
    RecoverNeuralKey = 0x0401,
    InitiateRecovery = 0x0402,

    // Credentials
    ChangePassword = 0x0500,
    ResetPassword = 0x0501,
    AttachEmail = 0x0502,
    AttachWallet = 0x0503,

    // Sessions
    RevokeSession = 0x0700,
    RevokeAllSessions = 0x0701,
}

/// Resource being accessed
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Resource {
    Identity(Uuid),
    Machine(Uuid),
    Session(Uuid),
    Namespace(Uuid),
}

/// Rate limit info
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimit {
    pub window_seconds: u64,
    pub max_attempts: u32,
    pub remaining: u32,
    pub reset_at: u64,
}

/// Machine key capability bits, identical to `zid::MachineKeyCapabilities`
/// (re-exported by zid-crypto), because they are compared against the bits
/// stored on enrolled machines.
///
/// These are key-level abilities. zid defines no administrative bits
/// (enroll, revoke, approve): this module once declared `ENROLL`, `REVOKE`
/// and `APPROVE` at 0x08, 0x10 and 0x20, which zid assigns to `SVK_UNWRAP`,
/// `MLS_MESSAGING` and `VAULT_OPERATIONS`. Removing a device then required
/// MLS on the device, so CLI and web devices could not be removed. Who may
/// run an administrative operation is decided by identity ownership, session
/// authentication and approvals, not by capability bits.
pub mod capabilities {
    /// Can authenticate (sign challenges)
    pub const AUTHENTICATE: u32 = 0x01;
    /// Can sign messages
    pub const SIGN: u32 = 0x02;
    /// Can encrypt and decapsulate
    pub const ENCRYPT: u32 = 0x04;
    /// Can unwrap vault keys
    pub const SVK_UNWRAP: u32 = 0x08;
    /// Can take part in MLS groups
    pub const MLS_MESSAGING: u32 = 0x10;
    /// Can run vault operations
    pub const VAULT_OPERATIONS: u32 = 0x20;
    /// Can write to storage
    pub const STORE: u32 = 0x40;
    /// Can read from storage
    pub const FETCH: u32 = 0x80;

    /// Every bit with its zid name, for messages and audit tags.
    pub const NAMED: [(u32, &str); 8] = [
        (AUTHENTICATE, "AUTHENTICATE"),
        (SIGN, "SIGN"),
        (ENCRYPT, "ENCRYPT"),
        (SVK_UNWRAP, "SVK_UNWRAP"),
        (MLS_MESSAGING, "MLS_MESSAGING"),
        (VAULT_OPERATIONS, "VAULT_OPERATIONS"),
        (STORE, "STORE"),
        (FETCH, "FETCH"),
    ];
}

impl Operation {
    /// Check if operation is high-risk
    pub fn is_high_risk(&self) -> bool {
        matches!(
            self,
            Operation::DisableIdentity
                | Operation::FreezeIdentity
                | Operation::RotateNeuralKey
                | Operation::RevokeAllSessions
        )
    }

    /// Get required approval count
    pub fn required_approvals(&self) -> u8 {
        match self {
            Operation::RotateNeuralKey => 2,
            Operation::UnfreezeIdentity => 2,
            _ => 0,
        }
    }

    /// Get required machine capabilities for this operation
    ///
    /// Returns the capability bits the *acting* machine (the one the caller
    /// authenticated with) must hold; the machine an operation targets is a
    /// resource, and its capabilities are never checked. If the acting
    /// machine lacks a required bit, the operation is denied.
    pub fn required_capabilities(&self) -> u32 {
        use capabilities::*;
        match self {
            // Authentication operations
            Operation::Login | Operation::RefreshToken => AUTHENTICATE,

            // Identity management
            Operation::CreateIdentity => AUTHENTICATE | SIGN,
            Operation::DisableIdentity => AUTHENTICATE | SIGN,
            Operation::FreezeIdentity => AUTHENTICATE | SIGN,
            Operation::UnfreezeIdentity => AUTHENTICATE | SIGN,

            // Machine key operations
            Operation::EnrollMachine => AUTHENTICATE | SIGN,
            // Removing a device is authorized by an authenticated session of
            // the owning identity; the request carries no machine signature,
            // so SIGN would only lock out password and OAuth sessions, whose
            // virtual machines hold AUTHENTICATE alone.
            Operation::RevokeMachine => AUTHENTICATE,

            // Neural key operations (highly sensitive)
            // Approvals are counted by `required_approvals`, not a bit.
            Operation::RotateNeuralKey => AUTHENTICATE | SIGN,
            Operation::RecoverNeuralKey => AUTHENTICATE | SIGN,
            Operation::InitiateRecovery => AUTHENTICATE,

            // Credential operations
            Operation::ChangePassword => AUTHENTICATE | SIGN,
            Operation::ResetPassword => AUTHENTICATE,
            Operation::AttachEmail => AUTHENTICATE | SIGN,
            Operation::AttachWallet => AUTHENTICATE | SIGN,

            // Session operations
            Operation::RevokeSession => AUTHENTICATE | SIGN,
            Operation::RevokeAllSessions => AUTHENTICATE | SIGN,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_operation_is_high_risk() {
        assert!(Operation::RotateNeuralKey.is_high_risk());
        assert!(Operation::DisableIdentity.is_high_risk());
        assert!(!Operation::Login.is_high_risk());
        assert!(!Operation::EnrollMachine.is_high_risk());
    }

    #[test]
    fn test_operation_required_approvals() {
        assert_eq!(Operation::RotateNeuralKey.required_approvals(), 2);
        assert_eq!(Operation::UnfreezeIdentity.required_approvals(), 2);
        assert_eq!(Operation::Login.required_approvals(), 0);
    }

    #[test]
    fn test_operation_required_capabilities() {
        use capabilities::*;

        assert_eq!(Operation::Login.required_capabilities(), AUTHENTICATE);
        assert_eq!(
            Operation::EnrollMachine.required_capabilities(),
            AUTHENTICATE | SIGN
        );
        assert_eq!(
            Operation::RotateNeuralKey.required_capabilities(),
            AUTHENTICATE | SIGN
        );
    }

    /// A CLI or web device (AUTHENTICATE | SIGN | ENCRYPT) and a password
    /// session's virtual machine (AUTHENTICATE) can both remove a device;
    /// MLS_MESSAGING, once mistaken for a REVOKE bit, plays no part.
    #[test]
    fn revoke_machine_needs_no_device_specific_bit() {
        use capabilities::*;
        let required = Operation::RevokeMachine.required_capabilities();

        for acting in [AUTHENTICATE | SIGN | ENCRYPT, AUTHENTICATE] {
            assert_eq!(acting & required, required, "caps {acting:#x}");
        }
        assert_eq!(required & MLS_MESSAGING, 0);
    }

    /// No operation may require a bit zid does not define.
    #[test]
    fn required_capabilities_are_zid_bits() {
        let known = capabilities::NAMED
            .iter()
            .fold(0, |all, (bit, _)| all | bit);
        for operation in [
            Operation::EnrollMachine,
            Operation::RevokeMachine,
            Operation::RevokeAllSessions,
            Operation::UnfreezeIdentity,
            Operation::RotateNeuralKey,
            Operation::RecoverNeuralKey,
        ] {
            assert_eq!(operation.required_capabilities() & !known, 0);
        }
    }

    #[test]
    fn test_identity_status_values() {
        assert_eq!(IdentityStatus::Active as u8, 0x01);
        assert_eq!(IdentityStatus::Disabled as u8, 0x02);
        assert_eq!(IdentityStatus::Frozen as u8, 0x03);
        assert_eq!(IdentityStatus::Deleted as u8, 0x04);
    }

    #[test]
    fn test_rate_limit_config_default() {
        let config = RateLimitConfig::default();
        assert_eq!(config.ip_window_seconds, 60);
        assert_eq!(config.ip_max_requests, 100);
        assert_eq!(config.identity_window_seconds, 3600);
        assert_eq!(config.identity_max_requests, 1000);
        assert_eq!(config.failure_window_seconds, 900);
        assert_eq!(config.failure_max_attempts, 5);
    }
}
