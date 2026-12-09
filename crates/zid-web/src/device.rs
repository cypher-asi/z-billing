//! An unlocked device: the machine key in memory, plus what is needed to
//! rebuild the identity key for enrolling another device.
//!
//! Secrets stay in this struct (WASM memory) and are zeroized on drop; the
//! page only ever gets signatures and public data back.

use base64::Engine;
use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;
use zeroize::Zeroizing;
use zid_crypto::{
    canonicalize_enrollment_message, derive_identity_signing_keypair, sign_as_identity,
    sign_as_machine, MachineEnrollmentRequest, MachineKeyPair, NeuralKey, ShamirShare,
    SignaturePurpose,
};

use crate::error::{Result, WebError};
use crate::identity::{device_machine_key, neural_key_from_shards, parse_shards};
use crate::vault::{self, KdfParams, Vault, VaultMeta, VaultSecrets};

/// A device whose vault was opened with its passphrase.
pub struct Device {
    meta: VaultMeta,
    machine_key: MachineKeyPair,
    secrets: VaultSecrets,
}

/// Public facts of an enrollment request, for the user to confirm.
#[derive(Debug, Serialize)]
pub struct EnrollmentSummary {
    /// Identity the new device wants to join.
    pub identity_id: Uuid,
    /// The new device's machine ID.
    pub machine_id: Uuid,
    /// The new device's name.
    pub device_name: String,
    /// The new device's platform.
    pub device_platform: String,
    /// Fingerprint the new device shows.
    pub fingerprint: String,
}

impl Device {
    /// Open `vault_json` with `passphrase` and rebuild the machine key.
    pub fn unlock(vault_json: &str, passphrase: &str) -> Result<Device> {
        let vault = Vault::from_json(vault_json)?;
        let secrets = vault::open(&vault, passphrase)?;
        let root_bytes: Zeroizing<[u8; 32]> = Zeroizing::new(
            hex::decode(&secrets.device_root)
                .ok()
                .and_then(|b| b.try_into().ok())
                .ok_or(WebError::WrongPassphrase)?,
        );
        let device_root = NeuralKey::from_bytes(&root_bytes);
        let machine_key = device_machine_key(
            &device_root,
            &vault.meta.identity_id,
            &vault.meta.machine_id,
        )?;
        Ok(Device {
            meta: vault.meta,
            machine_key,
            secrets,
        })
    }

    /// Clear metadata of this device.
    pub fn meta(&self) -> &VaultMeta {
        &self.meta
    }

    /// Fingerprint of this device's machine key.
    pub fn fingerprint(&self) -> String {
        zid_crypto::machine_key_fingerprint(&self.machine_key.public_key().to_bytes())
    }

    /// Sign a login challenge from `GET /v1/auth/challenge` (base64 JSON);
    /// returns the hex signature for `POST /v1/auth/login/machine`.
    pub fn sign_challenge(&self, challenge_b64: &str) -> Result<String> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(challenge_b64.trim())
            .map_err(|_| WebError::InvalidInput("Malformed login challenge".into()))?;
        let challenge: zid_crypto::Challenge = serde_json::from_slice(&bytes)
            .map_err(|_| WebError::InvalidInput("Malformed login challenge".into()))?;
        if challenge.entity_id != self.meta.machine_id {
            return Err(WebError::InvalidInput(
                "The login challenge is for another device".into(),
            ));
        }
        let message = zid_crypto::canonicalize_challenge(&challenge);
        let signature = sign_as_machine(
            &self.machine_key,
            SignaturePurpose::MachineChallenge,
            &message,
        )?;
        Ok(hex::encode(signature))
    }

    /// Authorize the device that made `token`, rebuilding the identity key
    /// from this vault's two shards plus one user shard, or from three user
    /// shards on a device that stores none. Returns the body of
    /// `POST /v1/machines/enroll`.
    pub fn authorize_enrollment(
        &self,
        token: &str,
        user_shards: &[String],
        now: u64,
    ) -> Result<Value> {
        let request = MachineEnrollmentRequest::from_token(token)
            .map_err(|_| WebError::InvalidInput("This is not a valid device code".into()))?;
        if request.identity_id != self.meta.identity_id {
            return Err(WebError::InvalidInput(
                "This device code is for a different account".into(),
            ));
        }
        let neural_key = self.neural_key(user_shards)?;
        let (_, identity_key) =
            derive_identity_signing_keypair(&neural_key, &self.meta.identity_id)?;
        let message = canonicalize_enrollment_message(
            &request.machine_id,
            &request.identity_id,
            &request.machine_public_key,
            request.capabilities,
            now,
        );
        let signature =
            sign_as_identity(&identity_key, SignaturePurpose::MachineEnrollment, &message)?;
        Ok(json!({
            "machine_id": request.machine_id,
            "namespace_id": request.identity_id,
            "public_key": hex::encode(&request.machine_public_key),
            "capabilities": request.machine_capabilities()?.to_string_vec(),
            "device_name": request.device_name,
            "device_platform": request.device_platform,
            "authorization_signature": hex::encode(signature),
            "created_at": now,
        }))
    }

    /// Re-encrypt this device's vault under a new passphrase.
    pub fn reseal(&self, new_passphrase: &str, kdf: KdfParams) -> Result<String> {
        vault::seal(self.meta.clone(), &self.secrets, new_passphrase, kdf)?.to_json()
    }

    fn neural_key(&self, user_shards: &[String]) -> Result<NeuralKey> {
        let user = parse_shards(user_shards)?;
        if !self.meta.has_shards {
            return neural_key_from_shards(&user);
        }
        if user.is_empty() {
            return Err(WebError::Shards(
                "Enter one of your recovery phrases".into(),
            ));
        }
        let mut shards: Vec<ShamirShare> =
            parse_shards(&self.secrets.shards).map_err(|_| WebError::WrongPassphrase)?;
        shards.extend(user);
        let neural_key = neural_key_from_shards(&shards)?;
        self.check_commitment(&neural_key)?;
        Ok(neural_key)
    }

    fn check_commitment(&self, neural_key: &NeuralKey) -> Result<()> {
        let expected = self.secrets.commitment.as_deref().unwrap_or_default();
        let actual = hex::encode(blake3::hash(neural_key.as_bytes()).as_bytes());
        if !zid_crypto::constant_time_compare(actual.as_bytes(), expected.as_bytes()) {
            return Err(WebError::Shards(
                "That recovery phrase does not belong to this account".into(),
            ));
        }
        Ok(())
    }
}

/// Decode an enrollment token for display before authorizing it.
pub fn inspect_enrollment_token(token: &str) -> Result<EnrollmentSummary> {
    let request = MachineEnrollmentRequest::from_token(token)
        .map_err(|_| WebError::InvalidInput("This is not a valid device code".into()))?;
    Ok(EnrollmentSummary {
        identity_id: request.identity_id,
        machine_id: request.machine_id,
        fingerprint: request.fingerprint(),
        device_name: request.device_name,
        device_platform: request.device_platform,
    })
}
