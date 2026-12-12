//! Column family (logical keyspace) names.
//!
//! Every record lives in one column family; the storage layer rejects names
//! not listed in [`all_column_families`]. Column families listed in
//! [`HASHED_KEY_COLUMN_FAMILIES`] keep user identifiers in their keys and are
//! stored under a keyed hash instead of the plain key.

/// Identity records: identity_id → Identity
pub const CF_IDENTITIES: &str = "identities";

/// Server-held signing keys of managed identities: identity_id →
/// ManagedIdentityKey (random seed, sealed again under the managed-key wrap key)
pub const CF_MANAGED_IDENTITY_KEYS: &str = "managed_identity_keys";

/// Completed managed-to-self-custody upgrades: identity_id →
/// IdentityUpgradeRecord (written once; its insert makes an upgrade exclusive)
pub const CF_IDENTITY_UPGRADES: &str = "identity_upgrades";

/// Machine keys: machine_id → MachineKey
pub const CF_MACHINE_KEYS: &str = "machine_keys";

/// Machine keys by identity index: (identity_id, machine_id) → ()
pub const CF_MACHINE_KEYS_BY_IDENTITY: &str = "machine_keys_by_identity";

/// Login virtual machine of each identity: identity_id → machine_id (Uuid).
/// The machine id is random, so nobody can create a record under it before
/// the server does (ids derived from the identity id could be pre-claimed).
pub const CF_LOGIN_VIRTUAL_MACHINES: &str = "login_virtual_machines";

/// Machine keys by namespace index: (namespace_id, machine_id) → ()
pub const CF_MACHINE_KEYS_BY_NAMESPACE: &str = "machine_keys_by_namespace";

/// Namespaces: namespace_id → Namespace
pub const CF_NAMESPACES: &str = "namespaces";

/// Identity namespace memberships: (identity_id, namespace_id) → Membership
pub const CF_IDENTITY_NAMESPACE_MEMBERSHIPS: &str = "identity_namespace_memberships";

/// Namespaces by identity index: (identity_id, namespace_id) → ()
pub const CF_NAMESPACES_BY_IDENTITY: &str = "namespaces_by_identity";

/// Pending namespace invitations: (identity_id, namespace_id) →
/// NamespaceInvite. A membership is only created when the invitee accepts;
/// expired rows are removed by the cleanup job.
pub const CF_NAMESPACE_INVITES: &str = "namespace_invites";

/// Email credentials: lowercased email → Credential (key hashed, see
/// [`HASHED_KEY_COLUMN_FAMILIES`])
pub const CF_AUTH_CREDENTIALS: &str = "auth_credentials";

/// Challenges: challenge_id → Challenge (TTL: 5 min)
pub const CF_CHALLENGES: &str = "challenges";

/// Used nonces: nonce_hex → expiry_timestamp (TTL: challenge TTL + 60s)
pub const CF_USED_NONCES: &str = "used_nonces";

/// Wallet sign-in nonces: nonce → WalletNonceRecord (TTL: a few minutes).
/// Shared by every server instance; claimed once through `CF_USED_NONCES`
/// under the key `wallet:<nonce>`.
pub const CF_WALLET_NONCES: &str = "wallet_nonces";

/// OAuth/OIDC states: state_id → OAuthState (TTL: 10 min)
pub const CF_OAUTH_STATES: &str = "oauth_states";

/// OAuth/OIDC links: (provider, provider_user_id) → OAuthLink
pub const CF_OAUTH_LINKS: &str = "oauth_links";

/// OAuth/OIDC links by identity: "{identity_id}:{provider}" →
/// OAuthIdentityIndex (link id and provider user id)
pub const CF_OAUTH_LINKS_BY_IDENTITY: &str = "oauth_links_by_identity";

/// Wallet credentials: wallet_address → WalletCredential
pub const CF_WALLET_CREDENTIALS: &str = "wallet_credentials";

/// Wallet credentials by identity: (identity_id, wallet_address) → ()
pub const CF_WALLET_CREDENTIALS_BY_IDENTITY: &str = "wallet_credentials_by_identity";

/// Email addresses attached to an identity: (identity_id, entry_id) → email.
/// The address is only in the sealed value, so the key carries no user
/// identifier and a prefix scan reads one identity's rows.
pub const CF_EMAIL_CREDENTIALS_BY_IDENTITY: &str = "email_credentials_by_identity";

