//! A database written by a server from before the service key hierarchy,
//! opened by the current server: its managed users still log in, the access
//! tokens it issued still verify, and its managed identity gets a random
//! sealed key in place of the one derived from the master key.

#[path = "../common/email_api.rs"]
mod email_api;

use email_api::*;
use uuid::Uuid;
use zid_crypto::{
    decrypt_jwt_signing_key, encrypt_jwt_signing_key, hkdf_derive_32, IdentitySigningKey,
};
use zid_identity_core::{Identity, ManagedIdentityKey};
use zid_server::email::EmailConfig;
use zid_sessions::JwtSigningKey;
use zid_storage::{
    EncryptedStorage, Storage, StorageCipher, CF_IDENTITIES, CF_MANAGED_IDENTITY_KEYS,
    CF_SIGNING_KEYS, CF_STORAGE_MIGRATIONS,
};

const PASSWORD: &str = "correct horse battery staple 42";

async fn open(url: &str) -> TestResult<EncryptedStorage> {
    let cipher = StorageCipher::from_master_key(&MASTER_KEY)?;
    let config = zid_storage::testing::test_config(url);
    Ok(EncryptedStorage::postgres(&config, cipher).await?)
}

/// The signing key an older server derived for a managed identity: from the
/// master key, the method type and the identity id.
fn legacy_public_key(identity_id: Uuid) -> TestResult<Vec<u8>> {
    let mut ikm = MASTER_KEY.to_vec();
    ikm.extend_from_slice(b"email");
    ikm.extend_from_slice(identity_id.to_string().as_bytes());
    let seed = hkdf_derive_32(&ikm, b"cypher:managed:identity:v1")?;
    Ok(IdentitySigningKey::from_seed(&seed)
        .verifying_key()
        .to_bytes())
}

/// Put `identity_id` back the way an older server stored it: legacy public
/// key, no key record, no migration marker.
async fn rewind_managed_identity(storage: &EncryptedStorage, identity_id: Uuid) -> TestResult {
    let mut identity: Identity = storage
        .get(CF_IDENTITIES, &identity_id)
        .await?
        .ok_or("identity missing")?;
    identity.identity_signing_public_key = legacy_public_key(identity_id)?;
    storage.put(CF_IDENTITIES, &identity_id, &identity).await?;
    storage
        .delete(CF_MANAGED_IDENTITY_KEYS, &identity_id)
        .await?;
    let marker = "managed-identity-keys:v1".to_string();
    storage.delete(CF_STORAGE_MIGRATIONS, &marker).await?;
    Ok(())
}

/// Seal every JWT key under the master key, as older servers did.
async fn reseal_jwt_keys_under_master(storage: &EncryptedStorage) -> TestResult {
    let token_key = hkdf_derive_32(&MASTER_KEY, b"zid:service-keys:token-signing:v1")?;
    for (_, mut key) in storage.scan_all::<JwtSigningKey>(CF_SIGNING_KEYS).await? {
        let (nonce, id, epoch) = (key.private_key_nonce, key.key_id, key.epoch);
        let seed =
            decrypt_jwt_signing_key(&token_key, &key.private_key_encrypted, &nonce, &id, epoch)?;
        let seed: [u8; 32] = seed.as_slice().try_into()?;
        key.private_key_encrypted =
            encrypt_jwt_signing_key(&MASTER_KEY, &seed, &nonce, &id, epoch)?;
        storage.put(CF_SIGNING_KEYS, &key.key_id, &key).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn legacy_managed_identity_keeps_working_after_upgrade() -> TestResult {
    let url = zid_storage::testing::fresh_database_url().await?;
    let before = Api::start_on_database(&url, EmailConfig::log()).await?;
    let email = "legacy.managed@example.com";
    let created = sign_up(&before, email, PASSWORD).await?;
    let identity_id: Uuid = field(&created, "identity_id")?.parse()?;
    let old_token = login(&before, email, PASSWORD).await?;

    let storage = open(&url).await?;
    rewind_managed_identity(&storage, identity_id).await?;
    reseal_jwt_keys_under_master(&storage).await?;

    let after = Api::start_on_database(&url, EmailConfig::log()).await?;
    assert_eq!(
        after.current_identity(&old_token).await?,
        identity_id.to_string()
    );
    let new_token = login(&after, email, PASSWORD).await?;
    assert_eq!(
        after.current_identity(&new_token).await?,
        identity_id.to_string()
    );

    let identity: Identity = storage
        .get(CF_IDENTITIES, &identity_id)
        .await?
        .ok_or("identity missing")?;
    let record: ManagedIdentityKey = storage
        .get(CF_MANAGED_IDENTITY_KEYS, &identity_id)
        .await?
        .ok_or("managed key was not migrated")?;
    assert_ne!(
        identity.identity_signing_public_key,
        legacy_public_key(identity_id)?
    );
    assert_eq!(identity.identity_signing_public_key, record.public_key);
    Ok(())
}
