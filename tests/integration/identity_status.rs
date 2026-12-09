//! Disabled and frozen identities over HTTP (M1, M7).
//!
//! - A disabled identity can neither sign in nor refresh, and disabling it
//!   revokes every session it had.
//! - A frozen identity is unfrozen through the session-less unfreeze
//!   ceremony, authorized only by its machines' signed approvals.
//!
//! Each test runs the real HTTP server in-process on an ephemeral port with
//! its own fresh Postgres database (see `zid_storage::testing`).

use base64::Engine;
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;
use zid_crypto::{
    canonicalize_challenge, canonicalize_identity_creation_message,
    derive_identity_signing_keypair, derive_machine_keypair, generate_neural_key, sign_as_identity,
    sign_as_machine, Challenge, MachineKeyCapabilities, MachineKeyPair, SignaturePurpose,
};
use zid_identity_core::{freeze_approval_message, unfreeze_approval_message, FreezeReason};
use zid_server::config::StorageConfig;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CAPABILITIES: MachineKeyCapabilities = MachineKeyCapabilities::FULL_DEVICE;

struct Server {
    base: String,
    http: Client,
}

/// The tokens of one sign-in.
struct Login {
    access_token: String,
    refresh_token: String,
    session_id: String,
}

impl Server {
    async fn start(admins: Vec<Uuid>) -> Result<Self, Box<dyn std::error::Error>> {
        let url = zid_storage::testing::fresh_database_url().await?;
        let storage = StorageConfig::Postgres(zid_storage::testing::test_config(&url));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let mut config = zid_server::embedded_config(address, [7u8; 32], storage);
        config.deployment.admin.identity_ids = admins;
        let server = zid_server::start(listener, config).await?;
        tokio::spawn(server.run());
        Ok(Self {
            base: format!("http://{address}"),
            http: Client::new(),
        })
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
        token: Option<&str>,
    ) -> (StatusCode, Value) {
        let request = match token {
            Some(token) => request.bearer_auth(token),
            None => request,
        };
        let response = request.send().await.expect("request");
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn post(&self, path: &str, body: &Value, token: Option<&str>) -> (StatusCode, Value) {
        let request = self.http.post(format!("{}{path}", self.base)).json(body);
        self.send(request, token).await
    }

    async fn get(&self, path: &str, token: Option<&str>) -> (StatusCode, Value) {
        let request = self.http.get(format!("{}{path}", self.base));
        self.send(request, token).await
    }

    /// Answer a login challenge with the machine key.
    async fn login(&self, device: &Device) -> Result<Login, String> {
        let path = format!("/v1/auth/challenge?machine_id={}", device.machine_id);
        let (status, body) = self.get(&path, None).await;
        if !status.is_success() {
            return Err(format!("challenge: {status} {body}"));
        }
        let encoded = body["challenge"].as_str().unwrap_or_default();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|e| e.to_string())?;
        let challenge: Challenge = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let message = canonicalize_challenge(&challenge);
        let signature = sign_as_machine(&device.key, SignaturePurpose::MachineChallenge, &message)
            .map_err(|e| e.to_string())?;
        let login = json!({
            "machine_id": device.machine_id,
            "challenge_id": body["challenge_id"],
            "signature": hex::encode(signature),
        });
        let (status, body) = self.post("/v1/auth/login/machine", &login, None).await;
        match (
            body["access_token"].as_str(),
            body["refresh_token"].as_str(),
        ) {
            (Some(access), Some(refresh)) if status.is_success() => Ok(Login {
                access_token: access.to_string(),
                refresh_token: refresh.to_string(),
                session_id: body["session_id"].as_str().unwrap_or_default().to_string(),
            }),
            _ => Err(format!("login: {status} {body}")),
        }
    }

    async fn refresh(&self, login: &Login, device: &Device) -> StatusCode {
        let body = json!({
            "refresh_token": login.refresh_token,
            "session_id": login.session_id,
            "machine_id": device.machine_id,
        });
        self.post("/v1/auth/refresh", &body, None).await.0
    }
}

/// A machine whose key the test holds.
struct Device {
    machine_id: Uuid,
    key: MachineKeyPair,
}

/// Create a self-sovereign identity with one machine; returns its ID and
/// that machine.
async fn create_identity(server: &Server) -> Result<(Uuid, Device), Box<dyn std::error::Error>> {
    create_identity_with_id(server, Uuid::new_v4()).await
}

