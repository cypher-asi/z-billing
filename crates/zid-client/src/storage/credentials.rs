//! Credential storage and retrieval.

use anyhow::{Context, Result};
use std::fs;
use std::path::Path;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};
use zid_crypto::{decrypt, encrypt, MachineKeyPair, NeuralKey, ShamirShare};

use super::kek::derive_kek_from_passphrase;
use super::{
    credentials_path, derive_device_machine_keypair, DEVICE_ROOT_ENCRYPTION_DOMAIN,
    SHARD_ENCRYPTION_DOMAIN,
};
use crate::types::{ClientCredentials, EncryptedNeuralShards};

/// Who this device is: the identity and machine it holds keys for.
pub struct DeviceInfo {
    pub identity_id: Uuid,
    pub machine_id: Uuid,
    /// Identity signing public key (hex), when this device knows it.
    pub identity_signing_public_key: Option<String>,
    pub device_name: String,
    pub device_platform: String,
}

/// Save credentials with 2 Neural Shards and the device root encrypted on device.
///
/// `shards` must be all 5 Neural Shards: shards 0-1 are stored, 2-4 are
/// returned for the user. `neural_key_commitment` (BLAKE3 of the Neural Key)
/// is stored so a reconstruction from wrong shards is detected.
pub fn save_credentials_with_shards(
    dir: &Path,
    shards: Vec<ShamirShare>,
    neural_key_commitment: &[u8; 32],
    device_root: &NeuralKey,
    device: &DeviceInfo,
    passphrase: &str,
) -> Result<Vec<ShamirShare>> {
    if shards.len() != 5 {
        anyhow::bail!("Expected 5 Neural Shards, got {}", shards.len());
    }
    let salt = random_bytes::<32>("salt")?;
    let kek = Zeroizing::new(derive_kek_from_passphrase(passphrase, &salt)?);

    let nonce = random_bytes::<24>("nonce")?;
    let encrypted_shard_1 =
        encrypt(&kek, &shards[0].to_bytes(), &nonce, SHARD_ENCRYPTION_DOMAIN)
            .map_err(|e| anyhow::anyhow!("Failed to encrypt Neural Shard 1: {}", e))?;
    // The second shard uses the nonce with its last byte incremented.
    let mut nonce_2 = nonce;
    nonce_2[23] = nonce_2[23].wrapping_add(1);
    let encrypted_shard_2 = encrypt(
        &kek,
        &shards[1].to_bytes(),
        &nonce_2,
        SHARD_ENCRYPTION_DOMAIN,
    )
    .map_err(|e| anyhow::anyhow!("Failed to encrypt Neural Shard 2: {}", e))?;

    let neural_shards = EncryptedNeuralShards {
        encrypted_shard_1,
        encrypted_shard_2,
        shards_nonce: nonce.to_vec(),
        neural_key_commitment: neural_key_commitment.to_vec(),
    };
    let credentials = seal_device_root(&kek, &salt, device_root, device, Some(neural_shards))?;
    write_credentials(dir, &credentials)?;

    Ok(shards.into_iter().skip(2).collect())
}

/// Save credentials for a device that holds no Neural Shards (an enrolled
/// device): only its device root, encrypted under the passphrase.
pub fn save_device_credentials(
    dir: &Path,
    device_root: &NeuralKey,
    device: &DeviceInfo,
    passphrase: &str,
) -> Result<()> {
    let salt = random_bytes::<32>("salt")?;
    let kek = Zeroizing::new(derive_kek_from_passphrase(passphrase, &salt)?);
    let credentials = seal_device_root(&kek, &salt, device_root, device, None)?;
    write_credentials(dir, &credentials)
}

fn seal_device_root(
    kek: &[u8; 32],
    salt: &[u8; 32],
    device_root: &NeuralKey,
    device: &DeviceInfo,
    neural_shards: Option<EncryptedNeuralShards>,
) -> Result<ClientCredentials> {
    let device_root_nonce = random_bytes::<24>("device root nonce")?;
    let encrypted_device_root = encrypt(
        kek,
        device_root.as_bytes(),
        &device_root_nonce,
        DEVICE_ROOT_ENCRYPTION_DOMAIN,
    )
    .map_err(|e| anyhow::anyhow!("Failed to encrypt device root: {}", e))?;

    Ok(ClientCredentials {
        kek_salt: salt.to_vec(),
        encrypted_device_root,
        device_root_nonce: device_root_nonce.to_vec(),
        neural_shards,
        identity_id: device.identity_id,
        machine_id: device.machine_id,
        identity_signing_public_key: device.identity_signing_public_key.clone(),
        device_name: device.device_name.clone(),
        device_platform: device.device_platform.clone(),
    })
}

fn random_bytes<const N: usize>(what: &str) -> Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::getrandom(&mut bytes)
        .map_err(|e| anyhow::anyhow!("Failed to generate {}: {}", what, e))?;
    Ok(bytes)
}

