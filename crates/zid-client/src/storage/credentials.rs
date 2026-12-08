//! Credential storage and retrieval.

use anyhow::{Context, Result};
use std::fs;
use zeroize::{Zeroize, Zeroizing};
use zid_crypto::{decrypt, encrypt, MachineKeyPair, NeuralKey, ShamirShare};

use super::kek::derive_kek_from_passphrase;
use super::{
    derive_device_machine_keypair, get_credentials_path, DEVICE_ROOT_ENCRYPTION_DOMAIN,
    SHARD_ENCRYPTION_DOMAIN,
};
use crate::types::ClientCredentials;

/// Save credentials with 2 Neural Shards and the device root encrypted on device.
///
/// # Arguments
///
/// * `shards` - All 5 Neural Shards (shards 0-1 will be stored, 2-4 returned to user)
/// * `neural_key_commitment` - BLAKE3 hash of the Neural Key (for verification during reconstruction)
/// * `device_root` - This device's root secret; the machine key is derived from it at login
/// * `identity_id` - Identity UUID
/// * `machine_id` - Machine UUID
/// * `identity_signing_public_key` - Identity signing public key (hex-encoded)
/// * `device_name` - Human-readable device name
/// * `device_platform` - Platform identifier (e.g., "windows", "linux", "macos")
/// * `passphrase` - User-provided passphrase to derive KEK
///
/// # Returns
///
/// The 3 user shards that must be displayed and saved by the user.
///
/// # Security
///
/// The `neural_key_commitment` is stored to verify that reconstructed Neural Keys
/// from shards are correct. Without this, any 3 valid-format shards would reconstruct
/// *some* secret, but not necessarily the correct one.
#[allow(clippy::too_many_arguments)]
pub fn save_credentials_with_shards(
    shards: Vec<ShamirShare>,
    neural_key_commitment: &[u8; 32],
    device_root: &NeuralKey,
    identity_id: uuid::Uuid,
    machine_id: uuid::Uuid,
    identity_signing_public_key: &str,
    device_name: &str,
    device_platform: &str,
    passphrase: &str,
) -> Result<Vec<ShamirShare>> {
    if shards.len() != 5 {
        anyhow::bail!("Expected 5 Neural Shards, got {}", shards.len());
    }

    // Generate random salt (32 bytes)
    let mut salt = [0u8; 32];
    getrandom::getrandom(&mut salt)
        .map_err(|e| anyhow::anyhow!("Failed to generate salt: {}", e))?;

    // Generate random nonce (24 bytes for XChaCha20)
    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut nonce)
        .map_err(|e| anyhow::anyhow!("Failed to generate nonce: {}", e))?;

    // Derive KEK from passphrase
    let mut kek = derive_kek_from_passphrase(passphrase, &salt)?;

    // Encrypt shards 0 and 1 (stored on device)
    // Each shard is 33 bytes (1 byte index + 32 bytes data)
    let shard_1_bytes = shards[0].to_bytes();
    let shard_2_bytes = shards[1].to_bytes();

    let encrypted_shard_1 = encrypt(&kek, &shard_1_bytes, &nonce, SHARD_ENCRYPTION_DOMAIN)
        .map_err(|e| anyhow::anyhow!("Failed to encrypt Neural Shard 1: {}", e))?;

    // Use a different nonce for second shard (increment last byte)
    let mut nonce_2 = nonce;
    nonce_2[23] = nonce_2[23].wrapping_add(1);

    let encrypted_shard_2 = encrypt(&kek, &shard_2_bytes, &nonce_2, SHARD_ENCRYPTION_DOMAIN)
        .map_err(|e| anyhow::anyhow!("Failed to encrypt Neural Shard 2: {}", e))?;

    // Separate nonce for the device root
    let mut device_root_nonce = [0u8; 24];
    getrandom::getrandom(&mut device_root_nonce)
        .map_err(|e| anyhow::anyhow!("Failed to generate device root nonce: {}", e))?;
    let encrypted_device_root = encrypt(
        &kek,
        device_root.as_bytes(),
        &device_root_nonce,
        DEVICE_ROOT_ENCRYPTION_DOMAIN,
    )
    .map_err(|e| anyhow::anyhow!("Failed to encrypt device root: {}", e))?;

    // Zeroize KEK after use
    kek.zeroize();

    // Create credentials with encrypted shards, machine key, and commitment
    let credentials = ClientCredentials {
        encrypted_shard_1,
        encrypted_shard_2,
        shards_nonce: nonce.to_vec(),
        kek_salt: salt.to_vec(),
        encrypted_device_root,
        device_root_nonce: device_root_nonce.to_vec(),
        neural_key_commitment: neural_key_commitment.to_vec(),
        identity_id,
        machine_id,
        identity_signing_public_key: identity_signing_public_key.to_string(),
        device_name: device_name.to_string(),
        device_platform: device_platform.to_string(),
    };

    // Ensure the .session directory exists
    let path = get_credentials_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let json = serde_json::to_string_pretty(&credentials)?;
    fs::write(path, json)?;

    // Return the 3 user shards (indices 2, 3, 4)
    Ok(shards.into_iter().skip(2).collect())
}

