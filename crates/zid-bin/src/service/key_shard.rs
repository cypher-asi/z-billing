use uuid::Uuid;
use zid_crypto::{NeuralKey, ShamirShare};

use crate::error::AppError;
use crate::infra::crypto_adapter;

pub struct ShardSet {
    pub device_shard_1_encrypted: Vec<u8>,
    pub device_shard_2_encrypted: Vec<u8>,
    pub nonce: [u8; 24],
    pub salt: [u8; 32],
    pub user_shards: Vec<ShamirShare>,
    pub neural_key_commitment: [u8; 32],
}

pub struct DerivedKeys {
    pub isk_public: Vec<u8>,
    pub isk_keypair: zid_crypto::IdentitySigningKey,
    pub machine_keypair: zid_crypto::MachineKeyPair,
    /// This device's root; the machine key is derived from it.
    pub device_root: NeuralKey,
}

pub fn generate_neural_key() -> Result<NeuralKey, AppError> {
    crypto_adapter::new_neural_key()
}

pub fn split_and_encrypt(
    neural_key: &NeuralKey,
    identity_id: &Uuid,
    passphrase: &str,
) -> Result<ShardSet, AppError> {
    let shards = crypto_adapter::split_shards(neural_key)?;
    if shards.len() != 5 {
        return Err(AppError::CryptoError("Expected 5 shards".into()));
    }

    let salt = crypto_adapter::generate_salt();
    let nonce = crypto_adapter::generate_nonce();
    let kek = crypto_adapter::derive_kek(passphrase, &salt)?;

    let shard_0_bytes = shards[0].to_bytes();
    let shard_1_bytes = shards[1].to_bytes();

    let enc_0 = crypto_adapter::encrypt_shard(&kek, &shard_0_bytes, &nonce, identity_id, 0)?;
    let enc_1 = crypto_adapter::encrypt_shard(&kek, &shard_1_bytes, &nonce, identity_id, 1)?;

    let commitment = crypto_adapter::neural_key_commitment(neural_key);
    let user_shards = shards.into_iter().skip(2).collect();

    Ok(ShardSet {
        device_shard_1_encrypted: enc_0,
        device_shard_2_encrypted: enc_1,
        nonce,
        salt,
        user_shards,
        neural_key_commitment: commitment,
    })
}

pub fn decrypt_device_shards(
    encrypted_1: &[u8],
    encrypted_2: &[u8],
    nonce: &[u8; 24],
    salt: &[u8],
    identity_id: &Uuid,
    passphrase: &str,
) -> Result<(ShamirShare, ShamirShare), AppError> {
    let kek = crypto_adapter::derive_kek(passphrase, salt)?;
    let raw_0 = crypto_adapter::decrypt_shard(&kek, encrypted_1, nonce, identity_id, 0)?;
    let raw_1 = crypto_adapter::decrypt_shard(&kek, encrypted_2, nonce, identity_id, 1)?;

    let share_0 = ShamirShare::from_bytes(&raw_0)
        .map_err(|e| AppError::CryptoError(format!("Invalid shard data: {e:?}")))?;
    let share_1 = ShamirShare::from_bytes(&raw_1)
        .map_err(|e| AppError::CryptoError(format!("Invalid shard data: {e:?}")))?;
    Ok((share_0, share_1))
}

pub fn combine(
    shares: &[ShamirShare],
    expected_commitment: &[u8; 32],
) -> Result<NeuralKey, AppError> {
    let neural_key = crypto_adapter::combine_shards(shares)?;
    let actual = crypto_adapter::neural_key_commitment(&neural_key);
    if actual != *expected_commitment {
        return Err(AppError::ShardCombineFailed);
    }
    Ok(neural_key)
}

/// Derive the identity key from the Neural Key and a machine key from a fresh
/// device root generated for this device.
pub fn derive_keys(
    neural_key: &NeuralKey,
    identity_id: &Uuid,
    machine_id: &Uuid,
) -> Result<DerivedKeys, AppError> {
    let (isk_public, isk_keypair) = crypto_adapter::derive_isk(neural_key, identity_id)?;
    let device_root = crypto_adapter::new_neural_key()?;
    let machine_keypair = crypto_adapter::derive_machine(&device_root, identity_id, machine_id)?;

    Ok(DerivedKeys {
        isk_public,
        isk_keypair,
        machine_keypair,
        device_root,
    })
}

