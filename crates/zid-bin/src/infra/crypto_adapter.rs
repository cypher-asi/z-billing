use uuid::Uuid;
use zeroize::Zeroizing;
use zid_crypto::{
    canonicalize_enrollment_message, canonicalize_identity_creation_message,
    derive_identity_signing_keypair, derive_machine_keypair, generate_neural_key,
    sign_as_identity, sign_as_machine, IdentitySigningKey, MachineKeyCapabilities,
    MachineKeyPair, NeuralKey, ShamirShare, SignaturePurpose,
};

use crate::error::AppError;

const SHARD_ENCRYPTION_DOMAIN: &[u8] = b"zid:client:neural-shard-encryption:v1";
const DEVICE_ROOT_ENCRYPTION_DOMAIN: &[u8] = b"zid:client:device-root-encryption:v1";

const ARGON2_M_COST: u32 = 65536;
const ARGON2_T_COST: u32 = 3;
const ARGON2_P_COST: u32 = 4;

fn crypto_error(context: &str, e: impl std::fmt::Display) -> AppError {
    AppError::CryptoError(format!("{context}: {e}"))
}

pub fn new_neural_key() -> Result<NeuralKey, AppError> {
    generate_neural_key().map_err(|e| crypto_error("Neural key generation failed", e))
}

pub fn split_shards(neural_key: &NeuralKey) -> Result<Vec<ShamirShare>, AppError> {
    zid_crypto::shamir_split(neural_key.as_bytes(), 5, 3)
        .map_err(|e| crypto_error("Shamir split failed", e))
}

pub fn combine_shards(shares: &[ShamirShare]) -> Result<NeuralKey, AppError> {
    let bytes = zid_crypto::shamir_combine(shares).map_err(|_| AppError::ShardCombineFailed)?;
    Ok(NeuralKey::from_bytes(&bytes))
}

pub fn derive_isk(
    neural_key: &NeuralKey,
    identity_id: &Uuid,
) -> Result<(Vec<u8>, IdentitySigningKey), AppError> {
    derive_identity_signing_keypair(neural_key, identity_id)
        .map_err(|e| crypto_error("ISK derivation failed", e))
}

/// Derive a machine key pair from a device root (epoch 0, all capabilities).
///
/// The device root is a random zid Neural Key kept (encrypted) on this device,
/// separate from the identity's Neural Key, so the machine key can be rebuilt
/// at every login without storing any signing seed.
pub fn derive_machine(
    device_root: &NeuralKey,
    identity_id: &Uuid,
    machine_id: &Uuid,
) -> Result<MachineKeyPair, AppError> {
    let caps = MachineKeyCapabilities::all();
    derive_machine_keypair(device_root, identity_id, machine_id, 0, caps)
        .map_err(|e| crypto_error("Machine key derivation failed", e))
}

/// The encoded machine public key sent to the server.
pub fn machine_public_key(keypair: &MachineKeyPair) -> Vec<u8> {
    keypair.public_key().to_bytes()
}

pub fn sign_creation_message(
    keypair: &IdentitySigningKey,
    identity_id: &Uuid,
    machine_id: &Uuid,
    isk_pub: &[u8],
    machine_public_key: &[u8],
) -> Result<(Vec<u8>, u64), AppError> {
    let created_at = chrono::Utc::now().timestamp() as u64;
    let message = canonicalize_identity_creation_message(
        identity_id,
        isk_pub,
        machine_id,
        machine_public_key,
        created_at,
    );
    let sig = sign_as_identity(keypair, SignaturePurpose::IdentityCreation, &message)
        .map_err(|e| crypto_error("Signing failed", e))?;
    Ok((sig, created_at))
}

/// Sign a machine enrollment; returns the signature and the timestamp it covers.
pub fn sign_enrollment_message(
    keypair: &IdentitySigningKey,
    identity_id: &Uuid,
    machine_id: &Uuid,
    machine_public_key: &[u8],
) -> Result<(Vec<u8>, u64), AppError> {
    let created_at = chrono::Utc::now().timestamp() as u64;
    let caps = MachineKeyCapabilities::all().bits();
    let message = canonicalize_enrollment_message(
        machine_id,
        identity_id,
        machine_public_key,
        caps,
        created_at,
    );
    let sig = sign_as_identity(keypair, SignaturePurpose::MachineEnrollment, &message)
        .map_err(|e| crypto_error("Signing failed", e))?;
    Ok((sig, created_at))
}

