//! Onboarding flows: identity creation, recovery and login.
//!
//! The identity key comes from the Neural Key (held as shards); the machine key
//! comes from a random device root kept encrypted under the passphrase, so a
//! login needs only the passphrase and rebuilds the machine key each time.

use uuid::Uuid;

use crate::error::AppError;
use crate::infra::{crypto_adapter, http_client::HttpClient};
use crate::service::key_shard::{self, DerivedKeys, ShardSet};
use crate::service::session::{self, SessionTokens};
use crate::state::{IdentityViewModel, StoredCredentials, StoredSession};

const DEVICE_NAME: &str = "Desktop App";

/// Everything the app stores and shows after creating or recovering an identity.
pub struct OnboardingOutcome {
    pub identity: IdentityViewModel,
    pub session: SessionTokens,
    pub user_shard_hexes: Vec<String>,
    pub stored_credentials: StoredCredentials,
    pub stored_session: StoredSession,
}

pub fn stored_session(session: &SessionTokens) -> StoredSession {
    StoredSession {
        access_token: session.access_token.clone(),
        refresh_token: session.refresh_token.clone(),
        session_id: session.session_id,
        expires_at: session.expires_at.clone(),
    }
}

fn self_sovereign_view(identity_id: Uuid, created_at: String) -> IdentityViewModel {
    IdentityViewModel {
        identity_id,
        tier: "SelfSovereign".into(),
        status: "Active".into(),
        created_at,
        frozen: false,
        freeze_reason: None,
    }
}

fn user_shard_hexes(shard_set: &ShardSet) -> Vec<String> {
    shard_set
        .user_shards
        .iter()
        .map(|s| s.to_hex().to_string())
        .collect()
}

/// The device's keys and encrypted secrets, ready to be written to disk.
struct DeviceSecrets {
    shard_set: ShardSet,
    encrypted_device_root: Vec<u8>,
    device_root_nonce: [u8; 24],
    identity_id: Uuid,
    machine_id: Uuid,
    identity_signing_public_key: String,
    machine_public_key: String,
}

fn stored_credentials(secrets: DeviceSecrets) -> StoredCredentials {
    StoredCredentials {
        encrypted_shard_1: secrets.shard_set.device_shard_1_encrypted,
        encrypted_shard_2: secrets.shard_set.device_shard_2_encrypted,
        shards_nonce: secrets.shard_set.nonce.to_vec(),
        kek_salt: secrets.shard_set.salt.to_vec(),
        encrypted_device_root: secrets.encrypted_device_root,
        device_root_nonce: secrets.device_root_nonce.to_vec(),
        neural_key_commitment: secrets.shard_set.neural_key_commitment.to_vec(),
        identity_id: secrets.identity_id,
        machine_id: secrets.machine_id,
        identity_signing_public_key: secrets.identity_signing_public_key,
        machine_public_key: secrets.machine_public_key,
        device_name: DEVICE_NAME.into(),
        device_platform: std::env::consts::OS.into(),
    }
}

/// Create a self-sovereign identity, store its device secrets and log in.
pub async fn create_identity(
    client: &HttpClient,
    passphrase: &str,
) -> Result<OnboardingOutcome, AppError> {
    let result = crate::service::identity::create_self_sovereign(
        client,
        passphrase,
        DEVICE_NAME,
        std::env::consts::OS,
    )
    .await?;

    let user_shard_hexes = user_shard_hexes(&result.shard_set);
    let identity_id = result.response.identity_id;
    let machine_id = result.response.machine_id;
    let credentials = stored_credentials(DeviceSecrets {
        shard_set: result.shard_set,
        encrypted_device_root: result.encrypted_device_root,
        device_root_nonce: result.device_root_nonce,
        identity_id,
        machine_id,
        identity_signing_public_key: hex::encode(&result.isk_public),
        machine_public_key: result.machine_public_key,
    });

    let session =
        session::login_machine_after_create(client, &machine_id, passphrase, &credentials).await?;
    Ok(OnboardingOutcome {
        identity: self_sovereign_view(identity_id, result.response.created_at),
        stored_session: stored_session(&session),
        session,
        user_shard_hexes,
        stored_credentials: credentials,
    })
}

fn parse_shares(shard_hexes: &[String]) -> Result<Vec<zid_crypto::ShamirShare>, AppError> {
    shard_hexes
        .iter()
        .map(|h| {
            zid_crypto::ShamirShare::from_hex(h.trim())
                .map_err(|e| AppError::InvalidInput(format!("Invalid shard: {e:?}")))
        })
        .collect()
}

fn recovered_device_secrets(
    keys: &DerivedKeys,
    shard_set: ShardSet,
    identity_id: Uuid,
    machine_id: Uuid,
    passphrase: &str,
) -> Result<DeviceSecrets, AppError> {
    let (encrypted_device_root, device_root_nonce) = key_shard::encrypt_device_root_for_storage(
        &keys.device_root,
        passphrase,
        &shard_set.salt,
        &identity_id,
    )?;
    Ok(DeviceSecrets {
        shard_set,
        encrypted_device_root,
        device_root_nonce,
        identity_id,
        machine_id,
        identity_signing_public_key: hex::encode(&keys.isk_public),
        machine_public_key: hex::encode(crypto_adapter::machine_public_key(&keys.machine_keypair)),
    })
}

/// Recover an identity from its shards onto this device and log in.
pub async fn recover_identity(
    client: &HttpClient,
    shard_hexes: &[String],
    passphrase: &str,
) -> Result<OnboardingOutcome, AppError> {
    let shares = parse_shares(shard_hexes)?;
    let neural_key = crypto_adapter::combine_shards(&shares)?;
    let identity_id = Uuid::new_v4();

    let recovered = crate::service::ceremonies::recover(
        client,
        &neural_key,
        &identity_id,
        DEVICE_NAME,
        std::env::consts::OS,
    )
    .await?;

    let shard_set = key_shard::split_and_encrypt(&neural_key, &identity_id, passphrase)?;
    let user_shard_hexes = user_shard_hexes(&shard_set);
    let secrets = recovered_device_secrets(
        &recovered.keys,
        shard_set,
        identity_id,
        recovered.machine_id,
        passphrase,
    )?;

    let session = session::login_machine(
        client,
        &recovered.machine_id,
        &recovered.keys.machine_keypair,
    )
    .await?;
    Ok(OnboardingOutcome {
        identity: self_sovereign_view(identity_id, chrono::Utc::now().to_rfc3339()),
        stored_session: stored_session(&session),
        session,
        user_shard_hexes,
        stored_credentials: stored_credentials(secrets),
    })
}

/// Log in with the passphrase: rebuild the machine key and answer a challenge.
pub async fn login(
    client: &HttpClient,
    passphrase: &str,
    creds: &StoredCredentials,
) -> Result<(SessionTokens, IdentityViewModel), AppError> {
    let keypair = key_shard::unlock_machine_keypair(creds, passphrase)?;
    let session = session::login_machine(client, &creds.machine_id, &keypair).await?;

    let mut auth_client = client.clone();
    auth_client.set_access_token(Some(session.access_token.clone()));
    let identity = crate::service::identity::get_current(&auth_client).await?;

    Ok((session, identity))
}
