//! Round trip of every record type the server stores, through real Postgres.
//!
//! For each column family, the value (and key) type below is the one the
//! services write (`.put(CF_..)`, `batch.put(CF_..)`, `put_if_absent` in
//! zid-identity-core, zid-methods, zid-sessions, zid-integrations, zid-policy
//! and zid-server). Each record is written the way its service writes it,
//! read back with `get` and `scan_all` (plus `get_by_prefix` for tuple-keyed
//! index families) and compared by `bincode` bytes, since most stored types
//! do not implement `PartialEq`. The raw `zid_kv` rows are then checked: the
//! value is a sealed envelope that contains neither the plaintext record nor
//! a plaintext marker from it (device name, email, wallet address, ...), and
//! hashed-key families store a 32-byte HMAC instead of the identifier.
//! The raw rows are read through `zid_storage::PostgresBackend` because the
//! tests crate has no `sqlx` dependency.
//!
//! Skipped column families (nothing in the server crates writes them, so
//! there is no stored type to round trip):
//! - `machine_keys_by_namespace`: declared, never written.
//! - `oidc_nonces`: declared, never written.
//! - `jwks_cache`: declared, never written.
//! - `sessions_by_token_hash`: declared, never written.
//!
//! Every stored value type is public, so none is skipped for visibility.

#[path = "stored_types/email_delivery_records.rs"]
mod email_delivery_records;
#[path = "stored_types/harness.rs"]
mod harness;
#[path = "stored_types/invite_records.rs"]
mod invite_records;
#[path = "stored_types/login_machine_records.rs"]
mod login_machine_records;
#[path = "stored_types/oauth_code_records.rs"]
mod oauth_code_records;
#[path = "stored_types/profile_records.rs"]
mod profile_records;
#[path = "stored_types/samples.rs"]
mod samples;
#[path = "stored_types/server_samples.rs"]
mod server_samples;
#[path = "stored_types/service_session_records.rs"]
mod service_session_records;
#[path = "stored_types/sign_in_records.rs"]
mod sign_in_records;

use harness::{Db, Write};
use samples::*;
use server_samples::*;
use uuid::Uuid;
use zid_identity_core::IdentityNamespaceMembership;
use zid_methods::oauth::OAuthProvider;
use zid_methods::AuthMethodType;
use zid_storage::*;

/// Column families with no writer in the server crates (see module docs).
const SKIPPED: &[&str] = &[
    CF_MACHINE_KEYS_BY_NAMESPACE,
    CF_OIDC_NONCES,
    CF_JWKS_CACHE,
    CF_SESSIONS_BY_TOKEN_HASH,
];

/// Column families round-tripped by the tests below.
const COVERED: &[&str] = &[
    CF_IDENTITIES,
    CF_MANAGED_IDENTITY_KEYS,
    CF_IDENTITY_UPGRADES,
    CF_MACHINE_KEYS,
    CF_MACHINE_KEYS_BY_IDENTITY,
    CF_LOGIN_VIRTUAL_MACHINES,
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
    CF_SESSIONS,
    CF_SESSIONS_BY_IDENTITY,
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
];

#[test]
fn every_column_family_is_covered_or_skipped() {
    for cf in all_column_families() {
        let covered = COVERED.contains(&cf);
        let skipped = SKIPPED.contains(&cf);
        assert!(
            covered != skipped,
            "{cf}: covered={covered} skipped={skipped}"
        );
    }
    assert_eq!(COVERED.len() + SKIPPED.len(), all_column_families().len());
}

