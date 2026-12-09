//! Revoking a lost CLI or web device over HTTP: any device of an identity can
//! revoke any machine of that identity, and no machine of another identity.
//!
//! Each test runs the real HTTP server in-process on an ephemeral port with
//! its own fresh Postgres database (see `zid_storage::testing`).

use base64::Engine;
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;
use zid_crypto::{
    canonicalize_challenge, canonicalize_identity_creation_message,
    derive_identity_signing_keypair, derive_machine_keypair, generate_neural_key, sign_as_identity,
    sign_as_machine, Challenge, IdentitySigningKey, MachineEnrollmentRequest,
    MachineKeyCapabilities, MachineKeyPair, SignaturePurpose,
};
use zid_server::config::StorageConfig;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What zid-client and the web app enroll: no MLS_MESSAGING (0x10), the bit
/// the revocation policy once mistook for REVOKE, so these devices could not
/// be removed (500) while FULL_DEVICE ones could.
const CAPABILITIES: MachineKeyCapabilities = MachineKeyCapabilities::AUTHENTICATE
    .union(MachineKeyCapabilities::SIGN)
    .union(MachineKeyCapabilities::ENCRYPT);

struct Server {
    base: String,
    http: Client,
}

impl Server {
    async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let url = zid_storage::testing::fresh_database_url().await?;
        let storage = StorageConfig::Postgres(zid_storage::testing::test_config(&url));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let config = zid_server::embedded_config(address, [7u8; 32], storage);
        let server = zid_server::start(listener, config).await?;
        tokio::spawn(server.run());
        Ok(Self {
            base: format!("http://{address}"),
            http: Client::new(),
        })
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        token: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut request = self.http.request(method, format!("{}{path}", self.base));
        if let Some(body) = body {
            request = request.json(body);
        }
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.expect("request");
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    /// Answer a login challenge with the machine key; returns the access token.
    async fn login(&self, device: &Device) -> Result<String, String> {
        let path = format!("/v1/auth/challenge?machine_id={}", device.machine_id);
        let (status, body) = self.send(Method::GET, &path, None, None).await;
        if !status.is_success() {
            return Err(format!("challenge: {status} {body}"));
        }
        let challenge_json = base64::engine::general_purpose::STANDARD
            .decode(body["challenge"].as_str().unwrap_or_default())
            .map_err(|e| e.to_string())?;
        let challenge: Challenge =
            serde_json::from_slice(&challenge_json).map_err(|e| e.to_string())?;
        let signature = sign_as_machine(
            &device.key,
            SignaturePurpose::MachineChallenge,
            &canonicalize_challenge(&challenge),
        )
        .map_err(|e| e.to_string())?;
        let login = json!({
            "machine_id": device.machine_id,
            "challenge_id": body["challenge_id"],
            "signature": hex::encode(signature),
        });
        let (status, body) = self
            .send(Method::POST, "/v1/auth/login/machine", Some(&login), None)
            .await;
        match body["access_token"].as_str() {
            Some(token) if status.is_success() => Ok(token.to_string()),
            _ => Err(format!("login: {status} {body}")),
        }
    }

    async fn revoke(&self, machine_id: Uuid, token: &str) -> (StatusCode, Value) {
        let path = format!("/v1/machines/{machine_id}");
        let body = json!({ "reason": "lost device" });
        self.send(Method::DELETE, &path, Some(&body), Some(token))
            .await
    }

    async fn identity_status(&self, token: &str) -> StatusCode {
        self.send(Method::GET, "/v1/identity", None, Some(token))
            .await
            .0
    }

    /// IDs of the devices `GET /v1/machines` lists; every listed one must
    /// report `revoked: false`.
    async fn listed_machines(&self, token: &str) -> Vec<Uuid> {
        let (status, body) = self
            .send(Method::GET, "/v1/machines", None, Some(token))
            .await;
        assert_eq!(status, StatusCode::OK, "list machines: {body}");
        let machines = body["machines"].as_array().cloned().unwrap_or_default();
        for machine in &machines {
            assert_eq!(machine["revoked"], false, "listed: {machine}");
        }
        machines
            .iter()
            .filter_map(|m| m["machine_id"].as_str()?.parse().ok())
            .collect()
    }
}

struct Device {
    machine_id: Uuid,
    key: MachineKeyPair,
}

impl Device {
    fn new(identity_id: Uuid) -> Self {
        let machine_id = Uuid::new_v4();
        let root = generate_neural_key().expect("device root");
        let key = derive_machine_keypair(&root, &identity_id, &machine_id, 0, CAPABILITIES)
            .expect("machine key");
        Self { machine_id, key }
    }
}

struct Identity {
    identity_id: Uuid,
    identity_key: IdentitySigningKey,
    first_device: Device,
}