/// Sign-in settings of an identity: identity_id → SignInSettings (chosen
/// primary method and the lease held while a method is being removed)
pub const CF_SIGN_IN_SETTINGS: &str = "sign_in_settings";

/// How and when each sign-in method was verified:
/// "{identity_id}:{credential_type}:{identifier}" → MethodVerification
/// (key hashed, see [`HASHED_KEY_COLUMN_FAMILIES`]). A verified method with
/// no row was verified before times were recorded.
pub const CF_SIGN_IN_VERIFICATIONS: &str = "sign_in_verifications";

/// Auth method links: (identity_id, method_type) → AuthLinkRecord
pub const CF_AUTH_LINKS: &str = "auth_links";

/// Auth method links by method ID: method_key → identity_id
/// method_key format: "{method_type}:{method_id}" (e.g., "email:user@example.com")
pub const CF_AUTH_LINKS_BY_METHOD: &str = "auth_links_by_method";

/// Primary auth method: identity_id → AuthMethodType
pub const CF_PRIMARY_AUTH_METHOD: &str = "primary_auth_method";

/// OIDC nonces: nonce → created_at (TTL: 10 min)
pub const CF_OIDC_NONCES: &str = "oidc_nonces";

/// JWKS cache: provider → JwksKeySet (TTL: 1 hour)
pub const CF_JWKS_CACHE: &str = "jwks_cache";

/// Sessions: session_id → Session
pub const CF_SESSIONS: &str = "sessions";

/// Sessions by identity: (identity_id, session_id) → ()
pub const CF_SESSIONS_BY_IDENTITY: &str = "sessions_by_identity";

/// Sessions by token hash: token_hash → session_id
pub const CF_SESSIONS_BY_TOKEN_HASH: &str = "sessions_by_token_hash";

/// Refresh tokens: token_hash → RefreshToken
pub const CF_REFRESH_TOKENS: &str = "refresh_tokens";

/// Refresh tokens by family: (token_family_id, generation) → token_hash
pub const CF_REFRESH_TOKENS_BY_FAMILY: &str = "refresh_tokens_by_family";

/// OAuth authorization codes issued to registered clients (zpay's operator
/// console): hex SHA-256 of the code → AuthorizationCodeRecord (TTL: 60 s).
/// The code itself is never stored.
pub const CF_OAUTH_AUTHORIZATION_CODES: &str = "oauth_authorization_codes";

/// Sessions of registered service identities (`SERVICE_CLIENTS`, e.g.
/// aura-gateway for `z-billing`): session_id → ServiceSessionRecord. A
/// session is a service session exactly when it has a row here. Swept when
/// the session expires.
pub const CF_SERVICE_SESSIONS: &str = "service_sessions";

/// JWT signing keys: key_id → JwtSigningKey
pub const CF_SIGNING_KEYS: &str = "signing_keys";

/// Integration services: service_id → IntegrationService
pub const CF_INTEGRATION_SERVICES: &str = "integration_services";

/// Integration services by cert: cert_fingerprint → service_id. No longer
/// written or read (integrations authenticate with API keys); the cleanup
/// cron empties it.
pub const CF_INTEGRATION_SERVICES_BY_CERT: &str = "integration_services_by_cert";

/// Integration API keys: SHA-256(secret) → ApiKeyRecord (key hashed again
/// with the lookup key, see [`HASHED_KEY_COLUMN_FAMILIES`]; the secret itself
/// is never stored)
pub const CF_INTEGRATION_API_KEYS: &str = "integration_api_keys";

/// API keys of a service: (service_id, key_id) → SHA-256(secret)
pub const CF_INTEGRATION_API_KEYS_BY_SERVICE: &str = "integration_api_keys_by_service";

/// Last event sequence per namespace: namespace_id → u64 (advanced by
/// compare-and-swap, so every instance agrees on the order)
pub const CF_EVENT_SEQUENCES: &str = "event_sequences";

/// Webhook outbox: (due_at BE, service_id, event_id) → OutboxEntry, drained
/// by the `/cron/webhooks` job in due order
pub const CF_WEBHOOK_OUTBOX: &str = "webhook_outbox";

/// Revocation events: (namespace_id, sequence) → RevocationEvent
pub const CF_REVOCATION_EVENTS: &str = "revocation_events";

/// Processed event IDs: event_id → processed_at (TTL: 1 hour)
pub const CF_PROCESSED_EVENT_IDS: &str = "processed_event_ids";