/// Sign a canonical login challenge with the machine key.
pub fn sign_challenge(keypair: &MachineKeyPair, canonical: &[u8]) -> Result<Vec<u8>, AppError> {
    sign_as_machine(keypair, SignaturePurpose::MachineChallenge, canonical)
        .map_err(|e| crypto_error("Signing failed", e))
}

pub fn neural_key_commitment(neural_key: &NeuralKey) -> [u8; 32] {
    zid_crypto::blake3_hash(neural_key.as_bytes())
}

pub fn derive_kek(passphrase: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>, AppError> {
    use argon2::{Algorithm, Argon2, Params, Version};

    let params = Params::new(ARGON2_M_COST, ARGON2_T_COST, ARGON2_P_COST, Some(32))
        .map_err(|e| AppError::CryptoError(format!("Invalid Argon2 parameters: {e}")))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);

    let mut kek = [0u8; 32];
    argon2
        .hash_password_into(passphrase.as_bytes(), salt, &mut kek)
        .map_err(|e| AppError::CryptoError(format!("Key derivation failed: {e}")))?;
    Ok(Zeroizing::new(kek))
}

pub fn encrypt_shard(
    kek: &[u8; 32],
    shard_bytes: &[u8],
    nonce: &[u8; 24],
    identity_id: &Uuid,
    shard_index: u8,
) -> Result<Vec<u8>, AppError> {
    let mut aad = Vec::with_capacity(SHARD_ENCRYPTION_DOMAIN.len() + 16 + 1);
    aad.extend_from_slice(SHARD_ENCRYPTION_DOMAIN);
    aad.extend_from_slice(identity_id.as_bytes());
    aad.push(shard_index);

    zid_crypto::encrypt(kek, shard_bytes, nonce, &aad)
        .map_err(|e| AppError::CryptoError(format!("Shard encryption failed: {e}")))
}

pub fn decrypt_shard(
    kek: &[u8; 32],
    ciphertext: &[u8],
    nonce: &[u8; 24],
    identity_id: &Uuid,
    shard_index: u8,
) -> Result<Vec<u8>, AppError> {
    let mut aad = Vec::with_capacity(SHARD_ENCRYPTION_DOMAIN.len() + 16 + 1);
    aad.extend_from_slice(SHARD_ENCRYPTION_DOMAIN);
    aad.extend_from_slice(identity_id.as_bytes());
    aad.push(shard_index);

    zid_crypto::decrypt(kek, ciphertext, nonce, &aad)
        .map_err(|_| AppError::PassphraseIncorrect)
}

pub fn encrypt_device_root(
    kek: &[u8; 32],
    device_root: &[u8],
    nonce: &[u8; 24],
    identity_id: &Uuid,
) -> Result<Vec<u8>, AppError> {
    let mut aad = Vec::with_capacity(DEVICE_ROOT_ENCRYPTION_DOMAIN.len() + 16);
    aad.extend_from_slice(DEVICE_ROOT_ENCRYPTION_DOMAIN);
    aad.extend_from_slice(identity_id.as_bytes());

    zid_crypto::encrypt(kek, device_root, nonce, &aad)
        .map_err(|e| crypto_error("Device root encryption failed", e))
}

pub fn decrypt_device_root(
    kek: &[u8; 32],
    ciphertext: &[u8],
    nonce: &[u8; 24],
    identity_id: &Uuid,
) -> Result<NeuralKey, AppError> {
    let mut aad = Vec::with_capacity(DEVICE_ROOT_ENCRYPTION_DOMAIN.len() + 16);
    aad.extend_from_slice(DEVICE_ROOT_ENCRYPTION_DOMAIN);
    aad.extend_from_slice(identity_id.as_bytes());

    let plaintext = Zeroizing::new(
        zid_crypto::decrypt(kek, ciphertext, nonce, &aad)
            .map_err(|_| AppError::PassphraseIncorrect)?,
    );
    let bytes: Zeroizing<[u8; 32]> = Zeroizing::new(
        plaintext
            .as_slice()
            .try_into()
            .map_err(|_| AppError::CryptoError("Invalid device root length".into()))?,
    );
    Ok(NeuralKey::from_bytes(&bytes))
}

pub fn generate_salt() -> [u8; 32] {
    let mut salt = [0u8; 32];
    use rand::RngCore;
    rand::thread_rng().fill_bytes(&mut salt);
    salt
}

pub fn generate_nonce() -> [u8; 24] {
    let mut nonce = [0u8; 24];
    use rand::RngCore;
    rand::thread_rng().fill_bytes(&mut nonce);
    nonce
}
