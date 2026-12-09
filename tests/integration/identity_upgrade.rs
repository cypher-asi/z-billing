//! Managed-to-self-custody upgrade over HTTP on Postgres: a managed user
//! signs in again, upgrades, and from then on signs in and acts with the
//! self-custody key, while the server-held managed key is gone and no
//! longer accepted for the identity.

#[path = "../common/email_api.rs"]
mod email_api;

use email_api::*;
use reqwest::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;
use zid_crypto::{
    canonicalize_challenge, canonicalize_enrollment_message, canonicalize_upgrade_message,
    derive_identity_signing_keypair, derive_machine_keypair, generate_neural_key, hkdf_derive_32,
    sign_as_identity, sign_as_machine, Challenge, IdentitySigningKey, MachineKeyCapabilities,
    MachineKeyPair, SignaturePurpose,
};
use zid_identity_core::{Identity, IdentityUpgradeRecord, ManagedIdentityKey, ManagedKeyring};
use zid_methods::types::AuthLinkRecord;
use zid_server::email::EmailConfig;
use zid_sessions::Session;
use zid_storage::{
    EncryptedStorage, Storage, StorageCipher, CF_AUTH_LINKS, CF_IDENTITIES, CF_IDENTITY_UPGRADES,
    CF_MANAGED_IDENTITY_KEYS, CF_SESSIONS,
};

const PASSWORD: &str = "upgrade password 42";
const UPGRADE: &str = "/v1/identity/upgrade";

/// A server (emails in `api.outbox`) and direct access to its database.
struct Env {
    api: Api,
    storage: EncryptedStorage,
}

async fn start() -> TestResult<Env> {
    let url = zid_storage::testing::fresh_database_url().await?;
    let api = Api::start_on_database(&url, EmailConfig::log()).await?;
    let cipher = StorageCipher::from_master_key(&MASTER_KEY)?;
    let config = zid_storage::testing::test_config(&url);
    let storage = EncryptedStorage::postgres(&config, cipher).await?;
    Ok(Env { api, storage })
}

fn error_code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

/// Email sign-up with the emailed link opened; returns the sign-in response
/// plus `identity_id`.
async fn verified_sign_up(env: &Env, email: &str) -> TestResult<Value> {
    sign_up(&env.api, email, PASSWORD).await
}

/// Mark the identity's sign-up email unverified, as accounts created
/// before sign-up waited for the link are stored.
async fn make_legacy_unverified(env: &Env, identity_id: Uuid) -> TestResult {
    let key = format!("{identity_id}:Email");
    let mut link: AuthLinkRecord = env
        .storage
        .get(CF_AUTH_LINKS, &key)
        .await?
        .ok_or("email link missing")?;
    link.verified = false;
    env.storage.put(CF_AUTH_LINKS, &key, &link).await?;
    Ok(())
}

/// The managed key the server holds for `identity_id`, opened the way the
/// server opens it.
async fn managed_key(env: &Env, identity_id: Uuid) -> TestResult<IdentitySigningKey> {
    let record: ManagedIdentityKey = env
        .storage
        .get(CF_MANAGED_IDENTITY_KEYS, &identity_id)
        .await?
        .ok_or("managed key record missing")?;
    let wrap = hkdf_derive_32(&MASTER_KEY, b"zid:service-keys:managed-identity-wrap:v1")?;
    Ok(ManagedKeyring::new(1, wrap).open(&record)?)
}

/// Pretend the session behind `created` started an hour ago.
async fn age_session(env: &Env, created: &Value) -> TestResult {
    let session_id: Uuid = field(created, "session_id")?.parse()?;
    let mut session: Session = env
        .storage
        .get(CF_SESSIONS, session_id.as_bytes())
        .await?
        .ok_or("session missing")?;
    session.created_at -= 3600;
    env.storage
        .put(CF_SESSIONS, session_id.as_bytes(), &session)
        .await?;
    Ok(())
}