/// Like [`create_identity`], with a chosen ID (an admin must be on the
/// allowlist before the server starts).
async fn create_identity_with_id(
    server: &Server,
    identity_id: Uuid,
) -> Result<(Uuid, Device), Box<dyn std::error::Error>> {
    let neural_key = generate_neural_key()?;
    let (verifying_key, identity_key) = derive_identity_signing_keypair(&neural_key, &identity_id)?;
    let machine_id = Uuid::new_v4();
    let device_root = generate_neural_key()?;
    let key = derive_machine_keypair(&device_root, &identity_id, &machine_id, 0, CAPABILITIES)?;
    let public_key = key.public_key().to_bytes();
    let created_at = chrono::Utc::now().timestamp() as u64;
    let message = canonicalize_identity_creation_message(
        &identity_id,
        &verifying_key,
        &machine_id,
        &public_key,
        created_at,
    );
    let signature = sign_as_identity(&identity_key, SignaturePurpose::IdentityCreation, &message)?;
    let body = json!({
        "identity_id": identity_id,
        "identity_signing_public_key": hex::encode(&verifying_key),
        "authorization_signature": hex::encode(signature),
        "machine_key": {
            "machine_id": machine_id,
            "public_key": hex::encode(public_key),
            "capabilities": CAPABILITIES.to_string_vec(),
            "device_name": "test device",
            "device_platform": "test",
        },
        "namespace_name": "Personal",
        "created_at": created_at,
    });
    let (status, response) = server.post("/v1/identity", &body, None).await;
    assert!(status.is_success(), "create identity: {status} {response}");
    Ok((identity_id, Device { machine_id, key }))
}

#[tokio::test]
async fn disabled_identity_cannot_sign_in_or_refresh_and_loses_its_sessions() -> TestResult {
    let admin_id = Uuid::new_v4();
    let server = Server::start(vec![admin_id]).await?;
    let (_, admin_device) = create_identity_with_id(&server, admin_id).await?;
    let (target, device) = create_identity(&server).await?;
    let session = server.login(&device).await?;
    let admin = server.login(&admin_device).await?;

    let path = format!("/v1/admin/identities/{target}/disable");
    let (status, body) = server
        .post(&path, &json!({}), Some(&admin.access_token))
        .await;
    assert!(status.is_success(), "disable: {status} {body}");

    assert!(!server.refresh(&session, &device).await.is_success());
    assert!(
        server.login(&device).await.is_err(),
        "disabled identity signed in"
    );

    let path = format!("/v1/admin/identities/{target}/enable");
    let (status, body) = server
        .post(&path, &json!({}), Some(&admin.access_token))
        .await;
    assert!(status.is_success(), "enable: {status} {body}");

    // Re-enabled, the identity is active again, but the sessions it had
    // when it was disabled stay revoked.
    let (status, _) = server
        .get("/v1/identity", Some(&session.access_token))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!server.refresh(&session, &device).await.is_success());
    server.login(&device).await?;
    Ok(())
}

fn approval_body(device: &Device, purpose: SignaturePurpose, message: &[u8], ts: u64) -> Value {
    let signature = sign_as_machine(&device.key, purpose, message).expect("sign approval");
    json!({
        "approver_machine_ids": [device.machine_id],
        "approval_signatures": [hex::encode(signature)],
        "approval_timestamp": ts,
    })
}

#[tokio::test]
async fn frozen_identity_is_unfrozen_without_a_session() -> TestResult {
    let server = Server::start(Vec::new()).await?;
    let (identity_id, device) = create_identity(&server).await?;
    let session = server.login(&device).await?;
    let now = chrono::Utc::now().timestamp() as u64;

    let message = freeze_approval_message(identity_id, &FreezeReason::UserRequested, now);
    let mut freeze = approval_body(&device, SignaturePurpose::FreezeApproval, &message, now);
    freeze["reason"] = json!("user_requested");
    let (status, body) = server
        .post("/v1/identity/freeze", &freeze, Some(&session.access_token))
        .await;
    assert!(status.is_success(), "freeze: {status} {body}");
    assert!(
        server.login(&device).await.is_err(),
        "frozen identity signed in"
    );
    assert!(!server.refresh(&session, &device).await.is_success());

    let message = unfreeze_approval_message(identity_id, now);
    let mut unfreeze = approval_body(&device, SignaturePurpose::UnfreezeApproval, &message, now);
    unfreeze["identity_id"] = json!(identity_id);
    let (status, body) = server.post("/v1/identity/unfreeze", &unfreeze, None).await;
    assert!(status.is_success(), "unfreeze: {status} {body}");

    let (status, _) = server.post("/v1/identity/unfreeze", &unfreeze, None).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "unfreeze of an active identity"
    );
    server.login(&device).await?;
    Ok(())
}
