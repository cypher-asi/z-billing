//! Recovery without a session and enrollment of a machine with its own root.
//!
//! Each test runs the real HTTP server in-process on an ephemeral port with
//! its own fresh Postgres database (see `zid_storage::testing`).

use base64::Engine;
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;
use zid_crypto::{
    canonicalize_challenge, canonicalize_identity_creation_message, decrypt,
    derive_identity_signing_keypair, derive_machine_keypair, encrypt, generate_neural_key,
    shamir_combine, shamir_split, sign_as_identity, sign_as_machine, sign_recovery, Challenge,
    IdentitySigningKey, MachineEnrollmentRequest, MachineKeyCapabilities, MachineKeyPair,
    NeuralKey, RecoveryProof, SignaturePurpose,
};
use zid_server::config::StorageConfig;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CAPABILITIES: MachineKeyCapabilities = MachineKeyCapabilities::FULL_DEVICE;
const DEVICE_ROOT_DOMAIN: &[u8] = b"zid:test:device-root:v1";

/// A running in-process server on its own fresh Postgres database.
struct Server {
    base: String,
    http: Client,
}

impl Server {
    async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let url = zid_storage::testing::fresh_database_url().await?;
        let storage = StorageConfig::Postgres(zid_storage::testing::test_config(&url));
        // Binding before spawning means requests queue until the server is up.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let config = zid_server::embedded_config(address, [7u8; 32], storage);
        tokio::spawn(async move { zid_server::serve(listener, config).await });
        Ok(Self {
            base: format!("http://{address}"),
            http: Client::new(),
        })
    }

    async fn post(&self, path: &str, body: &Value, token: Option<&str>) -> (StatusCode, Value) {
        let mut request = self.http.post(format!("{}{path}", self.base)).json(body);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.expect("request");
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str, token: Option<&str>) -> (StatusCode, Value) {
        let mut request = self.http.get(format!("{}{path}", self.base));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.expect("request");
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    /// Answer a login challenge with the machine key; returns the access token.
    async fn login(&self, machine_id: Uuid, key: &MachineKeyPair) -> Result<String, String> {
        let (status, body) = self
            .get(&format!("/v1/auth/challenge?machine_id={machine_id}"), None)
            .await;
        if !status.is_success() {
            return Err(format!("challenge: {status} {body}"));
        }
        let challenge_b64 = body["challenge"].as_str().unwrap_or_default();
        let challenge_json = base64::engine::general_purpose::STANDARD
            .decode(challenge_b64)
            .map_err(|e| e.to_string())?;
        let challenge: Challenge =
            serde_json::from_slice(&challenge_json).map_err(|e| e.to_string())?;
        let signature = sign_as_machine(
            key,
            SignaturePurpose::MachineChallenge,
            &canonicalize_challenge(&challenge),
        )
        .map_err(|e| e.to_string())?;
        let login = json!({
            "machine_id": machine_id,
            "challenge_id": body["challenge_id"],
            "signature": hex::encode(signature),
        });
        let (status, body) = self.post("/v1/auth/login/machine", &login, None).await;
        match body["access_token"].as_str() {
            Some(token) if status.is_success() => Ok(token.to_string()),
            _ => Err(format!("login: {status} {body}")),
        }
    }

    async fn current_identity_id(&self, token: &str) -> String {
        let (status, body) = self.get("/v1/identity", Some(token)).await;
        assert!(status.is_success(), "GET /v1/identity: {status} {body}");
        body["identity_id"].as_str().unwrap_or_default().to_string()
    }
}

/// A machine with its own random device root.
struct Device {
    machine_id: Uuid,
    root: NeuralKey,
    key: MachineKeyPair,
}

impl Device {
    fn new(identity_id: Uuid) -> Self {
        let machine_id = Uuid::new_v4();
        let root = generate_neural_key().expect("device root");
        let key = derive_machine_keypair(&root, &identity_id, &machine_id, 0, CAPABILITIES)
            .expect("machine key");
        Self {
            machine_id,
            root,
            key,
        }
    }

    fn machine_key_json(&self, device_name: &str) -> Value {
        json!({
            "machine_id": self.machine_id,
            "public_key": hex::encode(self.key.public_key().to_bytes()),
            "capabilities": CAPABILITIES.to_string_vec(),
            "device_name": device_name,
            "device_platform": "test",
        })
    }
}

/// An identity whose Neural Key exists only as shards held by the user.
struct Identity {
    identity_id: Uuid,
    user_shards: Vec<zid_crypto::ShamirShare>,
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
            "machine_key": device.machine_key_json("first device"),
            "namespace_name": "Personal",
            "created_at": created_at,
        });
        let (status, response) = server.post("/v1/identity", &body, None).await;
        assert!(status.is_success(), "create identity: {status} {response}");
        Ok(Self {
            identity_id,
            user_shards: shamir_split(neural_key.as_bytes(), 5, 3)?,
            first_device: device,
        })
    }

    /// Rebuild the identity key from three of the user's shards.
    fn identity_key_from_shards(&self) -> IdentitySigningKey {
        let bytes = shamir_combine(&self.user_shards[2..5]).expect("combine shards");
        let neural_key = NeuralKey::from_bytes(&bytes);
        derive_identity_signing_keypair(&neural_key, &self.identity_id)
            .expect("identity key")
            .1
    }
}