/// A client-side machine: id and key pair from its own random root.
struct Machine {
    id: Uuid,
    keys: MachineKeyPair,
}

fn capabilities() -> MachineKeyCapabilities {
    MachineKeyCapabilities::AUTHENTICATE | MachineKeyCapabilities::SIGN
}

fn new_machine(identity_id: Uuid) -> TestResult<Machine> {
    let id = Uuid::new_v4();
    let root = generate_neural_key()?;
    let keys = derive_machine_keypair(&root, &identity_id, &id, 0, capabilities())?;
    Ok(Machine { id, keys })
}

/// `machine`'s enrollment into `identity_id`, signed by `key` at `created_at`.
fn enrollment_signature(
    key: &IdentitySigningKey,
    identity_id: Uuid,
    machine: &Machine,
    created_at: u64,
) -> TestResult<String> {
    let message = canonicalize_enrollment_message(
        &machine.id,
        &identity_id,
        &machine.keys.public_key().to_bytes(),
        capabilities().bits(),
        created_at,
    );
    let signature = sign_as_identity(key, SignaturePurpose::MachineEnrollment, &message)?;
    Ok(hex::encode(signature))
}

/// Body of `POST /v1/machines/enroll`, signed by `key`.
fn enrollment_body(
    key: &IdentitySigningKey,
    identity_id: Uuid,
    machine: &Machine,
) -> TestResult<Value> {
    let created_at = chrono::Utc::now().timestamp() as u64;
    Ok(json!({
        "machine_id": machine.id,
        "public_key": hex::encode(machine.keys.public_key().to_bytes()),
        "capabilities": ["AUTHENTICATE", "SIGN"],
        "device_name": "Second device",
        "device_platform": "test",
        "authorization_signature": enrollment_signature(key, identity_id, machine, created_at)?,
        "created_at": created_at,
    }))
}

/// What the client keeps from an upgrade it prepared.
struct Upgrade {
    body: Value,
    identity_key: IdentitySigningKey,
    identity_public_key: Vec<u8>,
    machine: Machine,
}

/// Generate a Neural Key and first machine and sign the upgrade, as a client.
fn prepare_upgrade(identity_id: Uuid) -> TestResult<Upgrade> {
    let neural_key = generate_neural_key()?;
    let (identity_public_key, identity_key) =
        derive_identity_signing_keypair(&neural_key, &identity_id)?;
    let commitment = zid_crypto::blake3_hash(neural_key.as_bytes());
    let message = canonicalize_upgrade_message(&identity_id, &identity_public_key, &commitment);
    let signature = sign_as_identity(&identity_key, SignaturePurpose::IdentityUpgrade, &message)?;
    let machine = new_machine(identity_id)?;
    let created_at = chrono::Utc::now().timestamp() as u64;
    let body = json!({
        "new_isk_public": hex::encode(&identity_public_key),
        "commitment": hex::encode(commitment),
        "new_isk_signature": hex::encode(signature),
        "machine_key": {
            "machine_id": machine.id,
            "public_key": hex::encode(machine.keys.public_key().to_bytes()),
            "capabilities": ["AUTHENTICATE", "SIGN"],
            "device_name": "First self-custody device",
            "device_platform": "test",
        },
        "machine_authorization_signature":
            enrollment_signature(&identity_key, identity_id, &machine, created_at)?,
        "created_at": created_at,
    });
    Ok(Upgrade {
        body,
        identity_key,
        identity_public_key,
        machine,
    })
}

/// Challenge-response login of `machine`; returns the access token.
async fn machine_login(api: &Api, machine: &Machine) -> TestResult<String> {
    let path = format!("/v1/auth/challenge?machine_id={}", machine.id);
    let (_, challenge) = api.get(&path, None).await;
    let decoded: Challenge = serde_json::from_slice(&decode_b64(&challenge, "challenge")?)?;
    let message = canonicalize_challenge(&decoded);
    let signature = sign_as_machine(&machine.keys, SignaturePurpose::MachineChallenge, &message)?;
    let login = json!({
        "challenge_id": field(&challenge, "challenge_id")?,
        "machine_id": machine.id,
        "signature": hex::encode(signature),
    });
    let session = api.ok("/v1/auth/login/machine", &login, None).await?;
    Ok(field(&session, "access_token")?.to_string())
}