/// Webhook delivery log: (service_id, event_id) → DeliveryStatus
pub const CF_WEBHOOK_DELIVERY_LOG: &str = "webhook_delivery_log";

/// Reputation records: identity_id → ReputationRecord
pub const CF_REPUTATION: &str = "reputation";

/// Rate limit state: rate_limit_key → RateLimitState
/// Keys are prefixed (e.g., "ip:192.168.1.1", "identity:uuid")
pub const CF_RATE_LIMITS: &str = "rate_limits";

/// OPAQUE ServerSetup blob: "setup" → encrypted ServerSetup
pub const CF_OPAQUE_SERVER_SETUP: &str = "opaque_server_setup";

/// OPAQUE login state between login start and finish: login_id → state (TTL)
pub const CF_OPAQUE_LOGIN_STATE: &str = "opaque_login_state";

/// Email verification and password-reset tokens:
/// BLAKE3(token) → EmailToken (TTL: 30 min to 24 h). Tokens themselves are
/// never stored, only their hashes.
pub const CF_EMAIL_TOKENS: &str = "email_tokens";

/// Latest token per purpose, identity and address:
/// "{purpose}:{identity_id}:{email}" → ActiveEmailToken. A newer token
/// replaces the older one, which then no longer redeems.
pub const CF_EMAIL_TOKENS_BY_ADDRESS: &str = "email_tokens_by_address";

/// Unredeemed attach-email tokens per identity: (identity_id, BLAKE3(token))
/// → PendingEmailAttachment. A password reset or change deletes them all, so
/// an address added by whoever held a session then can no longer attach.
pub const CF_PENDING_EMAIL_ATTACHMENTS: &str = "pending_email_attachments";

/// Email/password login attempts without success, shared by every server
/// instance: "email:{address}" | "identity:{uuid}" | "unknown:{address}"
/// → LoginAttempts (removed 24 h after the last attempt)
pub const CF_LOGIN_ATTEMPTS: &str = "login_attempts";

/// Per-client-IP request windows of anonymous endpoints that write rows:
/// "{endpoint class}:{ip}" → IpWindow (removed once the window ends)
pub const CF_IP_RATE_LIMITS: &str = "ip_rate_limits";

/// Completed storage data migrations: migration name → completed_at (unix secs)
pub const CF_STORAGE_MIGRATIONS: &str = "storage_migrations";

/// Outcome of the most recent email send, readable by every instance:
/// "last_send" → SendOutcome (status codes and categories, no addresses)
pub const CF_EMAIL_DELIVERY_STATUS: &str = "email_delivery_status";

/// Profile of each identity: identity_id -> Profile (name, bio, status and
/// the current avatar's id); absent until the owner first edits it
pub const CF_PROFILES: &str = "profiles";

/// Uploaded avatar images: avatar_id (random Uuid, new per upload) ->
/// AvatarImage (owner, sniffed image type, bytes). The row of a replaced or
/// removed avatar is deleted.
pub const CF_PROFILE_AVATARS: &str = "profile_avatars";

/// Column families whose keys contain user identifiers (email addresses,
/// OAuth subject ids, wallet addresses, client IPs).
///
/// Their keys are stored as `HMAC-SHA256(lookup_key, cf || key)`, with the
/// original key sealed inside the value so scans can still return it.
/// Prefix scans on them read the whole column family, so only point-lookup
/// column families belong here.
pub const HASHED_KEY_COLUMN_FAMILIES: &[&str] = &[
    CF_AUTH_CREDENTIALS,
    CF_AUTH_LINKS_BY_METHOD,
    CF_EMAIL_TOKENS_BY_ADDRESS,
    CF_INTEGRATION_API_KEYS,
    CF_OAUTH_LINKS,
    CF_WALLET_CREDENTIALS,
    CF_WALLET_CREDENTIALS_BY_IDENTITY,
    CF_SIGN_IN_VERIFICATIONS,
    CF_RATE_LIMITS,
    CF_LOGIN_ATTEMPTS,
    CF_IP_RATE_LIMITS,
];

/// Hashed-key column families that once stored plain keys.
///
/// Rows written before the family joined [`HASHED_KEY_COLUMN_FAMILIES`] are
/// re-keyed at startup by `EncryptedStorage::migrate_legacy_keys`.
pub const LEGACY_PLAIN_KEY_COLUMN_FAMILIES: &[&str] = &[CF_AUTH_CREDENTIALS];

