use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::AppError;
use crate::infra::{crypto_adapter, http_client::HttpClient};
use crate::service::identity::MachineKeyBody;
use crate::service::key_shard::DerivedKeys;

/// Body of POST /v1/identity/recovery (server: RecoveryCeremonyRequest).
#[derive(Serialize)]
struct RecoveryBody {
    new_identity_signing_public_key: String,
    machine_key: MachineKeyBody,
    approver_machine_ids: Vec<Uuid>,
    approval_signatures: Vec<String>,
}

#[derive(Deserialize, Debug)]
struct CeremonyResponse {
    success: bool,
    message: String,
}

/// The machine recovered onto this device, with its keys.
pub struct RecoveredMachine {
    pub machine_id: Uuid,
    pub keys: DerivedKeys,
}

pub async fn recover(
    client: &HttpClient,
    neural_key: &zid_crypto::NeuralKey,
    identity_id: &Uuid,
    device_name: &str,
    device_platform: &str,
) -> Result<RecoveredMachine, AppError> {
    let machine_id = Uuid::new_v4();
    let keys = crate::service::key_shard::derive_keys(neural_key, identity_id, &machine_id)?;

    let body = RecoveryBody {
        new_identity_signing_public_key: hex::encode(&keys.isk_public),
        machine_key: MachineKeyBody {
            machine_id,
            public_key: hex::encode(crypto_adapter::machine_public_key(&keys.machine_keypair)),
            capabilities: vec!["FULL_DEVICE".to_string()],
            device_name: device_name.to_string(),
            device_platform: device_platform.to_string(),
        },
        approver_machine_ids: Vec::new(),
        approval_signatures: Vec::new(),
    };

    let response: CeremonyResponse = client.post("/v1/identity/recovery", &body).await?;
    if !response.success {
        return Err(AppError::CryptoError(format!(
            "Recovery failed: {}",
            response.message
        )));
    }
    Ok(RecoveredMachine { machine_id, keys })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RecoveryBody serializes with the field names of the server's
    /// RecoveryCeremonyRequest (zid-server/src/api/identity.rs).
    #[test]
    fn recovery_body_matches_server_contract() {
        let body = RecoveryBody {
            new_identity_signing_public_key: "ab".repeat(32),
            machine_key: MachineKeyBody {
                machine_id: Uuid::nil(),
                public_key: "cd".repeat(32),
                capabilities: vec!["FULL_DEVICE".into()],
                device_name: "Test Device".into(),
                device_platform: "test-os".into(),
            },
            approver_machine_ids: Vec::new(),
            approval_signatures: Vec::new(),
        };

        let json: serde_json::Value = serde_json::to_value(&body).unwrap();
        let obj = json
            .as_object()
            .expect("RecoveryBody should serialize as a JSON object");
        for field in [
            "new_identity_signing_public_key",
            "machine_key",
            "approver_machine_ids",
            "approval_signatures",
        ] {
            assert!(
                obj.contains_key(field),
                "RecoveryBody is missing field '{field}'"
            );
        }
        assert_eq!(obj.len(), 4);
    }
}