fn recovery_body(identity_id: Uuid, device: &Device, proof: &RecoveryProof) -> Value {
    json!({
        "identity_id": identity_id,
        "machine_key": device.machine_key_json("recovered device"),
        "timestamp": proof.timestamp,
        "nonce": hex::encode(proof.nonce),
        "signature": hex::encode(&proof.signature),
    })
}

fn prove(key: &IdentitySigningKey, identity_id: Uuid, device: &Device) -> RecoveryProof {
    sign_recovery(
        key,
        &identity_id,
        &device.machine_id,
        &device.key.public_key().to_bytes(),
        CAPABILITIES,
    )
    .expect("recovery proof")
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_without_a_session_keeps_the_identity_id() -> TestResult {
    let server = Server::start().await?;
    let identity = Identity::create(&server).await?;
    let old = &identity.first_device;
    server.login(old.machine_id, &old.key).await?;

    // The old device is lost: only the shards are left.
    let new_device = Device::new(identity.identity_id);
    let proof = prove(
        &identity.identity_key_from_shards(),
        identity.identity_id,
        &new_device,
    );
    let body = recovery_body(identity.identity_id, &new_device, &proof);
    let (status, response) = server.post("/v1/identity/recovery", &body, None).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["identity_id"], json!(identity.identity_id));
    assert_eq!(response["machine_id"], json!(new_device.machine_id));

    let token = server.login(new_device.machine_id, &new_device.key).await?;
    assert_eq!(
        server.current_identity_id(&token).await,
        identity.identity_id.to_string()
    );
    assert!(
        server.login(old.machine_id, &old.key).await.is_err(),
        "the lost device must be revoked by recovery"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_rejects_a_bad_signature() -> TestResult {
    let server = Server::start().await?;
    let identity = Identity::create(&server).await?;
    let other = Identity::create(&server).await?;
    let device = Device::new(identity.identity_id);

    // Signed by another identity's key.
    let wrong_key = other.identity_key_from_shards();
    let proof = prove(&wrong_key, identity.identity_id, &device);
    let body = recovery_body(identity.identity_id, &device, &proof);
    let (status, response) = server.post("/v1/identity/recovery", &body, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    assert_eq!(response["error"]["code"], "INVALID_SIGNATURE");

    // Right key, but the request was altered after signing.
    let proof = prove(
        &identity.identity_key_from_shards(),
        identity.identity_id,
        &device,
    );
    let mut body = recovery_body(identity.identity_id, &device, &proof);
    body["timestamp"] = json!(proof.timestamp - 1);
    let (status, response) = server.post("/v1/identity/recovery", &body, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");

    assert!(server.login(device.machine_id, &device.key).await.is_err());
    let first = &identity.first_device;
    assert!(server.login(first.machine_id, &first.key).await.is_ok());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_rejects_a_replayed_request() -> TestResult {
    let server = Server::start().await?;
    let identity = Identity::create(&server).await?;
    let key = identity.identity_key_from_shards();
    let device = Device::new(identity.identity_id);
    let body = recovery_body(
        identity.identity_id,
        &device,
        &prove(&key, identity.identity_id, &device),
    );

    let (status, _) = server.post("/v1/identity/recovery", &body, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, response) = server.post("/v1/identity/recovery", &body, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");

    // The same signature can't be moved onto an attacker's machine either.
    let attacker = Device::new(identity.identity_id);
    let mut moved = body.clone();
    moved["machine_key"] = attacker.machine_key_json("attacker");
    let (status, _) = server.post("/v1/identity/recovery", &moved, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(server.login(device.machine_id, &device.key).await.is_ok());
    Ok(())
}

/// What the new machine keeps on disk: its root, encrypted under the passphrase.
struct StoredDevice {
    identity_id: Uuid,
    machine_id: Uuid,
    salt: [u8; 16],
    nonce: [u8; 24],
    encrypted_root: Vec<u8>,
}

fn passphrase_kek(passphrase: &str, salt: &[u8]) -> [u8; 32] {
    let mut kek = [0u8; 32];
    argon2::Argon2::default()
        .hash_password_into(passphrase.as_bytes(), salt, &mut kek)
        .expect("argon2");
    kek
}

impl StoredDevice {
    fn seal(identity_id: Uuid, device: &Device, passphrase: &str) -> Self {
        let salt: [u8; 16] = zid_crypto::generate_random_bytes();
        let nonce: [u8; 24] = zid_crypto::generate_random_bytes();
        let kek = passphrase_kek(passphrase, &salt);
        let encrypted_root =
            encrypt(&kek, device.root.as_bytes(), &nonce, DEVICE_ROOT_DOMAIN).expect("encrypt");
        Self {
            identity_id,
            machine_id: device.machine_id,
            salt,
            nonce,
            encrypted_root,
        }
    }

    /// Rebuild the machine key from the passphrase alone.
    fn unlock(&self, passphrase: &str) -> Option<MachineKeyPair> {
        let kek = passphrase_kek(passphrase, &self.salt);
        let root = decrypt(&kek, &self.encrypted_root, &self.nonce, DEVICE_ROOT_DOMAIN).ok()?;
        let root = NeuralKey::from_bytes(&root.try_into().ok()?);
        derive_machine_keypair(&root, &self.identity_id, &self.machine_id, 0, CAPABILITIES).ok()
    }
}

fn enrollment_body(
    request: &MachineEnrollmentRequest,
    signature: &[u8],
    created_at: u64,
) -> Result<Value, Box<dyn std::error::Error>> {
    Ok(json!({
        "machine_id": request.machine_id,
        "namespace_id": request.identity_id,
        "public_key": hex::encode(&request.machine_public_key),
        "capabilities": request.machine_capabilities()?.to_string_vec(),
        "device_name": request.device_name,
        "device_platform": request.device_platform,
        "authorization_signature": hex::encode(signature),
        "created_at": created_at,
    }))
}

#[tokio::test(flavor = "multi_thread")]
async fn enrolled_machine_logs_in_with_its_passphrase_only() -> TestResult {
    let server = Server::start().await?;
    let identity = Identity::create(&server).await?;
    let existing = &identity.first_device;
    let existing_token = server.login(existing.machine_id, &existing.key).await?;

    // New machine: its own root, sealed under its passphrase; it hands over
    // only the public request.
    let new_device = Device::new(identity.identity_id);
    let stored = StoredDevice::seal(identity.identity_id, &new_device, "new machine passphrase");
    let token = MachineEnrollmentRequest {
        identity_id: identity.identity_id,
        machine_id: new_device.machine_id,
        machine_public_key: new_device.key.public_key().to_bytes(),
        capabilities: CAPABILITIES.bits(),
        device_name: "Work Laptop".into(),
        device_platform: "test".into(),
    }
    .to_token()?;
    drop(new_device);
    assert!(server
        .login(
            stored.machine_id,
            &stored.unlock("new machine passphrase").unwrap()
        )
        .await
        .is_err());

    // Existing machine: identity key from shards signs the new machine's key.
    let request = MachineEnrollmentRequest::from_token(&token)?;
    let (signature, created_at) = request.authorize(&identity.identity_key_from_shards())?;
    let body = enrollment_body(&request, &signature, created_at)?;
    let (status, response) = server
        .post("/v1/machines/enroll", &body, Some(&existing_token))
        .await;
    assert_eq!(status, StatusCode::OK, "{response}");

    // New machine: passphrase only.
    assert!(stored.unlock("wrong passphrase").is_none());
    let key = stored.unlock("new machine passphrase").expect("unlock");
    let token = server.login(stored.machine_id, &key).await?;
    assert_eq!(
        server.current_identity_id(&token).await,
        identity.identity_id.to_string()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn enrollment_signed_for_another_key_is_rejected() -> TestResult {
    let server = Server::start().await?;
    let identity = Identity::create(&server).await?;
    let existing = &identity.first_device;
    let token = server.login(existing.machine_id, &existing.key).await?;

    let new_device = Device::new(identity.identity_id);
    let substitute = Device::new(identity.identity_id);
    let request = MachineEnrollmentRequest {
        identity_id: identity.identity_id,
        machine_id: new_device.machine_id,
        machine_public_key: new_device.key.public_key().to_bytes(),
        capabilities: CAPABILITIES.bits(),
        device_name: "Laptop".into(),
        device_platform: "test".into(),
    };
    let (signature, created_at) = request.authorize(&identity.identity_key_from_shards())?;
    let mut body = substitute.machine_key_json("Laptop");
    body["machine_id"] = json!(new_device.machine_id);
    body["authorization_signature"] = json!(hex::encode(signature));
    body["created_at"] = json!(created_at);
    let (status, response) = server
        .post("/v1/machines/enroll", &body, Some(&token))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn enrollment_into_a_foreign_namespace_is_rejected() -> TestResult {
    let server = Server::start().await?;
    let identity = Identity::create(&server).await?;
    let other = Identity::create(&server).await?;
    let existing = &identity.first_device;
    let token = server.login(existing.machine_id, &existing.key).await?;

    // Signed by this identity, but naming another identity's namespace.
    let device = Device::new(other.identity_id);
    let request = MachineEnrollmentRequest {
        identity_id: other.identity_id,
        machine_id: device.machine_id,
        machine_public_key: device.key.public_key().to_bytes(),
        capabilities: CAPABILITIES.bits(),
        device_name: "Laptop".into(),
        device_platform: "test".into(),
    };
    let (signature, created_at) = request.authorize(&identity.identity_key_from_shards())?;
    let body = enrollment_body(&request, &signature, created_at)?;
    let (status, response) = server
        .post("/v1/machines/enroll", &body, Some(&token))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{response}");
    Ok(())
}
