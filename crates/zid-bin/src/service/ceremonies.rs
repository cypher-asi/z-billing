//! Identity recovery onto this device.
//!
//! Recovery needs no session: its only authorization is the identity key's
//! signature ([`zid_crypto::sign_recovery`], purpose-bound, with a timestamp
//! and a random nonce against replay) over the new machine's public key. The
//! server keeps the identity ID, enrolls the new machine and revokes every
//! other machine of the identity.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zid_crypto::{IdentitySigningKey, MachineKeyPair};

use crate::error::AppError;
use crate::infra::{crypto_adapter, http_client::HttpClient};
use crate::service::identity::MachineKeyBody;

/// Body of POST /v1/identity/recovery (server: RecoveryCeremonyRequest).
#[derive(Serialize)]
struct RecoveryBody {
    identity_id: Uuid,
    machine_key: MachineKeyBody,
    timestamp: u64,
    /// 32-byte nonce (hex)
    nonce: String,
    /// Identity signature (hex)
    signature: String,
}

#[derive(Deserialize, Debug)]
struct RecoveryResponse {
    identity_id: Uuid,
    machine_id: Uuid,
}

/// The new machine recovered onto this device.
pub struct RecoveryTarget<'a> {
    pub identity_id: Uuid,
    pub machine_id: Uuid,
    pub machine_keypair: &'a MachineKeyPair,
    pub device_name: &'a str,
    pub device_platform: &'a str,
}

/// Recover `target.identity_id` onto the new machine, signed by the identity
/// key. `client` needs no access token.
pub async fn recover(
    client: &HttpClient,
    identity_key: &IdentitySigningKey,
    target: &RecoveryTarget<'_>,
) -> Result<(), AppError> {
    let capabilities = crypto_adapter::machine_capabilities();
    let public_key = crypto_adapter::machine_public_key(target.machine_keypair);
    let proof = zid_crypto::sign_recovery(
        identity_key,
        &target.identity_id,
        &target.machine_id,
        &public_key,
        capabilities,
    )
    .map_err(|e| AppError::CryptoError(format!("Recovery signing failed: {e}")))?;

    let body = RecoveryBody {
        identity_id: target.identity_id,
        machine_key: MachineKeyBody {
            machine_id: target.machine_id,
            public_key: hex::encode(&public_key),
            capabilities: capabilities.to_string_vec(),
            device_name: target.device_name.to_string(),
            device_platform: target.device_platform.to_string(),
        },
        timestamp: proof.timestamp,
        nonce: hex::encode(proof.nonce),
        signature: hex::encode(&proof.signature),
    };

    let response: RecoveryResponse = client.post("/v1/identity/recovery", &body).await?;
    if response.identity_id != target.identity_id || response.machine_id != target.machine_id {
        return Err(AppError::ServerError(
            200,
            "Recovery response does not match the request".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RecoveryBody serializes with exactly the field names of the server's
    /// RecoveryCeremonyRequest (zid-server/src/api/identity.rs).
    #[test]
    fn recovery_body_matches_server_contract() {
        let body = RecoveryBody {
            identity_id: Uuid::nil(),
            machine_key: MachineKeyBody {
                machine_id: Uuid::nil(),
                public_key: "cd".repeat(32),
                capabilities: vec!["AUTHENTICATE".into()],
                device_name: "Test Device".into(),
                device_platform: "test-os".into(),
            },
            timestamp: 1_700_000_000,
            nonce: "ab".repeat(32),
            signature: "ef".repeat(64),
        };

        let json: serde_json::Value = serde_json::to_value(&body).unwrap();
        let obj = json
            .as_object()
            .expect("RecoveryBody should serialize as a JSON object");
        for field in [
            "identity_id",
            "machine_key",
            "timestamp",
            "nonce",
            "signature",
        ] {
            assert!(
                obj.contains_key(field),
                "RecoveryBody is missing field '{field}'"
            );
        }
        assert_eq!(obj.len(), 5);
        assert!(obj["timestamp"].is_u64());
    }
}