/// Identity core records, written in a batch like identity creation does.
#[tokio::test]
async fn identity_core_records() {
    let db = Db::new().await;
    let (identity_id, namespace_id) = (Uuid::new_v4(), Uuid::new_v4());
    let ident = identity(identity_id);
    let marker = FROZEN_REASON.as_bytes();
    db.round_trip(CF_IDENTITIES, &identity_id, &ident, Write::Batch, marker)
        .await;
    let ring = zid_identity_core::ManagedKeyring::new(1, [0x4d; 32]);
    let (managed_key, _) = ring.generate(identity_id, 1).unwrap();
    let cf = CF_MANAGED_IDENTITY_KEYS;
    let marker = managed_key.sealed_seed.clone();
    db.round_trip(cf, &identity_id, &managed_key, Write::PutIfAbsent, &marker)
        .await;
    let upgrade = upgrade_record(identity_id);
    let marker = upgrade.handover_signature.clone();
    db.round_trip(
        CF_IDENTITY_UPGRADES,
        &identity_id,
        &upgrade,
        Write::Batch,
        &marker,
    )
    .await;
    let ns = namespace(namespace_id, identity_id);
    let marker = NAMESPACE_NAME.as_bytes();
    db.round_trip(CF_NAMESPACES, &namespace_id, &ns, Write::Batch, marker)
        .await;
    let machine = machine_key(identity_id, namespace_id);
    let marker = DEVICE_NAME.as_bytes();
    db.round_trip(
        CF_MACHINE_KEYS,
        &machine.machine_id,
        &machine,
        Write::Batch,
        marker,
    )
    .await;

    let member = membership(identity_id, namespace_id);
    let key = (identity_id, namespace_id);
    let cf = CF_IDENTITY_NAMESPACE_MEMBERSHIPS;
    db.round_trip(cf, &key, &member, Write::Batch, b"").await;
    let other = (Uuid::new_v4(), namespace_id);
    db.round_trip(
        cf,
        &other,
        &membership(other.0, namespace_id),
        Write::Put,
        b"",
    )
    .await;
    db.assert_prefix::<_, _, IdentityNamespaceMembership>(cf, &identity_id, &key, &other)
        .await;
}

/// `(identity_id, x) -> ()` index families, scanned by identity prefix.
#[tokio::test]
async fn identity_index_records() {
    let db = Db::new().await;
    let identity_id = Uuid::new_v4();
    for cf in [CF_NAMESPACES_BY_IDENTITY, CF_MACHINE_KEYS_BY_IDENTITY] {
        let key = (identity_id, Uuid::new_v4());
        let other = (Uuid::new_v4(), Uuid::new_v4());
        db.round_trip(cf, &key, &(), Write::Batch, b"").await;
        db.round_trip(cf, &other, &(), Write::Batch, b"").await;
        db.assert_prefix::<_, _, ()>(cf, &identity_id, &key, &other)
            .await;
    }
}

/// Completion marker written by zid-storage's startup key migration.
#[tokio::test]
async fn storage_migration_markers() {
    let db = Db::new().await;
    let name = "hashed-keys:auth_credentials:v1".to_string();
    db.round_trip(
        CF_STORAGE_MIGRATIONS,
        &name,
        &1_700_000_000u64,
        Write::Put,
        b"",
    )
    .await;
}

/// Email credential and the auth link records stored next to it.
#[tokio::test]
async fn auth_method_records() {
    let db = Db::new().await;
    let identity_id = Uuid::new_v4();
    let email = EMAIL.as_bytes();
    let credential = email_credential(identity_id);
    db.round_trip(
        CF_AUTH_CREDENTIALS,
        &EMAIL.to_string(),
        &credential,
        Write::Put,
        email,
    )
    .await;

    let link_key = format!("{}:{:?}", identity_id, AuthMethodType::Email);
    db.round_trip(
        CF_AUTH_LINKS,
        &link_key,
        &auth_link(identity_id),
        Write::Put,
        email,
    )
    .await;
    let method_key = format!("{}:{}", AuthMethodType::Email.as_str(), EMAIL);
    let cf = CF_AUTH_LINKS_BY_METHOD;
    db.round_trip(cf, &method_key, &identity_id, Write::Put, email)
        .await;
    let primary = AuthMethodType::WalletEvm;
    db.round_trip(
        CF_PRIMARY_AUTH_METHOD,
        &identity_id,
        &primary,
        Write::Put,
        b"",
    )
    .await;
    let read: Option<AuthMethodType> = db
        .storage
        .get(CF_PRIMARY_AUTH_METHOD, &identity_id)
        .await
        .expect("get primary auth method");
    assert_eq!(read, Some(primary));
}