/// Load credentials and reconstruct the Neural Key from 2 stored shards + 1 user shard.
///
/// # Arguments
///
/// * `passphrase` - User-provided passphrase to derive KEK and decrypt stored shards
/// * `user_shard` - One of the user's 3 Neural Shards
///
/// # Returns
///
/// Tuple of (NeuralKey, ClientCredentials)
///
/// # Security
///
/// This function verifies the reconstructed Neural Key against the stored commitment.
/// If the commitment doesn't match (e.g., wrong shards provided), an error is returned.
/// This prevents attackers from using arbitrary shards to derive wrong keys.
pub fn load_and_reconstruct_neural_key(
    passphrase: &str,
    user_shard: ShamirShare,
) -> Result<(zid_crypto::NeuralKey, ClientCredentials)> {
    let json = fs::read_to_string(get_credentials_path())
        .context("Failed to load credentials. Run 'create-identity' first.")?;
    let credentials: ClientCredentials = serde_json::from_str(&json)?;

    // Derive KEK from passphrase using stored salt
    let mut kek = derive_kek_from_passphrase(passphrase, &credentials.kek_salt)?;

    // Convert nonce to fixed-size array
    let nonce: [u8; 24] = credentials
        .shards_nonce
        .as_slice()
        .try_into()
        .context("Invalid nonce length")?;

    // Decrypt shard 1
    let decrypted_shard_1_bytes = decrypt(
        &kek,
        &credentials.encrypted_shard_1,
        &nonce,
        SHARD_ENCRYPTION_DOMAIN,
    )
    .map_err(|_| anyhow::anyhow!("Failed to decrypt Neural Shard 1. Wrong passphrase?"))?;

    // Decrypt shard 2 (uses incremented nonce)
    let mut nonce_2 = nonce;
    nonce_2[23] = nonce_2[23].wrapping_add(1);

    let decrypted_shard_2_bytes = decrypt(
        &kek,
        &credentials.encrypted_shard_2,
        &nonce_2,
        SHARD_ENCRYPTION_DOMAIN,
    )
    .map_err(|_| anyhow::anyhow!("Failed to decrypt Neural Shard 2. Wrong passphrase?"))?;

    // Zeroize KEK after use
    kek.zeroize();

    // Parse decrypted bytes back into ShamirShare
    let shard_1 = ShamirShare::from_bytes(&decrypted_shard_1_bytes)
        .map_err(|e| anyhow::anyhow!("Invalid Neural Shard 1 format: {:?}", e))?;
    let shard_2 = ShamirShare::from_bytes(&decrypted_shard_2_bytes)
        .map_err(|e| anyhow::anyhow!("Invalid Neural Shard 2 format: {:?}", e))?;

    // Combine 3 shards to reconstruct Neural Key
    let shares = vec![shard_1, shard_2, user_shard];
    let neural_key_bytes = zid_crypto::shamir_combine(&shares)
        .map_err(|e| anyhow::anyhow!("Failed to reconstruct Neural Key: {:?}", e))?;
    let neural_key = NeuralKey::from_bytes(&neural_key_bytes);

    // Verify the reconstructed key against stored commitment
    // This prevents using fake shards to derive wrong keys
    let expected_commitment: [u8; 32] = credentials
        .neural_key_commitment
        .as_slice()
        .try_into()
        .context("Invalid neural key commitment length")?;
    let computed_commitment = zid_crypto::blake3_hash(neural_key.as_bytes());
    if computed_commitment != expected_commitment {
        anyhow::bail!(
            "Neural Key commitment mismatch: the provided shard does not match this identity. \
             Ensure you are using a shard from this identity's original set."
        );
    }

    Ok((neural_key, credentials))
}

/// Rebuild this device's machine key pair for authentication.
///
/// Login needs only the passphrase: it decrypts the device root stored at
/// enrollment, and zid derives the machine key from it again. No signing seed
/// is ever stored.
pub fn load_machine_keypair(passphrase: &str) -> Result<(MachineKeyPair, ClientCredentials)> {
    let credentials = load_credentials()?;

    let mut kek = derive_kek_from_passphrase(passphrase, &credentials.kek_salt)?;
    let nonce: [u8; 24] = credentials
        .device_root_nonce
        .as_slice()
        .try_into()
        .context("Invalid device root nonce length")?;
    let decrypted = decrypt(
        &kek,
        &credentials.encrypted_device_root,
        &nonce,
        DEVICE_ROOT_ENCRYPTION_DOMAIN,
    )
    .map_err(|_| anyhow::anyhow!("Failed to decrypt device key. Wrong passphrase?"));
    kek.zeroize();
    let decrypted = Zeroizing::new(decrypted?);

    let root_bytes: Zeroizing<[u8; 32]> = Zeroizing::new(
        decrypted
            .as_slice()
            .try_into()
            .context("Invalid device root length")?,
    );
    let device_root = NeuralKey::from_bytes(&root_bytes);
    let keypair = derive_device_machine_keypair(
        &device_root,
        &credentials.identity_id,
        &credentials.machine_id,
    )?;
    Ok((keypair, credentials))
}

/// Load credentials without decryption (for operations that don't need the Neural Key)
pub fn load_credentials() -> Result<ClientCredentials> {
    let json = fs::read_to_string(get_credentials_path())
        .context("Failed to load credentials. Run 'create-identity' first.")?;
    let credentials = serde_json::from_str(&json)?;
    Ok(credentials)
}
