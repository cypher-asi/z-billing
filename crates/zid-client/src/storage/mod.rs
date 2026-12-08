/*!
 * Local storage helpers for credentials and sessions
 *
 * # Security Model
 *
 * Each device has its own random device root, encrypted under the user's
 * passphrase; the machine key is derived from it at every login.
 *
 * A device that created or recovered the identity also stores 2 of the 5
 * Neural Shards (3-of-5 threshold), encrypted under the passphrase; the user
 * holds the other 3. Passphrase + 1 user shard = 3 shards = Neural Key.
 * Devices added by enrollment store no shards.
 *
 * Encryption uses:
 * - Argon2id (m=64MiB, t=3, p=4) to derive a 32-byte KEK from the user's passphrase
 * - XChaCha20-Poly1305 for authenticated encryption of the shards and device root
 *
 * All files live in a session directory (`./.session` for the CLI); every
 * function takes it explicitly.
 */

mod credentials;
mod kek;
mod session;

pub use credentials::{
    load_and_reconstruct_neural_key, load_credentials, load_machine_keypair,
    neural_key_from_user_shards, save_credentials_with_shards, save_device_credentials, DeviceInfo,
};
pub use session::{
    load_session, prompt_neural_shard, prompt_new_passphrase, prompt_passphrase, save_session,
};

use std::path::{Path, PathBuf};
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

/// The CLI's session directory.
pub fn default_session_dir() -> PathBuf {
    PathBuf::from("./.session")
}

pub fn credentials_path(dir: &Path) -> PathBuf {
    dir.join("credentials.json")
}

pub fn session_path(dir: &Path) -> PathBuf {
    dir.join("session.json")
}