impl Identity {
    async fn create(server: &Server) -> Result<Self, Box<dyn std::error::Error>> {
        let neural_key = generate_neural_key()?;
        let identity_id = Uuid::new_v4();
        let (verifying_key, identity_key) =
            derive_identity_signing_keypair(&neural_key, &identity_id)?;
        let device = Device::new(identity_id);
        let created_at = chrono::Utc::now().timestamp() as u64;
        let message = canonicalize_identity_creation_message(
            &identity_id,
            &verifying_key,
            &device.machine_id,
            &device.key.public_key().to_bytes(),
            created_at,
        );
        let signature =
            sign_as_identity(&identity_key, SignaturePurpose::IdentityCreation, &message)?;
        let body = json!({
            "identity_id": identity_id,
            "identity_signing_public_key": hex::encode(&verifying_key),
            "authorization_signature": hex::encode(signature),
            "machine_key": {
                "machine_id": device.machine_id,
                "public_key": hex::encode(device.key.public_key().to_bytes()),
                "capabilities": CAPABILITIES.to_string_vec(),
                "device_name": "phone",
                "device_platform": "test",
            },
            "namespace_name": "Personal",
            "created_at": created_at,
        });
        let (status, response) = server
            .send(Method::POST, "/v1/identity", Some(&body), None)
            .await;
        assert!(status.is_success(), "create identity: {status} {response}");
        Ok(Self {
            identity_id,
            identity_key,
            first_device: device,
        })
    }

    /// Enrolls a second device, authorized from a session of the first.
    async fn enroll(
        &self,
        server: &Server,
        token: &str,
    ) -> Result<Device, Box<dyn std::error::Error>> {
        let device = Device::new(self.identity_id);
        let request = MachineEnrollmentRequest {
            identity_id: self.identity_id,
            machine_id: device.machine_id,
            machine_public_key: device.key.public_key().to_bytes(),
            capabilities: CAPABILITIES.bits(),
            device_name: "laptop".into(),
            device_platform: "test".into(),
        };
        let (signature, created_at) = request.authorize(&self.identity_key)?;
        let body = json!({
            "machine_id": device.machine_id,
            "namespace_id": self.identity_id,
            "public_key": hex::encode(&request.machine_public_key),
            "capabilities": CAPABILITIES.to_string_vec(),
            "device_name": request.device_name,
            "device_platform": request.device_platform,
            "authorization_signature": hex::encode(signature),
            "created_at": created_at,
        });
        let (status, response) = server
            .send(
                Method::POST,
                "/v1/machines/enroll",
                Some(&body),
                Some(token),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "enroll: {response}");
        Ok(device)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_device_is_revoked_from_another_device() -> TestResult {
    let server = Server::start().await?;
    let identity = Identity::create(&server).await?;
    let phone = &identity.first_device;
    let phone_token = server.login(phone).await?;
    let laptop = identity.enroll(&server, &phone_token).await?;
    let laptop_token = server.login(&laptop).await?;

    let (status, response) = server.revoke(phone.machine_id, &laptop_token).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{response}");

    // The lost phone's session ends and it cannot log in again.
    assert_eq!(
        server.identity_status(&phone_token).await,
        StatusCode::UNAUTHORIZED
    );
    assert!(server.login(phone).await.is_err());
    assert_eq!(server.identity_status(&laptop_token).await, StatusCode::OK);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_device_leaves_the_device_list() -> TestResult {
    let server = Server::start().await?;
    let identity = Identity::create(&server).await?;
    let phone = &identity.first_device;
    let phone_token = server.login(phone).await?;
    let laptop = identity.enroll(&server, &phone_token).await?;
    let mut both = server.listed_machines(&phone_token).await;
    both.sort();
    let mut expected = vec![phone.machine_id, laptop.machine_id];
    expected.sort();
    assert_eq!(both, expected);

    let (status, response) = server.revoke(laptop.machine_id, &phone_token).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{response}");

    // GET /v1/machines lists active devices only.
    assert_eq!(
        server.listed_machines(&phone_token).await,
        vec![phone.machine_id]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_revokes_itself() -> TestResult {
    let server = Server::start().await?;
    let identity = Identity::create(&server).await?;
    let phone = &identity.first_device;
    let token = server.login(phone).await?;

    let (status, response) = server.revoke(phone.machine_id, &token).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{response}");

    assert_eq!(
        server.identity_status(&token).await,
        StatusCode::UNAUTHORIZED
    );
    assert!(server.login(phone).await.is_err());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn another_identitys_device_cannot_be_revoked() -> TestResult {
    let server = Server::start().await?;
    let victim = Identity::create(&server).await?;
    let attacker = Identity::create(&server).await?;
    let victim_token = server.login(&victim.first_device).await?;
    let attacker_token = server.login(&attacker.first_device).await?;

    let (status, response) = server
        .revoke(victim.first_device.machine_id, &attacker_token)
        .await;
    // Indistinguishable from an unknown machine ID.
    assert_eq!(status, StatusCode::NOT_FOUND, "{response}");
    let (unknown, _) = server.revoke(Uuid::new_v4(), &attacker_token).await;
    assert_eq!(unknown, StatusCode::NOT_FOUND);

    assert_eq!(server.identity_status(&victim_token).await, StatusCode::OK);
    assert!(server.login(&victim.first_device).await.is_ok());
    Ok(())
}
