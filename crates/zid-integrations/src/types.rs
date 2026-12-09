//! Type definitions for integrations subsystem.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Integration service registration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationService {
    /// Unique service ID
    pub service_id: Uuid,

    /// Human-readable service name
    pub service_name: String,

    /// Fingerprint of the client certificate services were once registered
    /// with. Unused since API keys replaced client certificates; kept so
    /// stored records keep their layout. All zeros for new services.
    pub client_cert_fingerprint: [u8; 32],

    /// Namespaces whose events the service receives. `[ALL_NAMESPACES]`
    /// means every namespace; an empty list means none (see
    /// [`ALL_NAMESPACES`]).
    pub namespace_filter: Vec<Uuid>,

    /// Permitted scopes
    pub scopes: Vec<Scope>,

    /// Webhook configuration (optional)
    pub webhook_config: Option<WebhookConfig>,

    /// Created timestamp
    pub created_at: u64,

    /// Last used timestamp
    pub last_used_at: Option<u64>,

    /// Whether service is revoked
    pub revoked: bool,

    /// Revoked timestamp
    pub revoked_at: Option<u64>,
}

/// Stored as the only entry of [`IntegrationService::namespace_filter`] to
/// grant every namespace, which a service gets only when registered with
/// `all_namespaces: true`.
///
/// A marker in the list instead of a new field keeps the stored (bincode)
/// layout of [`IntegrationService`], so existing rows still decode. The
/// all-ones UUID is never a namespace id (those are v4, with version bits
/// `0100`), and registration refuses it inside an explicit list.
///
/// Services stored before the flag existed with an empty filter used to get
/// every namespace; they now get none until re-registered with the flag or a
/// list. This is deliberate: no row is migrated to the wider grant.
pub const ALL_NAMESPACES: Uuid = Uuid::from_u128(u128::MAX);

impl IntegrationService {
    /// Whether the service was granted every namespace.
    pub fn has_all_namespaces(&self) -> bool {
        self.namespace_filter.contains(&ALL_NAMESPACES)
    }

    /// Whether the service may receive events of `namespace_id`. An empty
    /// filter covers nothing.
    pub fn covers_namespace(&self, namespace_id: Uuid) -> bool {
        self.has_all_namespaces() || self.namespace_filter.contains(&namespace_id)
    }
}

/// Service scope (permissions)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u16)]
pub enum Scope {
    /// Receive machine revoked events
    EventsMachineRevoked = 0x0001,

    /// Receive session revoked events
    EventsSessionRevoked = 0x0002,

    /// Receive identity frozen events
    EventsIdentityFrozen = 0x0004,

    /// Token introspection
    AuthIntrospect = 0x0008,
}

/// Webhook configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookConfig {
    /// Webhook URL
    pub url: String,

    /// HMAC secret for webhook signing
    pub secret: [u8; 32],

    /// Whether webhook is enabled
    pub enabled: bool,
}

/// Revocation event
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RevocationEvent {
    /// Unique event ID
    pub event_id: Uuid,

    /// Event type
    pub event_type: EventType,

    /// Namespace ID
    pub namespace_id: Uuid,

    /// Identity ID
    pub identity_id: Uuid,

    /// Machine ID (for machine revoked events)
    pub machine_id: Option<Uuid>,

    /// Session ID (for session revoked events)
    pub session_id: Option<Uuid>,

    /// Monotonic sequence number per namespace
    pub sequence: u64,

    /// Event timestamp (Unix seconds)
    pub timestamp: u64,

    /// Human-readable reason
    pub reason: String,
}

/// Event type
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum EventType {
    /// Machine key revoked
    MachineRevoked = 0x01,

    /// Session revoked
    SessionRevoked = 0x02,

    /// Identity frozen
    IdentityFrozen = 0x03,

    /// Identity disabled
    IdentityDisabled = 0x04,
}

impl EventType {
    /// Get event type name for SSE
    pub fn event_name(&self) -> &'static str {
        match self {
            EventType::MachineRevoked => "machine.revoked",
            EventType::SessionRevoked => "session.revoked",
            EventType::IdentityFrozen => "identity.frozen",
            EventType::IdentityDisabled => "identity.disabled",
        }
    }
}

/// Webhook delivery log
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookDeliveryLog {
    /// Unique delivery ID
    pub delivery_id: Uuid,

    /// Service ID
    pub service_id: Uuid,

    /// Event ID
    pub event_id: Uuid,

    /// Attempt number (1-indexed)
    pub attempt: u32,

    /// Delivery status
    pub status: DeliveryStatus,

    /// Last attempt timestamp
    pub attempted_at: u64,

    /// Next attempt timestamp (for retries)
    pub next_attempt_at: Option<u64>,

    /// Abandoned timestamp (max retries reached)
    pub abandoned_at: Option<u64>,

    /// HTTP status code (if available)
    pub http_status: Option<u16>,

    /// Error message (if failed)
    pub error_message: Option<String>,
}

/// Webhook delivery status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum DeliveryStatus {
    /// Queued for delivery
    Queued = 0x01,

    /// Successfully delivered
    Success = 0x02,

    /// Client error (4xx)
    ClientError = 0x03,

    /// Server error (5xx)
    ServerError = 0x04,

    /// Retrying after failure
    Retrying = 0x05,

    /// Abandoned (max retries reached)
    Abandoned = 0x06,
}

/// Service registration request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterServiceRequest {
    /// Service name
    pub service_name: String,

    /// Namespaces whose events the service receives (at most 100). Must be
    /// non-empty unless `all_namespaces` is set.
    pub namespace_filter: Vec<Uuid>,

    /// Grant every namespace. Exclusive with a non-empty `namespace_filter`;
    /// an empty filter without this flag is refused.
    #[serde(default)]
    pub all_namespaces: bool,

    /// Requested scopes
    pub scopes: Vec<Scope>,

    /// Webhook configuration (optional)
    pub webhook_config: Option<WebhookConfig>,
}

/// A stored integration API key, keyed by the SHA-256 of its secret. The
/// secret itself is shown once, when issued, and never stored.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApiKeyRecord {
    /// Service the key authenticates.
    pub service_id: Uuid,
    /// Key id, the second half of the per-service index key.
    pub key_id: Uuid,
    /// Issue time (Unix seconds).
    pub created_at: u64,
    /// End of validity (Unix seconds); set when the key is rotated out.
    pub expires_at: Option<u64>,
}

/// A webhook delivery waiting in the outbox, keyed by
/// `(due_at BE, service_id, event_id)` so the drain reads due rows first.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutboxEntry {
    /// When the next attempt is due (Unix seconds); also the key's first part.
    pub due_at: u64,
    /// Receiving service.
    pub service_id: Uuid,
    /// The event to deliver.
    pub event: RevocationEvent,
    /// Attempts made so far.
    pub attempt: u32,
    /// When the entry was first queued (Unix seconds).
    pub first_queued_at: u64,
    /// A drain claimed the entry and is delivering it until then; another
    /// drain may take it over afterwards (the first one crashed).
    pub lease_until: Option<u64>,
}