/// Short-lived login records: challenges, used nonces, wallet nonces, OAuth
/// and OPAQUE state.
#[tokio::test]
async fn login_state_records() {
    let db = Db::new().await;
    let identity_id = Uuid::new_v4();
    let ch = challenge(Uuid::new_v4());
    let marker = ch.purpose.clone().into_bytes();
    db.round_trip(CF_CHALLENGES, &ch.challenge_id, &ch, Write::Put, &marker)
        .await;
    // Machine/wallet login: hex nonce; recovery: its own nonce key string.
    let nonce_key = hex::encode(ch.nonce);
    let expiry = ch.exp + 60;
    db.round_trip(CF_USED_NONCES, &nonce_key, &expiry, Write::Put, b"")
        .await;
    let recovery_key = format!("recovery:{}", hex::encode([0x11u8; 32]));
    db.round_trip(
        CF_USED_NONCES,
        &recovery_key,
        &(expiry + 1),
        Write::Batch,
        b"",
    )
    .await;

    // Wallet sign-in: nonce record, then its single-use claim.
    let nonce = hex::encode([0x3Bu8; 16]);
    let record = wallet_nonce_record(identity_id);
    db.round_trip(
        CF_WALLET_NONCES,
        &nonce,
        &record,
        Write::PutIfAbsent,
        WALLET.as_bytes(),
    )
    .await;
    let claim = format!("wallet:{nonce}");
    let claim_expiry = record.expires_at + 60;
    db.round_trip(
        CF_USED_NONCES,
        &claim,
        &claim_expiry,
        Write::PutIfAbsent,
        b"",
    )
    .await;

    let state = hex::encode([0x2Au8; 32]);
    let oauth = oauth_state(&state, identity_id);
    let marker = oauth.nonce.clone().into_bytes();
    db.round_trip(CF_OAUTH_STATES, &state, &oauth, Write::Put, &marker)
        .await;

    let login_id = Uuid::new_v4();
    let login = opaque_login_state();
    let cf = CF_OPAQUE_LOGIN_STATE;
    db.round_trip(cf, &login_id, &login, Write::Put, EMAIL.as_bytes())
        .await;
}

/// Email verification / password-reset tokens: hashed token keys, and the
/// latest-token index keyed by address (a hashed-key family).
#[tokio::test]
async fn email_token_records() {
    use zid_methods::email_token::{
        ActiveEmailToken, EmailToken, EmailTokenPurpose, PendingEmailAttachment,
    };
    let db = Db::new().await;
    let identity_id = Uuid::new_v4();
    let hash = [0x5Cu8; 32];
    let token = EmailToken {
        purpose: EmailTokenPurpose::AttachEmail,
        email: EMAIL.to_string(),
        identity_id,
        created_at: 1_700_000_000,
        expires_at: 1_700_086_400,
        consumed: false,
        pending_opaque_record: Some(b"pending-opaque-record".to_vec()),
    };
    db.round_trip(CF_EMAIL_TOKENS, &hash, &token, Write::Put, EMAIL.as_bytes())
        .await;
    let key = format!("attach_email:{identity_id}:{EMAIL}");
    let active = ActiveEmailToken {
        token_hash: hash,
        issued_at: 1_700_000_000,
    };
    let cf = CF_EMAIL_TOKENS_BY_ADDRESS;
    db.round_trip(cf, &key, &active, Write::Put, EMAIL.as_bytes())
        .await;
    let pending = PendingEmailAttachment {
        token_hash: hash,
        expires_at: 1_700_086_400,
    };
    let cf = CF_PENDING_EMAIL_ATTACHMENTS;
    db.round_trip(cf, &(identity_id, hash), &pending, Write::Put, b"")
        .await;
}

