//! The OPAQUE `ServerSetup`, shared by every server instance.
//!
//! It is created once, on the first boot against an empty database, and
//! must then never change: every OPAQUE registration depends on it. Instances
//! that boot together race with an atomic insert-if-absent and all adopt the
//! winner's setup. The blob is sealed with a key derived from the service
//! master key, and the storage layer seals it again like every other value.

use anyhow::{Context, Result};
use zid_crypto::{
    decrypt, deserialize_server_setup, encrypt, generate_server_setup, hkdf_derive_32,
    serialize_server_setup, OpaqueServerSetup,
};
use zid_storage::{column_families::CF_OPAQUE_SERVER_SETUP, Storage};

/// Key used to store the single ServerSetup record
const OPAQUE_SETUP_KEY: &str = "setup";
const KEK_INFO: &[u8] = b"cypher:opaque:server-setup-kek:v1";
const NONCE_LEN: usize = 24;
/// This is the first stored record read at startup, so a database sealed
/// with another master key fails here; say so instead of only "value
/// authentication failed".
const KEY_MISMATCH_HINT: &str = "reading the OPAQUE ServerSetup failed; \"value authentication \
     failed\" means the database was initialized with a different SERVICE_MASTER_KEY";

/// Load the stored `ServerSetup`, or store a new one if there is none yet.
pub(crate) async fn load_or_generate_opaque_setup<S: Storage>(
    storage: &S,
    smk: &[u8; 32],
) -> Result<OpaqueServerSetup> {
    let kek = hkdf_derive_32(smk, KEK_INFO)?;
    let key = OPAQUE_SETUP_KEY.to_string();

    if let Some(blob) = storage
        .get::<_, Vec<u8>>(CF_OPAQUE_SERVER_SETUP, &key)
        .await
        .context(KEY_MISMATCH_HINT)?
    {
        tracing::info!("Loaded existing OPAQUE ServerSetup");
        return open_setup(&kek, &blob);
    }

    let setup = generate_server_setup();
    let blob = seal_setup(&kek, &setup)?;
    if storage
        .put_if_absent(CF_OPAQUE_SERVER_SETUP, &key, &blob)
        .await?
    {
        tracing::info!("Generated and stored new OPAQUE ServerSetup");
        return Ok(setup);
    }

    // Another instance stored its setup first; adopt it.
    let winner = storage
        .get::<_, Vec<u8>>(CF_OPAQUE_SERVER_SETUP, &key)
        .await?
        .context("OPAQUE ServerSetup missing after a concurrent insert")?;
    tracing::info!("Adopted the OPAQUE ServerSetup stored by another instance");
    open_setup(&kek, &winner)
}

fn seal_setup(kek: &[u8; 32], setup: &OpaqueServerSetup) -> Result<Vec<u8>> {
    let serialised = serialize_server_setup(setup)?;
    let mut nonce = [0u8; NONCE_LEN];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut nonce);
    let ciphertext = encrypt(kek, &serialised, &nonce, b"")?;
    let mut blob = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(&ciphertext);
    Ok(blob)
}

fn open_setup(kek: &[u8; 32], blob: &[u8]) -> Result<OpaqueServerSetup> {
    anyhow::ensure!(
        blob.len() > NONCE_LEN,
        "stored OPAQUE ServerSetup is truncated"
    );
    let (nonce_bytes, ciphertext) = blob.split_at(NONCE_LEN);
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(nonce_bytes);
    let plaintext = decrypt(kek, ciphertext, &nonce, b"").context(KEY_MISMATCH_HINT)?;
    Ok(deserialize_server_setup(&plaintext)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zid_storage::EncryptedStorage;

    #[tokio::test]
    async fn second_boot_loads_the_first_setup() {
        let storage = EncryptedStorage::open_test().unwrap();
        let smk = [1u8; 32];
        let first = load_or_generate_opaque_setup(&storage, &smk).await.unwrap();
        let second = load_or_generate_opaque_setup(&storage, &smk).await.unwrap();
        assert_eq!(
            serialize_server_setup(&first).unwrap(),
            serialize_server_setup(&second).unwrap()
        );
    }

    #[tokio::test]
    async fn boot_with_another_master_key_names_the_key() {
        let storage = EncryptedStorage::open_test().unwrap();
        load_or_generate_opaque_setup(&storage, &[3u8; 32])
            .await
            .unwrap();
        let error = load_or_generate_opaque_setup(&storage, &[4u8; 32])
            .await
            .expect_err("a different master key must not open the stored setup");
        assert!(
            format!("{error:#}").contains("SERVICE_MASTER_KEY"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn concurrent_boots_agree_on_one_setup() {
        let storage = std::sync::Arc::new(EncryptedStorage::open_test().unwrap());
        let boots = (0..8).map(|_| {
            let storage = storage.clone();
            tokio::spawn(async move {
                let setup = load_or_generate_opaque_setup(storage.as_ref(), &[2u8; 32])
                    .await
                    .unwrap();
                serialize_server_setup(&setup).unwrap()
            })
        });
        let mut setups = Vec::new();
        for boot in boots {
            setups.push(boot.await.unwrap());
        }
        assert!(setups.windows(2).all(|pair| pair[0] == pair[1]));
    }
}
