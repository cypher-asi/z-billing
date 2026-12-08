use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zid_crypto::{IdentitySigningKey, MachineEnrollmentRequest};

use crate::error::AppError;
use crate::infra::http_client::HttpClient;
use crate::state::MachineViewModel;

/// Body of POST /v1/machines/enroll (server: EnrollMachineRequest).
#[derive(Serialize)]
struct EnrollBody {
    machine_id: Uuid,
    namespace_id: Option<Uuid>,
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
/// The new machine made its own key from its own device root and sent its
/// public part as `request`; this identity's key signs exactly that key and
/// those capability bits. Needs a session on a machine of the identity.
pub async fn enroll(
    client: &HttpClient,
    request: &MachineEnrollmentRequest,
    identity_key: &IdentitySigningKey,
) -> Result<EnrollResponse, AppError> {
    let capabilities = request
        .machine_capabilities()
        .map_err(|e| AppError::InvalidInput(format!("Enrollment request: {e}")))?;
    let (signature, created_at) = request
        .authorize(identity_key)
        .map_err(|e| AppError::CryptoError(format!("Enrollment signing failed: {e}")))?;

    let body = EnrollBody {
        machine_id: request.machine_id,
        namespace_id: Some(request.identity_id),
        public_key: hex::encode(&request.machine_public_key),
        capabilities: capabilities.to_string_vec(),
        authorization_signature: hex::encode(signature),
        device_name: request.device_name.clone(),
        device_platform: request.device_platform.clone(),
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
            namespace_id: Some(Uuid::nil()),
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
            "namespace_id",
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
            namespace_id: None,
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
            "namespace_id",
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
