/*!
 * Local storage helpers for credentials and sessions
 *
 * # Security Model (2+1 Neural Shard Split)
 *
 * The Neural Key is split into 5 Neural Shards (3-of-5 threshold):
 * - 2 shards are stored encrypted on device (below threshold = cryptographically useless alone)
 * - 3 shards are given to the user
 *
 * To reconstruct the Neural Key:
 * - User provides passphrase (decrypts 2 stored shards)
 * - User provides 1 of their 3 shards
 * - 2 + 1 = 3 shards = threshold met
 *
 * Encryption uses:
 * - Argon2id (m=64MiB, t=3, p=4) to derive a 32-byte KEK from the user's passphrase
 * - XChaCha20-Poly1305 for authenticated encryption of each shard
 */

mod credentials;
mod kek;
mod session;

pub use credentials::{
    load_and_reconstruct_neural_key, load_credentials, load_machine_keypair,
    save_credentials_with_shards,
};
pub use session::{
    load_session, prompt_neural_shard, prompt_new_passphrase, prompt_passphrase, save_session,
};

use std::path::PathBuf;
use uuid::Uuid;
use zid_crypto::{derive_machine_keypair, MachineKeyCapabilities, MachineKeyPair, NeuralKey};

/// Domain separation for Neural Shard encryption
pub(crate) const SHARD_ENCRYPTION_DOMAIN: &[u8] = b"zid:client:neural-shard-encryption:v1";

/// Domain separation for device root encryption
pub(crate) const DEVICE_ROOT_ENCRYPTION_DOMAIN: &[u8] = b"zid:client:device-root-encryption:v1";

/// Capabilities of the machine key this client enrolls for its device.
pub fn device_machine_capabilities() -> MachineKeyCapabilities {
    MachineKeyCapabilities::AUTHENTICATE
        | MachineKeyCapabilities::SIGN
        | MachineKeyCapabilities::ENCRYPT
}

/// Derive this device's machine key pair from its root (epoch 0).
///
/// The device root is a random zid Neural Key generated per device, separate
/// from the identity's Neural Key; zid derives the machine key from it, so the
/// key can be rebuilt at every login without storing any signing seed.
pub fn derive_device_machine_keypair(
    device_root: &NeuralKey,
    identity_id: &Uuid,
    machine_id: &Uuid,
) -> anyhow::Result<MachineKeyPair> {
    let keypair = derive_machine_keypair(
        device_root,
        identity_id,
        machine_id,
        0,
        device_machine_capabilities(),
    )?;
    Ok(keypair)
}

pub fn get_credentials_path() -> PathBuf {
    PathBuf::from("./.session/credentials.json")
}

pub fn get_session_path() -> PathBuf {
    PathBuf::from("./.session/session.json")
}