/// Whether the keys of `cf` are stored as keyed hashes.
pub fn is_hashed_key_column_family(cf: &str) -> bool {
    HASHED_KEY_COLUMN_FAMILIES.contains(&cf)
}

/// Whether `cf` is a known column family.
pub fn is_known_column_family(cf: &str) -> bool {
    all_column_families().contains(&cf)
}

/// Get all column family names
pub fn all_column_families() -> Vec<&'static str> {
    vec![
        CF_IDENTITIES,
        CF_MANAGED_IDENTITY_KEYS,
        CF_IDENTITY_UPGRADES,
        CF_MACHINE_KEYS,
        CF_MACHINE_KEYS_BY_IDENTITY,
        CF_LOGIN_VIRTUAL_MACHINES,
        CF_MACHINE_KEYS_BY_NAMESPACE,
        CF_NAMESPACES,
        CF_IDENTITY_NAMESPACE_MEMBERSHIPS,
        CF_NAMESPACES_BY_IDENTITY,
        CF_NAMESPACE_INVITES,
        CF_AUTH_CREDENTIALS,
        CF_CHALLENGES,
        CF_USED_NONCES,
        CF_WALLET_NONCES,
        CF_OAUTH_STATES,
        CF_OAUTH_LINKS,
        CF_OAUTH_LINKS_BY_IDENTITY,
        CF_WALLET_CREDENTIALS,
        CF_WALLET_CREDENTIALS_BY_IDENTITY,
        CF_EMAIL_CREDENTIALS_BY_IDENTITY,
        CF_SIGN_IN_SETTINGS,
        CF_SIGN_IN_VERIFICATIONS,
        CF_AUTH_LINKS,
        CF_AUTH_LINKS_BY_METHOD,
        CF_PRIMARY_AUTH_METHOD,
        CF_OIDC_NONCES,
        CF_JWKS_CACHE,
        CF_SESSIONS,
        CF_SESSIONS_BY_IDENTITY,
        CF_SESSIONS_BY_TOKEN_HASH,
        CF_REFRESH_TOKENS,
        CF_REFRESH_TOKENS_BY_FAMILY,
        CF_SIGNING_KEYS,
        CF_INTEGRATION_SERVICES,
        CF_INTEGRATION_SERVICES_BY_CERT,
        CF_INTEGRATION_API_KEYS,
        CF_INTEGRATION_API_KEYS_BY_SERVICE,
        CF_EVENT_SEQUENCES,
        CF_WEBHOOK_OUTBOX,
        CF_REVOCATION_EVENTS,
        CF_PROCESSED_EVENT_IDS,
        CF_WEBHOOK_DELIVERY_LOG,
        CF_REPUTATION,
        CF_RATE_LIMITS,
        CF_OPAQUE_SERVER_SETUP,
        CF_OPAQUE_LOGIN_STATE,
        CF_EMAIL_TOKENS,
        CF_EMAIL_TOKENS_BY_ADDRESS,
        CF_PENDING_EMAIL_ATTACHMENTS,
        CF_LOGIN_ATTEMPTS,
        CF_IP_RATE_LIMITS,
        CF_STORAGE_MIGRATIONS,
        CF_EMAIL_DELIVERY_STATUS,
        CF_PROFILES,
        CF_PROFILE_AVATARS,
        CF_OAUTH_AUTHORIZATION_CODES,
        CF_SERVICE_SESSIONS,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_column_families_non_empty() {
        let cfs = all_column_families();
        assert!(!cfs.is_empty());
    }

    #[test]
    fn test_no_duplicate_column_families() {
        let cfs = all_column_families();
        let mut unique = std::collections::HashSet::new();

        for cf in &cfs {
            assert!(unique.insert(cf), "Duplicate column family: {}", cf);
        }
    }

    #[test]
    fn hashed_key_column_families_are_known() {
        for cf in HASHED_KEY_COLUMN_FAMILIES {
            assert!(is_known_column_family(cf), "{cf} is not a column family");
        }
        for cf in LEGACY_PLAIN_KEY_COLUMN_FAMILIES {
            assert!(is_hashed_key_column_family(cf), "{cf} is not hashed");
        }
        assert!(is_hashed_key_column_family(CF_AUTH_LINKS_BY_METHOD));
        assert!(is_hashed_key_column_family(CF_AUTH_CREDENTIALS));
        assert!(!is_hashed_key_column_family(CF_STORAGE_MIGRATIONS));
        assert!(!is_hashed_key_column_family(CF_SESSIONS_BY_IDENTITY));
    }
}
