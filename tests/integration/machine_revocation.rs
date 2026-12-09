//! Removing devices: a signed-in machine revokes another machine of its own
//! identity, never a machine of another identity.
//!
//! Runs the real HTTP server in-process on its own fresh Postgres database
//! (see `zid_storage::testing`).

use base64::Engine;
use reqwest::{Client, StatusCode};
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

const CAPABILITIES: MachineKeyCapabilities = MachineKeyCapabilities::FULL_DEVICE;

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
        let config = zid_server::embedded_config(address, [9u8; 32], storage);
        tokio::spawn(async move { zid_server::serve(listener, config).await });
        Ok(Self {
            base: format!("http://{address}"),
            http: Client::new(),
        })
    }

    async fn send(
        &self,
        method: reqwest::Method,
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

    async fn login(&self, machine: &Machine) -> String {
        let path = format!("/v1/auth/challenge?machine_id={}", machine.machine_id);
        let (_, body) = self.send(reqwest::Method::GET, &path, None, None).await;
        let challenge_json = base64::engine::general_purpose::STANDARD
            .decode(body["challenge"].as_str().unwrap_or_default())
            .expect("challenge base64");
        let challenge: Challenge = serde_json::from_slice(&challenge_json).expect("challenge");
        let signature = sign_as_machine(
            &machine.key,
            SignaturePurpose::MachineChallenge,
            &canonicalize_challenge(&challenge),
        )
        .expect("sign challenge");
        let login = json!({
            "machine_id": machine.machine_id,
            "challenge_id": body["challenge_id"],
            "signature": hex::encode(signature),
        });
        let (status, body) = self
            .send(
                reqwest::Method::POST,
                "/v1/auth/login/machine",
                Some(&login),
                None,
            )
            .await;
        assert!(status.is_success(), "login: {status} {body}");
        body["access_token"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }
}

struct Machine {
    machine_id: Uuid,
    key: MachineKeyPair,
}

impl Machine {
    fn new(identity_id: Uuid) -> Self {
        let machine_id = Uuid::new_v4();
        let root = generate_neural_key().expect("device root");
        let key = derive_machine_keypair(&root, &identity_id, &machine_id, 0, CAPABILITIES)
            .expect("machine key");
        Self { machine_id, key }
    }
}

struct Account {
    identity_id: Uuid,
    identity_key: IdentitySigningKey,
    first: Machine,
}

impl Account {
    async fn create(server: &Server) -> Account {
        let neural_key = generate_neural_key().expect("neural key");
        let identity_id = Uuid::new_v4();
        let (verifying_key, identity_key) =
            derive_identity_signing_keypair(&neural_key, &identity_id).expect("identity key");
        let first = Machine::new(identity_id);
        let public_key = first.key.public_key().to_bytes();
        let created_at = chrono::Utc::now().timestamp() as u64;
        let message = canonicalize_identity_creation_message(
            &identity_id,
            &verifying_key,
            &first.machine_id,
            &public_key,
            created_at,
        );
        let signature =
            sign_as_identity(&identity_key, SignaturePurpose::IdentityCreation, &message)
                .expect("sign creation");
        let body = json!({
            "identity_id": identity_id,
            "identity_signing_public_key": hex::encode(&verifying_key),
            "authorization_signature": hex::encode(signature),
            "machine_key": {
                "machine_id": first.machine_id,
                "public_key": hex::encode(&public_key),
                "capabilities": CAPABILITIES.to_string_vec(),
                "device_name": "first",
                "device_platform": "test",
            },
            "namespace_name": "Personal",
            "created_at": created_at,
        });
        let (status, response) = server
            .send(reqwest::Method::POST, "/v1/identity", Some(&body), None)
            .await;
        assert!(status.is_success(), "create identity: {status} {response}");
        Account {
            identity_id,
            identity_key,
            first,
        }
    }

    async fn enroll(&self, server: &Server, token: &str) -> Machine {
        let machine = Machine::new(self.identity_id);
        let request = MachineEnrollmentRequest {
            identity_id: self.identity_id,
            machine_id: machine.machine_id,
            machine_public_key: machine.key.public_key().to_bytes(),
            capabilities: CAPABILITIES.bits(),
            device_name: "second".into(),
            device_platform: "test".into(),
        };
        let (signature, created_at) = request.authorize(&self.identity_key).expect("authorize");
        let body = json!({
            "machine_id": request.machine_id,
            "namespace_id": request.identity_id,
            "public_key": hex::encode(&request.machine_public_key),
            "capabilities": CAPABILITIES.to_string_vec(),
            "device_name": request.device_name,
            "device_platform": request.device_platform,
            "authorization_signature": hex::encode(signature),
            "created_at": created_at,
        });
        let (status, response) = server
            .send(
                reqwest::Method::POST,
                "/v1/machines/enroll",
                Some(&body),
                Some(token),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "enroll: {response}");
        machine
    }
}

fn revoke_body() -> Value {
    json!({ "reason": "removed in test" })
}

#[tokio::test(flavor = "multi_thread")]
async fn machine_removes_another_machine_of_its_identity() -> TestResult {
    let server = Server::start().await?;
    let account = Account::create(&server).await;
    let token = server.login(&account.first).await;
    let second = account.enroll(&server, &token).await;

    let path = format!("/v1/machines/{}", second.machine_id);
    let (status, response) = server
        .send(
            reqwest::Method::DELETE,
            &path,
            Some(&revoke_body()),
            Some(&token),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{response}");

    // Revoked machines drop out of the device list.
    let (_, list) = server
        .send(reqwest::Method::GET, "/v1/machines", None, Some(&token))
        .await;
    let listed = list["machines"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|m| m["machine_id"] == json!(second.machine_id));
    assert!(!listed, "{list}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn machine_cannot_remove_a_machine_of_another_identity() -> TestResult {
    let server = Server::start().await?;
    let account = Account::create(&server).await;
    let other = Account::create(&server).await;
    let token = server.login(&account.first).await;

    let path = format!("/v1/machines/{}", other.first.machine_id);
    let (status, response) = server
        .send(
            reqwest::Method::DELETE,
            &path,
            Some(&revoke_body()),
            Some(&token),
        )
        .await;
    assert!(
        status.is_client_error() || status.is_server_error(),
        "{status} {response}"
    );
    assert_ne!(status, StatusCode::NO_CONTENT);

    let other_token = server.login(&other.first).await;
    assert!(!other_token.is_empty());
    Ok(())
}