/// OAuth links and wallet credentials, mostly in hashed-key families.
#[tokio::test]
async fn oauth_and_wallet_records() {
    let db = Db::new().await;
    let identity_id = Uuid::new_v4();
    let subject = OAUTH_SUBJECT.as_bytes();
    let link = oauth_link(identity_id);
    let google = OAuthProvider::Google.as_str();
    let link_key = format!("{google}:{OAUTH_SUBJECT}");
    db.round_trip(CF_OAUTH_LINKS, &link_key, &link, Write::Put, subject)
        .await;
    // Linking and identity creation store the link id and subject.
    let cf = CF_OAUTH_LINKS_BY_IDENTITY;
    let index_key = format!("{identity_id}:{google}");
    let entry = zid_methods::OAuthIdentityIndex {
        link_id: link.link_id,
        provider_user_id: OAUTH_SUBJECT.to_string(),
    };
    db.round_trip(cf, &index_key, &entry, Write::Put, subject)
        .await;

    let wallet = WALLET.as_bytes();
    let credential = wallet_credential(identity_id);
    let cf = CF_WALLET_CREDENTIALS;
    db.round_trip(cf, &WALLET.to_string(), &credential, Write::Put, wallet)
        .await;
    let index_key = format!("{}:{}", identity_id, WALLET);
    let cf = CF_WALLET_CREDENTIALS_BY_IDENTITY;
    db.round_trip(cf, &index_key, &(), Write::Put, wallet).await;
}

/// Sessions, their identity index, refresh tokens and JWT signing keys.
#[tokio::test]
async fn session_records() {
    let db = Db::new().await;
    let (session_id, identity_id) = (Uuid::new_v4(), Uuid::new_v4());
    let sess = session(session_id, identity_id);
    let reason = REVOKED_REASON.as_bytes();
    db.round_trip(
        CF_SESSIONS,
        session_id.as_bytes(),
        &sess,
        Write::Put,
        reason,
    )
    .await;
    let mut index_key = identity_id.as_bytes().to_vec();
    index_key.extend_from_slice(session_id.as_bytes());
    let empty: Vec<u8> = Vec::new();
    db.round_trip(CF_SESSIONS_BY_IDENTITY, &index_key, &empty, Write::Put, b"")
        .await;

    let token = refresh_token(Uuid::new_v4(), 2);
    let cf = CF_REFRESH_TOKENS;
    db.round_trip(cf, &token.token_hash, &token, Write::Put, reason)
        .await;
    // Family revocation rewrites the record under a `Vec<u8>` key.
    let revoked = refresh_token(Uuid::new_v4(), 3);
    let hash_vec = revoked.token_hash.to_vec();
    db.round_trip(cf, &hash_vec, &revoked, Write::Put, reason)
        .await;
    let family = family_key(token.token_family_id, token.generation);
    let cf = CF_REFRESH_TOKENS_BY_FAMILY;
    db.round_trip(cf, &family, &token.token_hash, Write::Put, b"")
        .await;

    let key = signing_key();
    db.round_trip(CF_SIGNING_KEYS, &key.key_id, &key, Write::Put, b"")
        .await;
}

