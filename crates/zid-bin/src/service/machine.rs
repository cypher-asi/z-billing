use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zid_crypto::NeuralKey;

use crate::error::AppError;
use crate::infra::{crypto_adapter, http_client::HttpClient};
use crate::state::MachineViewModel;

#[derive(Serialize)]
struct EnrollBody {
    machine_id: Uuid,
    public_key: String,
    capabilities: Vec<String>,
    authorization_signature: String,
    device_name: String,
    device_platform: String,
    created_at: u64,
}

#[derive(Deserialize, Debug)]
pub struct EnrollResponse {
    pub machine_id: Uuid,
    pub enrolled_at: String,
}

#[derive(Deserialize, Debug)]
pub struct MachinesListResponse {
    pub machines: Vec<MachineInfo>,
}

#[derive(Deserialize, Debug)]
pub struct MachineInfo {
    pub machine_id: Uuid,
    pub device_name: String,
    pub device_platform: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub revoked: bool,
}

/// Enroll another machine for this identity.
///
/// Its key is derived from the identity's Neural Key, so a device holding the
/// shards can rebuild it.
pub async fn enroll(
    client: &HttpClient,
    neural_key: &NeuralKey,
    identity_id: &Uuid,
    device_name: &str,
    device_platform: &str,
) -> Result<EnrollResponse, AppError> {
    let machine_id = Uuid::new_v4();
    let (_, identity_key) = crypto_adapter::derive_isk(neural_key, identity_id)?;
    let machine = crypto_adapter::derive_machine(neural_key, identity_id, &machine_id)?;
    let machine_public_key = crypto_adapter::machine_public_key(&machine);

    let (sig, created_at) = crypto_adapter::sign_enrollment_message(
        &identity_key,
        identity_id,
        &machine_id,
        &machine_public_key,
    )?;

    let body = EnrollBody {
        machine_id,
        public_key: hex::encode(&machine_public_key),
        capabilities: vec!["FULL_DEVICE".to_string()],
        authorization_signature: hex::encode(sig),
        device_name: device_name.to_string(),
        device_platform: device_platform.to_string(),
        created_at,
    };

    client.post("/v1/machines/enroll", &body).await
}

pub async fn list(client: &HttpClient) -> Result<Vec<MachineViewModel>, AppError> {
    let resp: MachinesListResponse = client.get("/v1/machines").await?;
    Ok(resp
        .machines
        .into_iter()
        .map(|m| MachineViewModel {
            machine_id: m.machine_id,
            device_name: m.device_name,
            device_platform: m.device_platform,
            created_at: m.created_at,
            last_used_at: m.last_used_at,
            revoked: m.revoked,
        })
        .collect())
}

pub async fn revoke(client: &HttpClient, machine_id: &Uuid) -> Result<(), AppError> {
    #[derive(Serialize)]
    struct RevokeBody {
        reason: String,
    }

    let body = RevokeBody {
        reason: "Revoked by user".to_string(),
    };

    client
        .delete_with_body(&format!("/v1/machines/{machine_id}"), &body)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verify that EnrollBody serializes with field names matching
    /// the server's EnrollMachineRequest (POST /v1/machines/enroll).
    ///
    /// Server struct: zid-server/src/api/machines.rs :: EnrollMachineRequest
    #[test]
    fn enroll_body_matches_server_contract() {
        let body = EnrollBody {
            machine_id: Uuid::nil(),
            public_key: "ab".repeat(32),
            capabilities: vec!["FULL_DEVICE".into()],
            authorization_signature: "ef".repeat(64),
            device_name: "Test Device".into(),
            device_platform: "test-os".into(),
            created_at: 1_700_000_000,
        };

        let json: serde_json::Value = serde_json::to_value(&body).unwrap();
        let obj = json
            .as_object()
            .expect("EnrollBody should serialize as a JSON object");

        let required_fields = [
            "machine_id",
            "public_key",
            "capabilities",
            "device_name",
            "device_platform",
            "authorization_signature",
            "created_at",
        ];

        for field in &required_fields {
            assert!(
                obj.contains_key(*field),
                "EnrollBody is missing field '{field}' required by server's EnrollMachineRequest"
            );
        }
    }

    /// Guard against accidental field renames by checking no unexpected
    /// fields are present that the server would silently ignore.
    #[test]
    fn enroll_body_has_no_extraneous_fields() {
        let body = EnrollBody {
            machine_id: Uuid::nil(),
            public_key: String::new(),
            capabilities: vec![],
            authorization_signature: String::new(),
            device_name: String::new(),
            device_platform: String::new(),
            created_at: 0,
        };

        let json: serde_json::Value = serde_json::to_value(&body).unwrap();
        let obj = json.as_object().unwrap();

        let known_fields: std::collections::HashSet<&str> = [
            "machine_id",
            "public_key",
            "capabilities",
            "device_name",
            "device_platform",
            "authorization_signature",
            "created_at",
        ]
        .into_iter()
        .collect();

        for key in obj.keys() {
            assert!(
                known_fields.contains(key.as_str()),
                "EnrollBody has unexpected field '{key}' — server will ignore it. \
                 If intentional, update both the server's EnrollMachineRequest and this test."
            );
        }
    }
}