/// Encrypt the device root under the passphrase KEK for local storage.
pub fn encrypt_device_root_for_storage(
    device_root: &NeuralKey,
    passphrase: &str,
    salt: &[u8],
    identity_id: &Uuid,
) -> Result<(Vec<u8>, [u8; 24]), AppError> {
    let kek = crypto_adapter::derive_kek(passphrase, salt)?;
    let nonce = crypto_adapter::generate_nonce();
    let encrypted =
        crypto_adapter::encrypt_device_root(&kek, device_root.as_bytes(), &nonce, identity_id)?;
    Ok((encrypted, nonce))
}

/// Rebuild this device's machine key pair from its stored, encrypted root.
pub fn unlock_machine_keypair(
    creds: &crate::state::StoredCredentials,
    passphrase: &str,
) -> Result<zid_crypto::MachineKeyPair, AppError> {
    let device_root = unlock_device_root(creds, passphrase)?;
    crypto_adapter::derive_machine(&device_root, &creds.identity_id, &creds.machine_id)
}

fn unlock_device_root(
    creds: &crate::state::StoredCredentials,
    passphrase: &str,
) -> Result<NeuralKey, AppError> {
    let kek = crypto_adapter::derive_kek(passphrase, &creds.kek_salt)?;
    let nonce: [u8; 24] = creds
        .device_root_nonce
        .as_slice()
        .try_into()
        .map_err(|_| AppError::StorageError("Invalid nonce length".into()))?;
    crypto_adapter::decrypt_device_root(
        &kek,
        &creds.encrypted_device_root,
        &nonce,
        &creds.identity_id,
    )
}

/// Parse user-entered shard hex strings (blank entries are skipped).
pub fn parse_shares(shard_hexes: &[String]) -> Result<Vec<ShamirShare>, AppError> {
    shard_hexes
        .iter()
        .map(|h| h.trim())
        .filter(|h| !h.is_empty())
        .map(|h| {
            ShamirShare::from_hex(h)
                .map_err(|e| AppError::InvalidInput(format!("Invalid shard: {e:?}")))
        })
        .collect()
}

/// Rebuild the identity key from three (or more) user shards.
pub fn identity_key_from_shards(
    identity_id: &Uuid,
    shard_hexes: &[String],
) -> Result<zid_crypto::IdentitySigningKey, AppError> {
    let neural_key = crypto_adapter::combine_shards(&parse_shares(shard_hexes)?)?;
    Ok(crypto_adapter::derive_isk(&neural_key, identity_id)?.1)
}

/// Rebuild the identity key on a device holding shards: its two shards
/// (unlocked with the passphrase) plus one user shard, checked against the
/// stored Neural Key commitment.
pub fn identity_key_from_device(
    creds: &crate::state::StoredCredentials,
    passphrase: &str,
    user_shard_hex: &str,
) -> Result<zid_crypto::IdentitySigningKey, AppError> {
    let shards = creds.shards.as_ref().ok_or_else(|| {
        AppError::InvalidInput("This device holds no Neural Shards; enter 3 shards".into())
    })?;
    let user_share = parse_shares(&[user_shard_hex.to_string()])?
        .pop()
        .ok_or_else(|| AppError::InvalidInput("Enter one recovery shard".into()))?;
    let nonce: [u8; 24] = shards
        .shards_nonce
        .as_slice()
        .try_into()
        .map_err(|_| AppError::StorageError("Invalid shard nonce".into()))?;
    let commitment: [u8; 32] = shards
        .neural_key_commitment
        .as_slice()
        .try_into()
        .map_err(|_| AppError::StorageError("Invalid commitment".into()))?;
    let (share_0, share_1) = decrypt_device_shards(
        &shards.encrypted_shard_1,
        &shards.encrypted_shard_2,
        &nonce,
        &creds.kek_salt,
        &creds.identity_id,
        passphrase,
    )?;
    let neural_key = combine(&[share_0, share_1, user_share], &commitment)?;
    Ok(crypto_adapter::derive_isk(&neural_key, &creds.identity_id)?.1)
}