/// Integration services, revocation events and webhook delivery logs.
#[tokio::test]
async fn integration_records() {
    let db = Db::new().await;
    let service_id = Uuid::new_v4();
    let service = integration_service(service_id);
    let cf = CF_INTEGRATION_SERVICES;
    let name = SERVICE_NAME.as_bytes();
    db.round_trip(cf, &service_id.as_bytes(), &service, Write::Put, name)
        .await;
    let cf = CF_INTEGRATION_SERVICES_BY_CERT;
    let fingerprint = service.client_cert_fingerprint;
    db.round_trip(cf, &fingerprint, service_id.as_bytes(), Write::Put, b"")
        .await;
    let key_hash = [0xA7u8; 32];
    let api_key = api_key_record(service_id);
    db.round_trip(
        CF_INTEGRATION_API_KEYS,
        &key_hash,
        &api_key,
        Write::Put,
        b"",
    )
    .await;
    let index_key = (service_id, api_key.key_id);
    db.round_trip(
        CF_INTEGRATION_API_KEYS_BY_SERVICE,
        &index_key,
        &key_hash,
        Write::Put,
        b"",
    )
    .await;

    let namespace_id = Uuid::new_v4();
    let event = revocation_event(namespace_id, 7);
    let key = revocation_key(namespace_id, event.sequence);
    let reason = REVOKED_REASON.as_bytes();
    db.round_trip(CF_REVOCATION_EVENTS, &key, &event, Write::Put, reason)
        .await;
    let read: Option<zid_integrations::RevocationEvent> = db
        .storage
        .get(CF_REVOCATION_EVENTS, &key)
        .await
        .expect("get");
    assert_eq!(read, Some(event.clone()));

    db.round_trip(CF_EVENT_SEQUENCES, &namespace_id, &7u64, Write::Put, b"")
        .await;
    let outbox = zid_integrations::OutboxEntry {
        due_at: NOW,
        service_id,
        event: event.clone(),
        attempt: 2,
        first_queued_at: NOW - 60,
        lease_until: Some(NOW + 120),
    };
    let outbox_key = (NOW.to_be_bytes(), service_id, event.event_id);
    db.round_trip(CF_WEBHOOK_OUTBOX, &outbox_key, &outbox, Write::Put, reason)
        .await;

    let mut processed = service_id.as_bytes().to_vec();
    processed.extend_from_slice(event.event_id.as_bytes());
    db.round_trip(CF_PROCESSED_EVENT_IDS, &processed, &NOW, Write::Put, b"")
        .await;

    let cf = CF_WEBHOOK_DELIVERY_LOG;
    let log_key = (service_id, event.event_id);
    let log = delivery_log(service_id, event.event_id);
    db.round_trip(cf, &log_key, &log, Write::Put, WEBHOOK_ERROR.as_bytes())
        .await;
    let other = (Uuid::new_v4(), event.event_id);
    db.round_trip(cf, &other, &delivery_log(other.0, other.1), Write::Put, b"")
        .await;
    db.assert_prefix::<_, _, zid_integrations::WebhookDeliveryLog>(
        cf,
        &service_id,
        &log_key,
        &other,
    )
    .await;
}

/// Reputation, rate limits and the OPAQUE server setup blob.
#[tokio::test]
async fn policy_and_server_records() {
    let db = Db::new().await;
    let identity_id = Uuid::new_v4();
    let record = reputation(identity_id);
    db.round_trip(CF_REPUTATION, &identity_id, &record, Write::Put, b"")
        .await;

    let client_ip = "203.0.113.77";
    let limit_key = format!("ip:{client_ip}");
    let state = limit_state();
    let cf = CF_RATE_LIMITS;
    db.round_trip(cf, &limit_key, &state, Write::Put, client_ip.as_bytes())
        .await;

    // zid-server stores the KEK-sealed `ServerSetup` once, under "setup".
    let setup_key = "setup".to_string();
    let blob: Vec<u8> = (0..=255u8).cycle().take(400).collect();
    let cf = CF_OPAQUE_SERVER_SETUP;
    db.round_trip(cf, &setup_key, &blob, Write::PutIfAbsent, b"")
        .await;
}

/// Login attempts and per-IP windows, first written with `put_if_absent`.
#[tokio::test]
async fn login_and_ip_limit_records() {
    let db = Db::new().await;
    let email = "limited@example.com";
    let attempts = zid_policy::LoginAttempts {
        attempts: 6,
        last_attempt_at: 1_750_000_000,
        locked_until: 1_750_000_060,
    };
    let key = format!("email:{email}");
    let (cf, write) = (CF_LOGIN_ATTEMPTS, Write::PutIfAbsent);
    db.round_trip(cf, &key, &attempts, write, email.as_bytes())
        .await;

    let client_ip = "203.0.113.78";
    let window = zid_policy::IpWindow {
        window_start: 1_750_000_000,
        window_secs: 300,
        requests: 3,
    };
    let key = format!("email_login:{client_ip}");
    let (cf, write) = (CF_IP_RATE_LIMITS, Write::PutIfAbsent);
    db.round_trip(cf, &key, &window, write, client_ip.as_bytes())
        .await;
}

fn wallet_nonce_record(identity_id: Uuid) -> zid_methods::wallet_auth::WalletNonceRecord {
    zid_methods::wallet_auth::WalletNonceRecord {
        purpose: zid_methods::WalletNoncePurpose::Link,
        wallet_type: zid_methods::WalletType::Ethereum,
        address: WALLET.to_string(),
        chain_id: "1".to_string(),
        identity_id: Some(identity_id),
        issued_at: 1_750_000_000,
        expires_at: 1_750_000_300,
    }
}