fn identity_id_of(created: &Value) -> TestResult<Uuid> {
    Ok(field(created, "identity_id")?.parse()?)
}

#[tokio::test(flavor = "multi_thread")]
async fn managed_user_upgrades_then_signs_in_and_acts_with_the_new_key() -> TestResult {
    let env = start().await?;
    let email = "upgrade.me@example.com";
    let id = identity_id_of(&verified_sign_up(&env, email).await?)?;
    let token = login(&env.api, email, PASSWORD).await?;
    let upgrade = prepare_upgrade(id)?;

    let reply = env.api.ok(UPGRADE, &upgrade.body, Some(&token)).await?;
    assert_eq!(reply["tier"], "self_sovereign");
    let new_key = hex::encode(&upgrade.identity_public_key);
    assert_eq!(field(&reply, "identity_signing_public_key")?, new_key);
    assert_eq!(field(&reply, "machine_id")?, upgrade.machine.id.to_string());

    let session = machine_login(&env.api, &upgrade.machine).await?;
    let (_, me) = env.api.get("/v1/identity", Some(&session)).await;
    assert_eq!(field(&me, "identity_id")?, id.to_string());
    assert_eq!(field(&me, "identity_signing_public_key")?, new_key);
    let (_, tier) = env.api.get("/v1/identity/tier", Some(&session)).await;
    assert_eq!(tier["tier"], "self_sovereign");
    assert_eq!(tier["can_upgrade"], false);

    let second = new_machine(id)?;
    let body = enrollment_body(&upgrade.identity_key, id, &second)?;
    env.api
        .ok("/v1/machines/enroll", &body, Some(&session))
        .await?;
    machine_login(&env.api, &second).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn managed_key_is_deleted_and_refused_after_the_upgrade() -> TestResult {
    let env = start().await?;
    let email = "handover@example.com";
    let id = identity_id_of(&verified_sign_up(&env, email).await?)?;
    let token = login(&env.api, email, PASSWORD).await?;
    let old_key = managed_key(&env, id).await?;
    // Before the upgrade the server-held key speaks for the identity.
    let before = enrollment_body(&old_key, id, &new_machine(id)?)?;
    env.api
        .ok("/v1/machines/enroll", &before, Some(&token))
        .await?;

    let reply = env
        .api
        .ok(UPGRADE, &prepare_upgrade(id)?.body, Some(&token))
        .await?;

    let record: Option<ManagedIdentityKey> = env.storage.get(CF_MANAGED_IDENTITY_KEYS, &id).await?;
    assert!(record.is_none(), "managed key record survived the upgrade");
    let identity: Identity = env.storage.get(CF_IDENTITIES, &id).await?.ok_or("gone")?;
    let old_public = old_key.verifying_key().to_bytes();
    assert_ne!(identity.identity_signing_public_key, old_public);
    let handover: IdentityUpgradeRecord = env
        .storage
        .get(CF_IDENTITY_UPGRADES, &id)
        .await?
        .ok_or("no upgrade record")?;
    assert_eq!(handover.previous_public_key, old_public);
    assert_eq!(
        field(&reply, "previous_public_key")?,
        hex::encode(&old_public)
    );

    let after = enrollment_body(&old_key, id, &new_machine(id)?)?;
    let (status, body) = env
        .api
        .post("/v1/machines/enroll", &after, Some(&token))
        .await;
    assert_eq!(
        (status, error_code(&body)),
        (StatusCode::BAD_REQUEST, "INVALID_SIGNATURE")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn upgrade_needs_a_fresh_sign_in() -> TestResult {
    let env = start().await?;
    let email = "stale@example.com";
    let created = verified_sign_up(&env, email).await?;
    let id = identity_id_of(&created)?;
    age_session(&env, &created).await?;
    let upgrade = prepare_upgrade(id)?;

    let stale = field(&created, "access_token")?;
    let (status, body) = env.api.post(UPGRADE, &upgrade.body, Some(stale)).await;
    assert_eq!(
        (status, error_code(&body)),
        (StatusCode::UNAUTHORIZED, "REAUTH_REQUIRED")
    );
    assert_eq!(body["error"]["details"]["max_age_seconds"], 300);

    // A refreshed token keeps its session's sign-in time.
    let refresh = json!({
        "refresh_token": field(&created, "refresh_token")?,
        "session_id": field(&created, "session_id")?,
        "machine_id": field(&created, "machine_id")?,
    });
    let refreshed = env.api.ok("/v1/auth/refresh", &refresh, None).await?;
    let refreshed = field(&refreshed, "access_token")?;
    let (status, body) = env.api.post(UPGRADE, &upgrade.body, Some(refreshed)).await;
    assert_eq!(
        (status, error_code(&body)),
        (StatusCode::UNAUTHORIZED, "REAUTH_REQUIRED")
    );
    let identity: Identity = env.storage.get(CF_IDENTITIES, &id).await?.ok_or("gone")?;
    assert!(
        identity.tier.is_managed(),
        "refused upgrade changed the tier"
    );

    let fresh = login(&env.api, email, PASSWORD).await?;
    env.api.ok(UPGRADE, &upgrade.body, Some(&fresh)).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn self_custody_identities_cannot_upgrade() -> TestResult {
    let env = start().await?;
    let (identity_id, token) = create_self_custody_identity(&env.api).await?;
    let body = prepare_upgrade(identity_id.parse()?)?.body;
    let (status, reply) = env.api.post(UPGRADE, &body, Some(&token)).await;
    assert_eq!(
        (status, error_code(&reply)),
        (StatusCode::CONFLICT, "ALREADY_SELF_SOVEREIGN")
    );

    let email = "twice@example.com";
    let id = identity_id_of(&verified_sign_up(&env, email).await?)?;
    let token = login(&env.api, email, PASSWORD).await?;
    env.api
        .ok(UPGRADE, &prepare_upgrade(id)?.body, Some(&token))
        .await?;
    let (status, reply) = env
        .api
        .post(UPGRADE, &prepare_upgrade(id)?.body, Some(&token))
        .await;
    assert_eq!(
        (status, error_code(&reply)),
        (StatusCode::CONFLICT, "ALREADY_SELF_SOVEREIGN")
    );
    Ok(())
}

/// Sign-ups no longer create unverified accounts; older data still has them.
#[tokio::test(flavor = "multi_thread")]
async fn legacy_unverified_account_cannot_upgrade_or_add_ways_in() -> TestResult {
    let env = start().await?;
    let created = sign_up(&env.api, "unverified@example.com", PASSWORD).await?;
    let id = identity_id_of(&created)?;
    make_legacy_unverified(&env, id).await?;
    let token = field(&created, "access_token")?;
    let attach = json!({ "email": "more@example.com", "registration_request": b64(b"x") });
    let path = "/v1/credentials/email/register/init";
    let (status, reply) = env.api.post(path, &attach, Some(token)).await;
    assert_eq!(
        (status, error_code(&reply)),
        (StatusCode::FORBIDDEN, "EMAIL_NOT_VERIFIED")
    );
    let (_, tier) = env.api.get("/v1/identity/tier", Some(token)).await;
    assert_eq!(tier["can_upgrade"], false);
    let body = prepare_upgrade(id)?.body;
    let (status, reply) = env.api.post(UPGRADE, &body, Some(token)).await;
    assert_eq!(
        (status, error_code(&reply)),
        (StatusCode::FORBIDDEN, "EMAIL_NOT_VERIFIED")
    );
    Ok(())
}