fn write_credentials(dir: &Path, credentials: &ClientCredentials) -> Result<()> {
    fs::create_dir_all(dir)
        .with_context(|| format!("Failed to create session directory {}", dir.display()))?;
    let path = credentials_path(dir);
    let json = serde_json::to_string_pretty(credentials)?;
    fs::write(&path, json).with_context(|| format!("Failed to write {}", path.display()))?;
    restrict_permissions(&path)
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .with_context(|| format!("Failed to restrict permissions of {}", path.display()))
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) -> Result<()> {
    Ok(())
}

/// Load credentials and reconstruct the Neural Key from the 2 stored shards
/// and 1 user shard, checked against the stored commitment.
///
/// Fails on a device without stored shards (an enrolled device); use
/// [`neural_key_from_user_shards`] there.
pub fn load_and_reconstruct_neural_key(
    dir: &Path,
    passphrase: &str,
    user_shard: ShamirShare,
) -> Result<(NeuralKey, ClientCredentials)> {
    let credentials = load_credentials(dir)?;
    let stored = credentials.neural_shards.as_ref().context(
        "This device stores no Neural Shards (it was added by enrollment); provide 3 shards",
    )?;
    let (shard_1, shard_2) = decrypt_stored_shards(stored, &credentials.kek_salt, passphrase)?;

    let neural_key_bytes = zid_crypto::shamir_combine(&[shard_1, shard_2, user_shard])
        .map_err(|e| anyhow::anyhow!("Failed to reconstruct Neural Key: {:?}", e))?;
    let neural_key = NeuralKey::from_bytes(&neural_key_bytes);

    let expected_commitment: [u8; 32] = stored
        .neural_key_commitment
        .as_slice()
        .try_into()
        .context("Invalid neural key commitment length")?;
    if zid_crypto::blake3_hash(neural_key.as_bytes()) != expected_commitment {
        anyhow::bail!(
            "Neural Key commitment mismatch: the provided shard does not match this identity. \
             Ensure you are using a shard from this identity's original set."
        );
    }
    Ok((neural_key, credentials))
}

fn decrypt_stored_shards(
    stored: &EncryptedNeuralShards,
    salt: &[u8],
    passphrase: &str,
) -> Result<(ShamirShare, ShamirShare)> {
    let kek = Zeroizing::new(derive_kek_from_passphrase(passphrase, salt)?);
    let nonce: [u8; 24] = stored
        .shards_nonce
        .as_slice()
        .try_into()
        .context("Invalid nonce length")?;
    let mut nonce_2 = nonce;
    nonce_2[23] = nonce_2[23].wrapping_add(1);

    let decrypt_shard = |ciphertext: &[u8], nonce: &[u8; 24], n: u8| -> Result<ShamirShare> {
        let bytes = Zeroizing::new(
            decrypt(&kek, ciphertext, nonce, SHARD_ENCRYPTION_DOMAIN).map_err(|_| {
                anyhow::anyhow!("Failed to decrypt Neural Shard {n}. Wrong passphrase?")
            })?,
        );
        ShamirShare::from_bytes(&bytes)
            .map_err(|e| anyhow::anyhow!("Invalid Neural Shard {n} format: {:?}", e))
    };
    Ok((
        decrypt_shard(&stored.encrypted_shard_1, &nonce, 1)?,
        decrypt_shard(&stored.encrypted_shard_2, &nonce_2, 2)?,
    ))
}

/// Rebuild the Neural Key from 3 to 5 of the user's shards.
///
/// There is no commitment to check against here; a wrong set yields a wrong
/// identity key, which the server rejects.
pub fn neural_key_from_user_shards(shards: &[ShamirShare]) -> Result<NeuralKey> {
    if !(3..=5).contains(&shards.len()) {
        anyhow::bail!("Need 3 to 5 Neural Shards, got {}", shards.len());
    }
    let bytes = zid_crypto::shamir_combine(shards)
        .map_err(|e| anyhow::anyhow!("Failed to combine Neural Shards: {:?}", e))?;
    Ok(NeuralKey::from_bytes(&bytes))
}

/// Rebuild this device's machine key pair for authentication.
///
/// Login needs only the passphrase: it decrypts the device root stored at
/// creation, recovery or enrollment, and zid derives the machine key from it
/// again. No signing seed is ever stored.
pub fn load_machine_keypair(
    dir: &Path,
    passphrase: &str,
) -> Result<(MachineKeyPair, ClientCredentials)> {
    let credentials = load_credentials(dir)?;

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

/// Load credentials without decryption (for operations that don't need keys).
pub fn load_credentials(dir: &Path) -> Result<ClientCredentials> {
    let path = credentials_path(dir);
    let json = fs::read_to_string(&path).with_context(|| {
        format!(
            "Failed to load credentials from {}. Run 'create-identity', 'recover' or \
             'request-enrollment' first.",
            path.display()
        )
    })?;
    let credentials = serde_json::from_str(&json)?;
    Ok(credentials)
}
